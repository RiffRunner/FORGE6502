//! Integer and fixed-point multiplication and division. Scratch is local to
//! the execution context (foreground, NMI or IRQ). Slots 0–1 hold the left
//! operand, 2–3 the right, 4–5 the product or remainder and 6 the sign.
//! Direct right operands leave the scratch locations intact. No temporary survives a call.
use super::*;

impl Gen<'_> {
    fn slot(&mut self, op: &str, n: u8) {
        self.op(op, self.tmp(n))
    }

    fn negate_slots(&mut self, base: u8, w: u8) {
        self.ins("sec");
        for i in base..base + w {
            self.ins("lda #0");
            self.slot("sbc", i);
            self.slot("sta", i);
        }
    }

    fn magnitude(&mut self, base: u8, w: u8) {
        let done = self.lab();
        self.slot("lda", base + w - 1);
        self.op("bpl", &done);
        self.negate_slots(base, w);
        self.label(&done);
    }

    // The high byte lives in A. When Y is reserved we spill only around
    // a taken addition or subtraction, using the current context's scratch.
    fn save_high(&mut self) {
        if self.scratch_y {
            self.ins("tay")
        } else {
            self.slot("sta", 5)
        }
    }
    fn restore_high(&mut self) {
        if self.scratch_y {
            self.ins("tya")
        } else {
            self.slot("lda", 5)
        }
    }

    /// The outgoing carry from each rotation supplies the next multiplier
    /// bit. DEX and BNE preserve it. A skipped add injects a zero bit.
    /// On exit the full word product is A:4:1:0, the byte product A:0.
    fn product(&mut self, w: u8, frac: u8) {
        let top = self.lab();
        let rotate = self.lab();
        self.ins("lda #0");
        if w == 2 {
            self.slot("sta", 4);
            self.slot("lsr", 1);
            self.slot("ror", 0);
        } else {
            self.slot("lsr", 0);
        }
        // LDX preserves carry. Expose the trip count at the loop header.
        self.op("ldx", format!("#{}", 8 * w));
        self.label(&top);
        self.op("bcc", &rotate);
        self.ins("clc");
        if w == 2 {
            self.save_high();
            self.slot("lda", 4);
            self.slot("adc", 2);
            self.slot("sta", 4);
            self.restore_high();
            self.slot("adc", 3);
        } else {
            self.slot("adc", 2);
        }
        self.label(&rotate);
        self.ins("ror a");
        if w == 2 {
            self.slot("ror", 4);
            self.slot("ror", 1);
        }
        self.slot("ror", 0);
        self.ins("dex");
        self.op("bne", &top);
        if frac == 4 {
            for _ in 0..4 {
                self.ins("lsr a");
                self.slot("ror", 0);
            }
        }
        // Q8 truncates a byte by selecting slots 1 and 4 at the final load.
    }

    /// Divide a scaled unsigned numerator H:L by a w-byte divisor. H must
    /// be strictly smaller than the divisor for the result to fit. This
    /// also catches zero before any loop work. Initialize the remainder
    /// with H and consume only the 8*w bits of L. For an unscaled value
    /// the partial remainder cannot gain an extra bit in these rounds.
    fn quotient(&mut self, w: u8, frac: u8, remainder: bool, divisor_in_a: bool) {
        match frac {
            4 => {
                self.slot("lda", 0);
                self.ins("lsr a;lsr a;lsr a;lsr a");
                self.slot("cmp", 2);
                self.fail("bcs");
                self.ins("tax");
                self.slot("lda", 0);
                self.ins("asl a;asl a;asl a;asl a");
                self.slot("sta", 0);
                self.ins("txa");
            }
            8 => {
                let fits = self.lab();
                self.slot("lda", 1);
                self.slot("sta", 4);
                self.slot("ldx", 3);
                self.op("bne", &fits);
                self.slot("cmp", 2);
                self.fail("bcs");
                self.label(&fits);
                self.slot("lda", 0);
                self.slot("sta", 1);
                self.ins("lda #0");
                self.slot("sta", 0);
            }
            _ => {
                if !divisor_in_a {
                    self.slot("lda", 2);
                }
                if w == 2 {
                    self.slot("ora", 3);
                }
                self.fail("beq");
                self.ins("lda #0");
                if w == 2 {
                    self.slot("sta", 4);
                }
            }
        }
        let top = self.lab();
        let reduce = self.lab();
        let skip = self.lab();
        self.op("ldx", format!("#{}", w * 8));
        self.label(&top);
        self.slot("asl", 0);
        if w == 2 {
            self.slot("rol", 1);
            self.slot("rol", 4);
        }
        self.ins("rol a");
        if frac != 0 {
            self.op("bcs", &reduce);
        }
        self.slot("cmp", w + 1);
        self.op("bcc", &skip);
        if w == 2 {
            self.op("bne", &reduce);
            if self.scratch_y {
                self.slot("ldy", 4);
                self.slot("cpy", 2);
            } else {
                self.save_high();
                self.slot("lda", 4);
                self.slot("cmp", 2);
                self.restore_high();
            }
            self.op("bcc", &skip);
        }
        self.label(&reduce);
        if w == 2 {
            self.save_high();
            self.slot("lda", 4);
            self.slot("sbc", 2);
            self.slot("sta", 4);
            self.restore_high();
        }
        self.slot("sbc", w + 1);
        if !remainder {
            self.slot("inc", 0);
        }
        self.label(&skip);
        self.ins("dex");
        self.op("bne", &top);
    }

    fn limit_magnitude(&mut self, t: Ty, op: &str, done: &str) {
        let w = t.bytes() as u8;
        let overflow = self.lab();
        let good = self.lab();
        if op.starts_with('*') {
            if w == 2 && t != Ty::Q8 {
                self.slot("ora", 4);
            } else {
                self.ins("cmp #0");
            }
            if !t.signed() && op == "*?" {
                self.fail("bne");
                return;
            }
            if !t.signed() {
                self.op("beq", &good);
            } else {
                self.op("bne", &overflow);
            }
        }
        if t.signed() {
            self.slot("lda", w - 1);
            self.op("bpl", &good);
            self.ins("cmp #$80");
            self.op("bne", &overflow);
            if w == 2 {
                self.slot("lda", 0);
                self.op("bne", &overflow);
            }
            self.slot("bit", 6);
            self.op("bmi", &good);
        }
        self.label(&overflow);
        if op == "*|" {
            if t.signed() {
                let min = self.lab();
                self.slot("bit", 6);
                self.op("bmi", &min);
                self.op("lda", format!("#{}", hex(t.max())));
                if w == 2 {
                    self.ins("ldx #$7f")
                }
                self.op("jmp", done);
                self.label(&min);
                self.op("lda", format!("#{}", hex(t.min())));
                if w == 2 {
                    self.ins("ldx #$80")
                }
            } else {
                self.ins("lda #$ff");
                if w == 2 {
                    self.ins("tax")
                }
            }
            self.op("jmp", done);
        } else {
            self.trap = true;
            self.op("jmp", "__ax_fault")
        }
        self.label(&good);
    }

    pub(super) fn numeric(&mut self, a: &Value, b: &Value, op: &str) {
        let t = a.ty;
        let w = t.bytes() as u8;
        let signed = t.signed() && op != "*%";
        let frac = if op == "%" { 0 } else { t.fraction() };
        let product = op.starts_with('*');
        // Preserve left-to-right evaluation. A direct load cannot execute
        // a nested expression or call using our scratch. Other right-hand
        // sides require a temporary hardware-stack spill.
        let direct = self.operand(b, 0).is_some();
        self.load(a);
        if direct {
            self.slot("sta", 0);
            if w == 2 {
                self.slot("stx", 1);
            }
        } else {
            self.save(w == 2);
        }
        self.load(b);
        self.slot("sta", 2);
        if w == 2 {
            self.slot("stx", 3);
        }
        if !direct {
            self.restore(w == 2);
            self.slot("sta", 0);
            if w == 2 {
                self.slot("stx", 1);
            }
        }
        if signed {
            self.slot("lda", w - 1);
            if op != "%" {
                self.slot("eor", w + 1);
            }
            self.slot("sta", 6);
            self.magnitude(0, w);
            self.magnitude(2, w);
        }
        if product {
            self.product(w, frac)
        } else {
            self.quotient(w, frac, op == "%", direct && !signed);
            if op == "%" {
                if !signed {
                    if w == 2 {
                        self.ins("tax");
                        self.slot("lda", 4);
                    }
                    return;
                }
                self.slot("sta", 3 + w);
            }
        }
        let base = if op == "%" { 4 } else { 0 };
        let done = self.lab();
        if matches!(op, "*?" | "*|") || signed && op == "/" {
            self.limit_magnitude(t, op, &done);
        }
        if signed {
            let keep = self.lab();
            self.slot("bit", 6);
            self.op("bpl", &keep);
            self.negate_slots(base, w);
            self.label(&keep);
        }
        if product && frac == 8 {
            self.slot("lda", 1);
            self.slot("ldx", 4);
        } else {
            self.slot("lda", base);
            if w == 2 {
                self.slot("ldx", base + 1);
            }
        }
        self.label(&done);
    }
}
