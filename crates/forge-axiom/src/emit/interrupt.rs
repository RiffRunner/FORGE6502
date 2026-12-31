//! Save registers once on entry if the selected body can change them.
//! A statement call with no input registers and a discarded result can
//! instead protect unused index registers locally. No motion crosses a
//! branch or an opaque assembly boundary.
use super::*;
mod constants;
use std::sync::LazyLock;

// Combine the possible index-register writes across addressing modes once.
static WRITES: LazyLock<BTreeMap<String, Saved>> = LazyLock::new(|| {
    let mut result = BTreeMap::<String, Saved>::new();
    for op in &forge_isa::OPCODES {
        let dirty = result.entry(op.mnemonic.to_ascii_lowercase()).or_default();
        let written = op.registers_written();
        dirty.x |= written.contains('X');
        dirty.y |= written.contains('Y');
    }
    result
});

#[derive(Clone, Copy, Default)]
pub(super) struct Saved {
    pub x: bool,
    pub y: bool,
}
impl Saved {
    const BOTH: Self = Saved { x: true, y: true };
    pub(super) fn callee(ir: &Ir, name: &str) -> Self {
        // The transfer selector emits only absolute or zero-page copies.
        // A general callee may use both index registers.
        let Some(held) = ir.register_locals.get(name) else {
            return Self::BOTH;
        };
        Self {
            x: held.values().any(|&reg| reg == 'x'),
            y: held.values().any(|&reg| reg == 'y'),
        }
    }
    fn analyze(code: &[String], start: usize, calls: &BTreeMap<usize, Self>) -> Option<Self> {
        let mut used = Self::default();
        for (i, line) in code.iter().enumerate() {
            if line.ends_with(':') && !line.starts_with(' ') {
                continue;
            }
            let text = line.strip_prefix("    ")?;
            let mnemonic = text.split_ascii_whitespace().next()?;
            if mnemonic == "jsr" {
                if !calls.contains_key(&(i + start)) {
                    return None;
                }
                continue;
            }
            // Use the union of all encodings of each mnemonic. Unknown
            // directives, inline blocks and explicit opcode suffixes fail closed.
            let dirty = WRITES.get(mnemonic)?;
            used.x |= dirty.x;
            used.y |= dirty.y;
            if used.x && used.y {
                return None;
            }
        }
        Some(used)
    }
}
// Only direct, literal addresses have the same STY and STA modes and
// bus behaviour. In particular, no dummy reads from indexed accesses.
fn direct(operand: &str) -> bool {
    operand
        .strip_prefix('$')
        .is_some_and(|s| u16::from_str_radix(s, 16).is_ok())
}

impl Gen<'_> {
    /// A single byte inequality branches to the else arm with A equal
    /// to the immediate on the equality edge. Bypass only the literal
    /// load. The branch remains, and the store keeps its own source span.
    pub(super) fn store_equal_byte(
        &mut self,
        condition: &Value,
        left: usize,
        label: &str,
        other: &[Action],
    ) -> bool {
        if !self.speed_handler || left < 2 {
            return false;
        }
        if let Node::Binary(op, value, constant) = &condition.node
            && op == "!="
            && value.ty == Ty::U8
            && let Some(k) = constant.imm()
            && let [
                Action {
                    effect: Effect::Write(name, None, v),
                    span,
                    ..
                },
            ] = other
            && v.ty == Ty::U8
            && v.imm() == Some(k)
            && self.out[left - 1] == format!("    beq {label}")
        {
            let setter = &self.out[left - 2];
            // A BEQ immediately following LDA or a logical accumulator
            // instruction proves A=0, N=0, Z=1 on entry to the else arm.
            // Omitting LDA #0 preserves every flag and the original read.
            let zero = k == 0
                && ["    lda ", "    eor ", "    and ", "    ora "]
                    .iter()
                    .any(|prefix| setter.starts_with(prefix));
            if !zero && *setter != format!("    cmp #{}", hex(k)) {
                return false;
            }
            self.span = *span;
            self.op("sta", self.addr(name, 0));
            self.change(
                if zero {
                    "reuse zero accumulator on equality edge"
                } else {
                    "reuse compared byte on equality edge"
                },
                2,
                2,
            );
            return true;
        }
        false
    }

    /// Use Y as the source for constant stores before LDY #k / LDA.
    /// Scan a bounded straight-line strip of LDA and direct STA only.
    /// The old LDY kills Y and the following LDA kills A and N/Z.
    /// Mark removed slots empty so call and source indices stay valid.
    fn retain_index(&mut self, code: &mut [String], spans: &[Span]) {
        for end in 1..code.len().saturating_sub(1) {
            let Some(k) = code[end].strip_prefix("    ldy #$") else {
                continue;
            };
            if u8::from_str_radix(k, 16).is_err() || !code[end + 1].starts_with("    lda ") {
                continue;
            }
            let literal = format!("    lda #${k}");
            let mut first = end;
            for i in (end.saturating_sub(32)..end).rev() {
                let line = code[i].as_str();
                if line == literal {
                    first = i;
                } else if !line.strip_prefix("    sta ").is_some_and(direct)
                    && !line
                        .strip_prefix("    lda ")
                        .is_some_and(|op| direct(op) || op.strip_prefix('#').is_some_and(direct))
                {
                    break;
                }
            }
            if first == end {
                continue;
            }
            let mut held = false;
            let mut count = 0;
            for (i, line) in code[first..end].iter_mut().enumerate() {
                if *line == literal {
                    held = true;
                    if i == 0 {
                        line.replace_range(6..7, "y");
                    } else {
                        line.clear();
                    }
                    count += 1;
                } else if line.starts_with("    lda ") {
                    held = false;
                } else if held {
                    line.replace_range(6..7, "y");
                }
            }
            code[end].clear();
            let saved = self.span;
            self.span = spans[first];
            self.change(
                "retain immediate in Y for direct stores and indexed load",
                2 * count,
                2 * count,
            );
            self.span = saved;
        }
    }

    pub(super) fn interrupt_saves(&mut self, r: &Routine, start: usize) -> Saved {
        // Keep the predictable all-path ABI for default, exact and
        // size builds. A stack-page DMA can see the presence of a push.
        if r.attrs.get("opt").is_none_or(|s| s != "speed")
            || self
                .ir
                .resources
                .values()
                .any(|x| x.dma_ram_pages.contains(&1))
            || self.interrupt_calls.len() > 8
        {
            return Saved::BOTH;
        }
        let Some(saved) = Saved::analyze(&self.out[start..], start, &self.interrupt_calls) else {
            return Saved::BOTH;
        };
        // start follows PHA, TXA, PHA, TYA, PHA. The accumulator always
        // remains saved until return from the handler.
        let prologue = start - 5;
        let span = self.lines[prologue];
        let mut old = self.out.split_off(start);
        let locations = self.lines.split_off(start);
        let mut plan = constants::Plan::default();
        if self.speed_handler && self.scratch_y && saved.y {
            self.retain_index(&mut old, &locations);
            if !self.cold.is_empty() && !self.ir.register_locals.contains_key(&r.name) {
                plan = self.retain_across_branches(&mut old, &locations, start);
            }
        }
        self.out.truncate(prologue + 1);
        self.lines.truncate(prologue + 1);
        let mut push = |op: &str, at: Span| {
            self.out.push(op.into());
            self.lines.push(at)
        };
        if saved.x {
            push("    txa", span);
            push("    pha", span);
        }
        if saved.y {
            push("    tya", span);
            push("    pha", span);
        }
        let mut moved = 0;
        for (i, (line, at)) in old.into_iter().zip(locations).enumerate() {
            if let Some(ins) = plan.before.get(&i) {
                push(ins, at);
            }
            if line.is_empty() {
                continue;
            }
            if let Some(dirty) = self.interrupt_calls.get(&(i + start)) {
                let x = dirty.x && !saved.x;
                let y = dirty.y && !saved.y;
                moved += i32::from(x) + i32::from(y);
                if x {
                    push("    txa", at);
                    push("    pha", at);
                }
                if y {
                    push("    tya", at);
                    push("    pha", at);
                }
                push(&line, at);
                if y {
                    push("    pla", at);
                    push("    tay", at);
                }
                if x {
                    push("    pla", at);
                    push("    tax", at);
                }
            } else {
                push(&line, at);
            }
            if let Some(ins) = plan.after.get(&i) {
                push(ins, at);
            }
        }
        let n = i32::from(!saved.x) + i32::from(!saved.y);
        // There is no uniform saving when the body can call a helper.
        self.changes.push(Change {
            line: r.span.line,
            rule: format!(
                "move {} saves to calls that need them ({moved} register saves, 11 cycles per avoided pair)",
                match (saved.x, saved.y) {
                    (false, false) => "X and Y",
                    (false, true) => "X",
                    _ => "Y",
                }
            ),
            cycles_saved: if moved == 0 { 11 * n } else { 0 },
            bytes_saved: 4 * (n - moved),
            proof: None,
            pair_proof: None,
            store_proof: None,
        });
        saved
    }
}
