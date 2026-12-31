mod cold;
mod continuation;
mod guards;
mod index;
mod interrupt;
mod math;
mod profile;
mod registers;
mod serial;
mod transfers;
use super::*;
pub use profile::{BranchProfile, Feedback};
#[derive(Clone, Debug, Serialize)]
pub struct Output {
    pub assembly: String,
    pub lines: Vec<Span>,
    pub ir: Ir,
    pub changes: Vec<Change>,
    pub cache_hits: usize,
    #[serde(skip)]
    choices: Vec<profile::Choice>,
    pub feedback: Option<Feedback>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub line: usize,
    pub rule: String,
    pub cycles_saved: i32,
    pub bytes_saved: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof: Option<crucible::Proof>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pair_proof: Option<Box<crucible::pair::Certificate>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store_proof: Option<Box<crucible::pair::stores::Certificate>>,
}
struct StoreSite<'a> {
    at: &'a Action,
    start: usize,
    changes: usize,
    state: registers::State,
}
struct Gen<'a> {
    guards: guards::Guards,
    index: index::IndexFacts,
    serial: serial::Serial,
    ir: &'a Ir,
    out: Vec<String>,
    lines: Vec<Span>,
    span: Span,
    next: u32,
    loops: Vec<(String, String)>,
    temp: u8,
    opt: Opt,
    policy: Policy,
    checks: bool,
    trap: bool,
    end: String,
    changes: Vec<Change>,
    search: usize,
    pair_in_progress: bool,
    pair_safe: bool,
    explicit_search: Option<usize>,
    engine: crucible::Engine,
    custom_runtime: bool,
    foreground: bool,
    speed_handler: bool,
    allow_cold: bool,
    cold: Vec<cold::Hint>,
    static_returns: BTreeMap<String, bool>,
    interrupt_calls: BTreeMap<usize, interrupt::Saved>,
    scratch_y: bool,
    choices: Vec<profile::Choice>,
    layout_allowed: bool,
}
fn hex(x: i32) -> String {
    format!("${:02X}", x & 255)
}
fn mem(addr: u16) -> String {
    format!("${addr:02X}")
}
fn inverse(b: &str) -> &'static str {
    match b {
        "beq" => "bne",
        "bne" => "beq",
        "bcc" => "bcs",
        "bcs" => "bcc",
        "bpl" => "bmi",
        "bmi" => "bpl",
        "bvc" => "bvs",
        "bvs" => "bvc",
        _ => unreachable!(),
    }
}
impl Gen<'_> {
    fn line(&mut self, s: impl Into<String>) {
        let s = s.into();
        self.index.emitted(&s);
        self.out.push(s);
        self.lines.push(self.span)
    }
    fn raw(&mut self, s: &str) {
        let saved = self.span;
        self.line(".explicit");
        for (i, l) in s.lines().enumerate() {
            self.span.line = saved.line + i;
            self.line(l)
        }
        self.span = saved;
        self.line(".endexplicit")
    }
    fn ins(&mut self, s: &str) {
        for x in s.split(';') {
            if !self.reuse_carry(x.trim()) {
                self.line(format!("    {}", x.trim()))
            }
        }
    }
    fn op(&mut self, s: &str, a: impl std::fmt::Display) {
        self.line(format!("    {s} {a}"))
    }
    fn lab(&mut self) -> String {
        self.next += 1;
        format!("__ax{}", self.next)
    }
    fn label(&mut self, l: &str) {
        self.line(format!("{l}:"))
    }
    fn tmp(&self, i: u8) -> String {
        hex(i32::from(self.temp + i))
    }
    fn fail(&mut self, b: &str) {
        self.trap = true;
        self.op(b, "__ax_fault")
    }
    fn change(&mut self, s: &str, c: u32, b: u32) {
        self.changes.push(Change {
            line: self.span.line,
            rule: s.into(),
            cycles_saved: c as i32,
            bytes_saved: b as i32,
            proof: None,
            pair_proof: None,
            store_proof: None,
        })
    }
    fn addr(&self, n: &str, off: u16) -> String {
        if let Some(a) = self.ir.symbols[n].addr {
            mem(a + off)
        } else if off == 0 {
            n.to_owned()
        } else {
            format!("{n}+{off}")
        }
    }
    // Constant propagation can reveal an invalid dynamic subscript in a
    // runtime-only path. Keep such accesses on the checked Y-index path.
    fn direct_index(&self, n: &str, index: &Value) -> Option<u16> {
        let s = &self.ir.symbols[n];
        let x = u16::try_from(index.imm()?).ok()?;
        (s.ty != Ty::Ptr8 && x < s.count?).then_some(x)
    }
    fn operand(&self, v: &Value, i: u16) -> Option<String> {
        match &v.node {
            Node::Address(name) => Some(format!("#{}{}", if i == 0 { '<' } else { '>' }, name)),
            Node::Imm(x) => Some(format!("#{}", hex(*x >> (8 * i)))),
            Node::Read(n, None) => Some(self.addr(n, i)),
            Node::Read(n, Some(idx)) => self
                .direct_index(n, idx)
                .map(|x| self.addr(n, x * self.ir.symbols[n].stride + i)),
            _ => None,
        }
    }
    fn save(&mut self, wide: bool) {
        self.ins("pha");
        if wide {
            self.ins("txa;pha")
        }
    }
    fn restore(&mut self, wide: bool) {
        if wide {
            self.ins("pla;tax")
        }
        self.ins("pla")
    }
    fn load(&mut self, v: &Value) {
        if !self.pair_safe
            || self.pair_in_progress
            || self.search == 0
            || self.opt == Opt::O0
            || self.custom_runtime
        {
            return self.load_base(v);
        }
        let Some(spec) = crucible::pair::Spec::parse(v, |name| {
            let sym = self.ir.symbols.get(name)?;
            let addr = sym.addr?;
            (sym.ordinary()
                && sym.count.is_none()
                && matches!(addr,0..=0xdf|0x200..=0x7ff)
                && self.index.interrupt_safe(addr))
            .then_some(addr)
        }) else {
            return self.load_base(v);
        };
        // Compare with the actual fallback stream. A failed search leaves
        // the generated code, line mappings and all register facts intact.
        let (start, changes, state) = (self.out.len(), self.changes.len(), self.index.state);
        self.pair_in_progress = true;
        self.load_base(v);
        self.pair_in_progress = false;
        let Some(proof) = self
            .engine
            .pair(spec, &self.out[start..], self.policy, self.search)
        else {
            return;
        };
        self.out.truncate(start);
        self.lines.truncate(start);
        self.changes.truncate(changes);
        self.index.state = state;
        for instruction in proof.assembly().lines() {
            self.line(format!("    {instruction}"))
        }
        let ((c, b), (dc, db)) = (proof.original_cost, proof.replacement_cost);
        self.changes.push(Change {
            line: self.span.line,
            rule: format!(
                "Crucible two-byte window (65,536 inputs, {} candidates, {} refinements)",
                proof.candidates,
                proof.refinements.len()
            ),
            cycles_saved: c as i32 - dc as i32,
            bytes_saved: b as i32 - db as i32,
            proof: None,
            pair_proof: Some(Box::new(proof)),
            store_proof: None,
        })
    }
    fn load_base(&mut self, v: &Value) {
        if self.search > 0
            && self.opt != Opt::O0
            && let Some((n, proof)) =
                crucible::synthesize(v, self.search, &mut self.engine, self.policy)
        {
            let (a, b) = crucible::cost(&proof.original);
            let (c, d) = crucible::cost(&proof.replacement);
            self.op("lda", self.addr(n, 0));
            for step in &proof.replacement {
                self.ins(&step.asm())
            }
            self.changes.push(Change {
                line: self.span.line,
                rule: format!(
                    "Crucible {:?} -> {:?} (256 inputs, {} candidates)",
                    proof.original, proof.replacement, proof.candidates
                ),
                cycles_saved: a as i32 - c as i32,
                bytes_saved: b as i32 - d as i32,
                proof: Some(proof),
                pair_proof: None,
                store_proof: None,
            });
            return;
        }

        let wide = v.ty.bytes() == 2;
        if let Some(a) = self.operand(v, 0) {
            if !self.reuse_load(&a) {
                self.op("lda", a);
            }
            if wide {
                self.op("ldx", self.operand(v, 1).unwrap())
            }
            return;
        }
        match &v.node {
            Node::Read(n, Some(i)) => {
                let offset = self.idx(n, i);
                if self.ir.symbols[n].ty == Ty::Ptr8 {
                    self.op("lda", format!("({}),y", self.addr(n, 0)));
                    return;
                }
                self.op("lda", format!("{},y", self.addr(n, offset)));
                if wide {
                    self.op("ldx", format!("{},y", self.addr(n, offset + 1)))
                }
            }
            Node::Call(n, args) => self.call(n, args),
            Node::Pair(lo, hi) => {
                self.load(lo);
                if let Some(arg) = self.operand(hi, 0) {
                    self.op("ldx", arg);
                } else {
                    self.ins("pha");
                    self.load(hi);
                    self.ins("tax;pla");
                }
            }
            Node::Convert(op, x) => {
                self.load(x);
                match op.as_str() {
                    "hi" => {
                        if x.ty.bytes() == 2 {
                            self.ins("txa")
                        } else {
                            self.ins("lda #0")
                        }
                    }
                    "!" => self.ins("eor #1"),
                    "~" => {
                        self.ins("eor #$ff");
                        if wide {
                            self.ins("tay;txa;eor #$ff;tax;tya")
                        }
                    }
                    _ => {
                        if wide && x.ty.bytes() == 1 {
                            self.ins("ldx #0");
                            if x.ty.signed() {
                                let ok = self.lab();
                                self.ins("cmp #$80");
                                self.op("bcc", &ok);
                                self.ins("dex");
                                self.label(&ok)
                            }
                        }
                    }
                }
            }
            Node::Binary(op, a, b) => {
                if v.ty == Ty::Bool {
                    let yes = self.lab();
                    let end = self.lab();
                    self.branch(v, true, &yes);
                    self.ins("lda #0");
                    self.op("jmp", &end);
                    self.label(&yes);
                    self.ins("lda #1");
                    self.label(&end)
                } else if op == "<<" || op == ">>" {
                    self.load(a);
                    for _ in 0..b.imm().unwrap() {
                        self.shift(op == "<<", a.ty)
                    }
                } else if matches!(op.as_str(), "*%" | "*|" | "*?" | "/" | "%") {
                    self.mul_div(a, b, op)
                } else {
                    self.arith(a, b, op)
                }
            }
            _ => unreachable!(),
        }
    }
    fn check_index(&self, sym: &Symbol, index: &Value) -> bool {
        let (_, count, local) = sym.split_index(index);
        self.checks
            && count < 256
            && !self.guards.proves(sym, local, count)
            && !flow::ranges::fits(local, &self.ir.flow, count - 1)
    }
    fn idx(&mut self, n: &str, index: &Value) -> u16 {
        let sym = &self.ir.symbols[n];
        let (offset, count, i) = sym.split_index(index);
        let stride = if sym.ty == Ty::Ptr8 { 1 } else { sym.stride };
        let guard = self.check_index(sym, index);
        if let Some(x) = self
            .operand(i, 0)
            .filter(|_| stride == 1 && (!self.checks || (!guard && self.use_index_selector())))
        {
            self.load_index(i, x);
            return offset;
        }
        self.load(i);
        if guard {
            self.op("cmp", format!("#{count}"));
            self.fail("bcs")
        }
        if stride > 1 {
            // Binary shift and add uses one temporary. The valid byte offset fits Y.
            if !stride.is_power_of_two() {
                self.op("sta", self.tmp(0));
            }
            for bit in (0..stride.ilog2()).rev() {
                self.ins("asl a");
                if stride & (1 << bit) != 0 {
                    self.ins("clc");
                    self.op("adc", self.tmp(0));
                }
            }
        }
        self.ins("tay");
        offset
    }
    fn call(&mut self, n: &str, args: &[Value]) {
        if self.ir.flow.inlined_into.contains_key(n) {
            let call = self.span;
            self.change(&format!("inline single-use leaf {n}"), 12, 4);
            let child = self.ir.routines.iter().find(|r| r.name == n).unwrap();
            self.actions(&child.body);
            self.span = call;
            return;
        }
        let import = self.ir.imports.get(n);
        if import.is_some()
            || self
                .ir
                .routines
                .iter()
                .any(|r| r.name == n && r.attrs.contains_key("registers"))
        {
            // Evaluate left to right even when arguments touch I/O.
            if args.len() == 1 {
                self.load(&args[0]);
            } else if !args.is_empty() {
                let mut count = 0;
                for arg in args {
                    self.load(arg);
                    self.save(arg.ty.bytes() == 2);
                    count += arg.ty.bytes();
                }
                if count == 3 {
                    self.ins("pla;tay");
                }
                self.ins("pla;tax;pla");
            }
            self.op("jsr", import.map_or(n, |f| &f.symbol));
            return;
        }
        if args.len() == 1 {
            self.load(&args[0]);
            let sym = &self.ir.routines.iter().find(|r| r.name == n).unwrap().args[0];
            self.op("sta", self.addr(sym, 0));
            if args[0].ty.bytes() == 2 {
                self.op("stx", self.addr(sym, 1))
            }
        } else if !args.is_empty() {
            for a in args {
                self.load(a);
                self.save(a.ty.bytes() == 2)
            }
            let r = self.ir.routines.iter().find(|r| r.name == n).unwrap();
            for (name, v) in r.args.iter().zip(args).rev() {
                self.restore(v.ty.bytes() == 2);
                self.op("sta", self.addr(name, 0));
                if v.ty.bytes() == 2 {
                    self.op("stx", self.addr(name, 1))
                }
            }
        }
        if let Some(name) = self
            .ir
            .routines
            .iter()
            .find(|f| f.name == n)
            .and_then(|f| f.attrs.get("switch"))
        {
            self.op(".farcall", format!("{n}, {}", self.addr(name, 0)));
        } else {
            self.op("jsr", n)
        }
    }
    fn shift(&mut self, left: bool, t: Ty) {
        match (left, t.bytes()) {
            (true, 1) => self.ins("asl a"),
            (true, _) => self.ins("asl a;tay;txa;rol a;tax;tya"),
            (false, 1) => self.ins(if t.signed() {
                "cmp #$80;ror a"
            } else {
                "lsr a"
            }),
            (false, _) => {
                self.ins("tay;txa");
                self.ins(if t.signed() {
                    "cmp #$80;ror a"
                } else {
                    "lsr a"
                });
                self.ins("tax;tya;ror a")
            }
        }
    }
    fn pair(&mut self, a: &Value, b: &Value) -> (String, String) {
        let wide = a.ty.bytes() == 2;
        self.load(a);
        if let Some(rhs) = self.operand(b, 0).filter(|_| {
            !wide || !matches!(&b.node,Node::Read(n,_) if self.ir.symbols[n].kind=="reg")
        }) {
            return (
                rhs,
                if wide {
                    self.operand(b, 1).unwrap()
                } else {
                    String::new()
                },
            );
        }
        if !wide && let Some(rhs) = self.indexed_rhs(b) {
            return (rhs, String::new());
        }
        self.save(wide);
        self.load(b);
        self.op("sta", self.tmp(0));
        if wide {
            self.op("stx", self.tmp(1))
        }
        self.restore(wide);
        (self.tmp(0), self.tmp(1))
    }
    fn arith(&mut self, a: &Value, b: &Value, op: &str) {
        let wide = a.ty.bytes() == 2;
        let signed = a.ty.signed();
        if self.opt != Opt::O0
            && matches!(
                (op, b.imm()),
                ("+%" | "-%" | "|" | "^", Some(0)) | ("&", Some(-1))
            )
        {
            self.load(a);
            self.change("identity", 2, 2);
            return;
        }
        // A comparison leaves its operand in A. On the fall-through path
        // the inverse branch condition gives a known carry for wrapping math.
        if self.aggressive()
            && !wide
            && matches!(op, "+%" | "-%")
            && let Some(k) = b.imm()
            && self.ordinary(a)
            && let Some(last) = self.out.last()
            && (last.starts_with("    bcc ") || last.starts_with("    bcs "))
        {
            let carry = last.starts_with("    bcc ");
            let reuse = self.out.len() >= 3
                && self.out[self.out.len() - 2].starts_with("    cmp ")
                && self.out[self.out.len() - 3]
                    == format!("    lda {}", self.operand(a, 0).unwrap());
            if !reuse {
                self.load(a)
            }
            let imm = if op == "+%" {
                k - i32::from(carry)
            } else {
                k - i32::from(!carry)
            };
            self.op(
                if op == "+%" { "adc" } else { "sbc" },
                format!("#{}", hex(imm)),
            );
            self.change("known carry on branch fallthrough", 2, 1);
            return;
        }
        let (lo, hi) = self.pair(a, b);
        let sub = op.starts_with('-');
        let ins = match op {
            "&" => "and",
            "|" => "ora",
            "^" => "eor",
            _ if sub => {
                self.ins("sec");
                "sbc"
            }
            _ => {
                self.ins("clc");
                "adc"
            }
        };
        self.op(ins, lo);
        if wide {
            self.ins("tay;txa");
            self.op(ins, hi)
        }
        if matches!(op, "+?" | "-?" | "+|" | "-|") {
            let bad = if signed {
                "bvs"
            } else if sub {
                "bcc"
            } else {
                "bcs"
            };
            if op.ends_with('?') {
                self.fail(bad)
            } else {
                let done = self.lab();
                self.op(inverse(bad), &done);
                if signed {
                    let min = self.lab();
                    self.op("bpl", &min);
                    self.ins("lda #$7f");
                    if wide {
                        self.ins("ldy #$ff")
                    }
                    self.op("jmp", &done);
                    self.label(&min);
                    self.ins("lda #$80");
                    if wide {
                        self.ins("ldy #0")
                    }
                } else {
                    let sat = if sub { "#0" } else { "#$ff" };
                    self.op("lda", sat);
                    if wide {
                        self.op("ldy", sat)
                    }
                }
                self.label(&done)
            }
        }
        if wide {
            self.ins("tax;tya")
        }
    }
    fn mul_div(&mut self, a: &Value, b: &Value, op: &str) {
        let byte_optimization = matches!(a.ty, Ty::U8 | Ty::I8) && op == "*%";
        let simple_unsigned = a.ty == Ty::U8
            && matches!(op, "/" | "%")
            && (b
                .imm()
                .is_some_and(|n| n >= 128 || (n as u32).is_power_of_two())
                || matches!(self.opt, Opt::O0 | Opt::Os | Opt::Oz));
        let compact_mul = byte_optimization && matches!(self.opt, Opt::Os | Opt::Oz);
        if !(byte_optimization && b.imm().is_some() || simple_unsigned || compact_mul) {
            self.numeric(a, b, op);
            return;
        }
        if matches!(self.opt, Opt::O3 | Opt::Omax | Opt::Os | Opt::Oz)
            && op == "*%"
            && let Some(mult) = b.imm()
            && !(mult as u32).is_power_of_two()
        {
            let mult = mult as u8;
            self.load(a);
            if mult == 0 {
                self.ins("lda #0");
                return;
            }
            let use_mem = !self.custom_runtime
                && matches!(&a.node,Node::Read(n,None) if self.ir.symbols[n].ordinary()&&self.ir.routines.iter().all(|r|r.context==1));
            let src = if use_mem {
                self.operand(a, 0).unwrap()
            } else {
                self.op("sta", self.tmp(0));
                self.tmp(0)
            };
            if (mult as u16 + 1).is_power_of_two() && mult >= 7 {
                for _ in 0..(mult as u16 + 1).trailing_zeros() {
                    self.ins("asl a")
                }
                self.ins("sec");
                self.op("sbc", src)
            } else {
                for bit in (0..mult.ilog2()).rev() {
                    self.ins("asl a");
                    if mult & (1 << bit) != 0 {
                        self.ins("clc");
                        self.op("adc", &src)
                    }
                }
            }
            return;
        }
        if self.opt != Opt::O0 && b.imm().is_some_and(|n| (n as u32).is_power_of_two()) {
            let k = b.imm().unwrap();
            self.load(a);
            if op == "%" {
                self.op("and", format!("#{}", k - 1))
            } else {
                for _ in 0..k.trailing_zeros() {
                    self.shift(op == "*%", Ty::U8)
                }
            }
            return;
        }
        let top = self.lab();
        let skip = self.lab();
        self.load(a);
        if simple_unsigned
            && self.opt != Opt::O0
            && let Some(k @ 128..=255) = b.imm()
        {
            // At most one subtraction, with quotient in C after CMP.
            self.op("cmp", format!("#{}", k));
            if op == "%" {
                self.op("bcc", &skip);
                self.op("sbc", format!("#{}", k));
                self.label(&skip);
            } else {
                self.ins("lda #0;rol a");
            }
            return;
        }
        // Loading a direct byte into A preserves X. Test the new value's
        // zero flag before any reload of the numerator can overwrite it.
        if let Some(rhs) = self.operand(b, 0) {
            self.ins("tax");
            self.op("lda", rhs);
            if op != "*%" && b.imm().is_none_or(|n| n == 0) {
                self.fail("beq");
            }
            self.op("sta", self.tmp(0));
            self.ins("txa");
        } else {
            self.ins("pha");
            self.load(b);
            self.op("sta", self.tmp(0));
            self.ins("pla");
            if op != "*%" {
                self.op("ldx", self.tmp(0));
                self.fail("beq");
            }
        }
        if op == "*%" {
            self.op("sta", self.tmp(1));
            self.ins("lda #0;ldx #8");
            self.label(&top);
            self.op("lsr", self.tmp(0));
            self.op("bcc", &skip);
            self.ins("clc");
            self.op("adc", self.tmp(1));
            self.label(&skip);
            self.op("asl", self.tmp(1));
            self.ins("dex");
            self.op("bne", &top)
        } else {
            self.ins("ldx #0");
            self.label(&top);
            self.op("cmp", self.tmp(0));
            self.op("bcc", &skip);
            self.op("sbc", self.tmp(0));
            self.ins("inx");
            self.op("jmp", &top);
            self.label(&skip);
            if op == "/" {
                self.ins("txa")
            }
        }
    }
    fn aggressive(&self) -> bool {
        !self.custom_runtime
            && matches!(self.opt, Opt::O3 | Opt::Omax | Opt::Os | Opt::Oz)
            && self.ir.routines.iter().all(|r| r.context == 1)
    }
    fn can_fuse(&self) -> bool {
        self.foreground
            && self.ir.flow.tracked_ram
            && self.pair_safe
            && matches!(self.opt, Opt::O3 | Opt::Omax | Opt::Os | Opt::Oz)
    }
    fn ordinary(&self, v: &Value) -> bool {
        matches!(&v.node,Node::Read(n,None) if self.ir.symbols[n].ordinary())
    }
    /// Preserve a single volatile read per condition and use the Z bit
    /// that AND already sets. The back edge takes 9 cycles, or 10 across
    /// a page. Neither can repeat at the 35,464-cycle Dendy frame period.
    /// Keep the ordinary lowering for exact routines and timing fixtures
    /// that target another region.
    fn dendy_wait(&mut self, v: &Value) -> bool {
        if self.opt == Opt::O0 || self.ir.config.region != "dendy" {
            return false;
        }
        let Node::Binary(eq, bits, zero) = &v.node else {
            return false;
        };
        let Node::Binary(and, port, mask) = &bits.node else {
            return false;
        };
        let Node::Read(name, None) = &port.node else {
            return false;
        };
        let sym = &self.ir.symbols[name];
        if eq != "=="
            || and != "&"
            || zero.imm() != Some(0)
            || mask.imm() != Some(0x80)
            || bits.ty != Ty::U8
            || port.ty != Ty::U8
            || sym.kind != "reg"
            || !sym
                .addr
                .is_some_and(|a| (0x2000..0x4000).contains(&a) && a & 7 == 2)
        {
            return false;
        }
        let head = self.lab();
        self.label(&head);
        self.op("lda", self.addr(name, 0));
        self.ins("and #$80");
        self.op("beq", head);
        // Minimum saving on the polling edge, allowing for a page crossing.
        let (cycles, bytes) = if self.speed_handler { (1, 3) } else { (3, 5) };
        self.change(
            "Dendy PPUSTATUS wait with 9 or 10 cycle period",
            cycles,
            bytes,
        );
        true
    }
    fn branch(&mut self, v: &Value, yes: bool, dest: &str) {
        match &v.node {
            Node::Imm(x) => {
                if (*x != 0) == yes {
                    self.op("jmp", dest)
                }
            }
            Node::Convert(op, x) if op == "!" => self.branch(x, !yes, dest),
            Node::Binary(op, a, b) if op == "&&" || op == "||" => {
                if (op == "||") == yes {
                    self.branch(a, yes, dest);
                    self.branch(b, yes, dest)
                } else {
                    let skip = self.lab();
                    self.branch(a, !yes, &skip);
                    self.branch(b, yes, dest);
                    self.label(&skip)
                }
            }
            Node::Binary(op, a, b) if compare(op) => {
                let pred = if yes {
                    op.as_str()
                } else {
                    match op.as_str() {
                        "==" => "!=",
                        "!=" => "==",
                        "<" => ">=",
                        ">=" => "<",
                        ">" => "<=",
                        _ => ">",
                    }
                };
                if self.aggressive()
                    && a.ty == Ty::U8
                    && self.ordinary(a)
                    && let Node::Binary(operator, l, r) = &b.node
                    && matches!(operator.as_str(), "+%" | "-%")
                    && self.ordinary(l)
                    && r.imm().is_some()
                {
                    let reverse = match op.as_str() {
                        "<" => ">",
                        ">" => "<",
                        "<=" => ">=",
                        ">=" => "<=",
                        x => x,
                    };
                    let swapped = Value {
                        ty: Ty::Bool,
                        node: Node::Binary(reverse.into(), b.clone(), a.clone()),
                    };
                    self.branch(&swapped, yes, dest);
                    return;
                }
                let wide = a.ty.bytes() == 2;
                let signed = a.ty.signed() && !matches!(pred, "==" | "!=");
                if matches!(self.opt, Opt::O3 | Opt::Omax | Opt::Os | Opt::Oz)
                    && !wide
                    && b.imm() == Some(0)
                    && matches!(pred, "==" | "!=")
                    && let Node::Binary(mask, x, bits) = &a.node
                    && mask == "&"
                {
                    self.load(x);
                    if bits.imm() == Some(1) {
                        self.ins("lsr a");
                        self.op(if pred == "==" { "bcc" } else { "bcs" }, dest);
                        return;
                    }
                    if let Some(k) = bits.imm() {
                        self.op("and", format!("#{}", hex(k)));
                        self.op(if pred == "==" { "beq" } else { "bne" }, dest);
                        return;
                    }
                    self.ins("pha");
                    self.load(bits);
                    self.op("sta", self.tmp(0));
                    self.ins("pla");
                    self.op("and", self.tmp(0));
                    self.op(if pred == "==" { "beq" } else { "bne" }, dest);
                    return;
                }
                let (lo, hi) = self.pair(a, b);
                let skip = self.lab();
                if wide {
                    self.ins("tay;txa")
                }
                let mut rhs = if wide { hi } else { lo.clone() };
                if signed {
                    self.ins("eor #$80");
                    if let Some(n) = b.imm() {
                        rhs = format!("#{}", hex((n >> if wide { 8 } else { 0 }) ^ 128))
                    } else {
                        self.ins("pha");
                        self.op("lda", rhs);
                        self.ins("eor #$80");
                        self.op("sta", self.tmp(2));
                        self.ins("pla");
                        rhs = self.tmp(2)
                    }
                }
                // Logic instructions set N/Z from A and a typed equality
                // test consumes only Z. RTI restores the caller's flags.
                let logical_flags = self.speed_handler
                    && self.out.last().is_some_and(|s| {
                        ["    ora ", "    eor ", "    and "]
                            .iter()
                            .any(|p| s.starts_with(p))
                    });
                let needs_cmp = wide
                    || b.imm() != Some(0)
                    || !matches!(pred, "==" | "!=")
                    || !(matches!(a.node, Node::Read(..) | Node::Imm(_)) || logical_flags)
                    || self.opt == Opt::O0;
                if needs_cmp {
                    self.op("cmp", rhs)
                } else if logical_flags {
                    self.change("use logical result Z in interrupt branch", 2, 2);
                }
                if wide {
                    match pred {
                        "==" => self.op("bne", &skip),
                        "!=" => self.op("bne", dest),
                        "<" | "<=" => {
                            self.op("bcc", dest);
                            self.op("bne", &skip)
                        }
                        _ => {
                            self.op("bcc", &skip);
                            self.op("bne", dest)
                        }
                    }
                    self.op("cpy", lo)
                }
                match pred {
                    "==" => self.op("beq", dest),
                    "!=" => self.op("bne", dest),
                    "<" => self.op("bcc", dest),
                    ">=" => self.op("bcs", dest),
                    "<=" => {
                        self.op("bcc", dest);
                        self.op("beq", dest)
                    }
                    _ => {
                        self.op("beq", &skip);
                        self.op("bcs", dest)
                    }
                }
                if wide || pred == ">" {
                    self.label(&skip)
                }
            }
            _ => {
                self.load(v);
                self.ins("cmp #0");
                self.op(if yes { "bne" } else { "beq" }, dest)
            }
        }
    }

    fn store(&mut self, n: &str, i: Option<&Value>, v: &Value) {
        if i.is_none() && self.read_serial_bit(n, v) {
            return;
        }
        let wide = v.ty.bytes() == 2;
        if i.is_none()
            && let Node::Pair(lo, hi) = &v.node
            && self.ir.symbols[n].ty == Ty::Ptr8
            && self.can_delay(hi, n)
        {
            self.load(lo);
            self.op("sta", self.addr(n, 0));
            self.load(hi);
            self.op("sta", self.addr(n, 1));
            return;
        }
        if let Some(index) = i.filter(|x| self.direct_index(n, x).is_none()) {
            if let (Node::Read(x, None), Node::Read(y, None)) = (&index.node, &v.node)
                && x == y
                && self.opt != Opt::O0
                && !self.checks
                && self.ir.symbols[x].kind == "zp"
                && self.ir.symbols[n].kind == "ram"
                && !self.custom_runtime
                && self.ir.routines.iter().all(|r| r.context == 1)
            {
                if self.policy.allows(0xa7, false, false, false) {
                    self.op("lax", self.addr(x, 0));
                    self.change("LAX zp for equal index and value", 3, 2)
                } else {
                    self.op("lda", self.addr(x, 0));
                    self.ins("tax");
                    self.change("reuse A for index", 1, 1)
                }
                self.op("sta", format!("{},x", self.addr(n, 0)));

                return;
            }
            let offset = self.idx(n, index);
            let simple = self.operand(v, 0).is_some()
                || if self.holds_store_y(v) {
                    // TYA, PHA, STA tmp, PLA, TAY, LDA tmp
                    self.change("retain destination index across byte expression", 17, 8);
                    true
                } else {
                    false
                };
            if !simple {
                self.ins("tya;pha")
            }
            self.load(v);
            if !simple {
                self.op("sta", self.tmp(0));
                self.ins("pla;tay");
                self.op("lda", self.tmp(0))
            }
            if self.ir.symbols[n].ty == Ty::Ptr8 {
                self.op("sta", format!("({}),y", self.addr(n, 0)));
                return;
            }
            self.op("sta", format!("{},y", self.addr(n, offset)));
            if wide {
                self.ins("txa");
                self.op("sta", format!("{},y", self.addr(n, offset + 1)))
            }
            return;
        }
        if matches!(self.opt, Opt::O3 | Opt::Omax | Opt::Os | Opt::Oz)
            && wide
            && i.is_none()
            && self.ir.symbols[n].ordinary()
            && !self.custom_runtime
            && self.ir.routines.iter().all(|r| r.context == 1)
            && let Node::Binary(op, a, b) = &v.node
            && matches!(op.as_str(), "+%" | "-%")
            && matches!(&a.node,Node::Read(x,None)if x==n)
            && let Some(amt) = b.imm()
            && (1..=255).contains(&amt)
        {
            let add = op == "+%";
            let done = self.lab();
            self.op("lda", self.addr(n, 0));
            self.ins(if add { "clc" } else { "sec" });
            self.op(if add { "adc" } else { "sbc" }, format!("#{amt}"));
            self.op("sta", self.addr(n, 0));
            self.op(if add { "bcc" } else { "bcs" }, &done);
            self.op(if add { "inc" } else { "dec" }, self.addr(n, 1));
            self.label(&done);
            return;
        }
        let off = i.map_or(0, |x| x.imm().unwrap() as u16 * self.ir.symbols[n].stride);
        let addr = self.addr(n, off);
        if !wide
            && i.is_none()
            && self.opt != Opt::O0
            && (self.ir.symbols[n].ordinary() || self.ir.symbols[n].kind == "view")
            && let Node::Binary(op, a, b) = &v.node
            && matches!(&a.node,Node::Read(name,None) if name==n)
            && b.imm() == Some(1)
            && (op == "+%" || op == "-%")
        {
            self.op(if op == "+%" { "inc" } else { "dec" }, addr);
            self.change("RAM increment/decrement", 5, 4);
            return;
        }
        self.load(v);
        self.op("sta", addr);
        if wide {
            self.op("stx", self.addr(n, off + 1))
        }
    }
    // A high byte may be evaluated after the low byte store only if it
    // cannot trap, observe that store or issue any volatile operation.
    fn can_delay(&self, v: &Value, dst: &str) -> bool {
        match &v.node {
            Node::Imm(_) | Node::Address(_) => true,
            Node::Read(src, None) => src != dst && self.ordinary(v),
            Node::Convert(_, inner) => self.can_delay(inner, dst),
            Node::Binary(op, a, b) => {
                !matches!(op.as_str(), "+?" | "-?" | "*?" | "/" | "%")
                    && self.can_delay(a, dst)
                    && self.can_delay(b, dst)
            }
            _ => false,
        }
    }
    // Fuse an induction variable into X only when no interrupt context can
    // observe it and the entire body is a proven RAM-only fill/copy/update.
    fn indexed_loop(&mut self, init: &Action, second: &Action) -> bool {
        if self.checks || !self.can_fuse() {
            return false;
        }
        let Effect::Write(idx, None, start) = &init.effect else {
            return false;
        };
        let Effect::Loop(Some(cond), body) = &second.effect else {
            return false;
        };
        let Node::Binary(c, l, r) = &cond.node else {
            return false;
        };
        let Some(limit) = r.imm() else { return false };
        let index = |v: &Value| matches!(&v.node,Node::Read(n,None) if n==idx);
        if c != "<"
            || !index(l)
            || start.imm() != Some(0)
            || limit < 1
            || start.ty != Ty::U8
            || self.ir.symbols[idx].kind != "zp"
            || !self.ir.private_ram(idx)
        {
            return false;
        }
        let [set, inc] = body.as_slice() else {
            return false;
        };
        let Effect::Write(dst, Some(i), rhs) = &set.effect else {
            return false;
        };
        let Effect::Write(next, None, v) = &inc.effect else {
            return false;
        };
        let Node::Binary(o, a, b) = &v.node else {
            return false;
        };
        let array = |n: &str| {
            let s = &self.ir.symbols[n];
            s.ty == Ty::U8
                && s.kind == "ram"
                && self.ir.private_ram(n)
                && s.count.is_some_and(|k| i32::from(k) >= limit)
        };
        if !index(i) || !array(dst) || next != idx || o != "+%" || !index(a) || b.imm() != Some(1) {
            return false;
        }
        let immediate = |v: &Value| match &v.node {
            Node::Imm(_) => self.operand(v, 0),
            Node::Read(n, None) if n != idx && self.ir.private_ram(n) => self.operand(v, 0),
            _ => None,
        };
        let (load, add) = match &rhs.node {
            Node::Binary(op, l, r) if op == "+%" => {
                let Some(v) = immediate(r) else { return false };
                (&**l, Some(v))
            }
            _ => (rhs, None),
        };
        let (src, pre) = if let Node::Read(n, Some(v)) = &load.node {
            if !index(v) || !array(n) {
                return false;
            }
            (format!("{},x", self.addr(n, 0)), false)
        } else if let Some(v) = immediate(load) {
            if add.is_some() {
                return false;
            }
            (v, true)
        } else {
            return false;
        };
        self.span = init.span;
        let top = self.lab();
        if pre {
            self.op("lda", &src)
        }
        self.ins("ldx #0");
        self.label(&top);
        self.span = set.span;
        if !pre {
            self.op("lda", src)
        }
        if let Some(v) = add {
            self.ins("clc");
            self.op("adc", v)
        }
        self.op("sta", format!("{},x", self.addr(dst, 0)));
        self.span = inc.span;
        self.ins("inx");
        self.op("cpx", format!("#{limit}"));
        self.op("bne", top);
        self.op("stx", self.addr(idx, 0));
        true
    }
    /// Fused ops may add a dummy write or omit the final read. Only a closed
    /// RAM program can establish that these differences are unobservable.
    fn fuse_ram(&mut self, a: &Action, second: &Action) -> bool {
        if !self.can_fuse() || self.checks {
            return false;
        }
        let Effect::Write(n, None, v) = &a.effect else {
            return false;
        };
        if v.ty != Ty::U8 || self.ir.symbols[n].kind != "zp" || !self.ir.private_ram(n) {
            return false;
        }
        let (input, carry) = match &v.node {
            Node::Binary(op, l, r) if op == "|" && r.imm() == Some(1) => (l.as_ref(), true),
            _ => (v, false),
        };
        let Node::Binary(first, base, k) = &input.node else {
            return false;
        };
        let reads = |val: &Value| matches!(&val.node,Node::Read(name,None) if name==n);
        if k.imm() != Some(1) || !reads(base) {
            return false;
        }
        let (rhs, dst, branches) = match &second.effect {
            Effect::If(c, l, r) => (c, None, Some((l, r))),
            Effect::Write(dst, None, v) if dst != n && self.ir.private_ram(dst) => {
                (v, Some(dst), None)
            }
            _ => return false,
        };
        let Node::Binary(op, l, r) = &rhs.node else {
            return false;
        };
        if !matches!(&l.node,Node::Read(source,None) if self.ir.private_ram(source))
            || l.ty != Ty::U8
            || reads(l)
            || !reads(r)
        {
            return false;
        }
        let (byte, setup, cycles, bytes, skip) =
            match (first.as_str(), op.as_str(), carry, branches.is_some()) {
                ("-%", "==", false, true) => (0xc7, None, 3, 2, Some("bne")),
                ("-%", "!=", false, true) => (0xc7, None, 3, 2, Some("beq")),
                ("-%", "<", false, true) => (0xc7, None, 3, 2, Some("bcs")),
                ("-%", ">=", false, true) => (0xc7, None, 3, 2, Some("bcc")),
                ("+%", "-%", false, false) => (0xe7, Some("sec"), 3, 2, None),
                ("<<", "|", false, false) => (0x07, None, 6, 5, None),
                (">>", "^", false, false) => (0x47, None, 6, 5, None),
                ("<<", "&", false, false) => (0x27, Some("clc"), 4, 4, None),
                ("<<", "&", true, false) => (0x27, Some("sec"), 6, 6, None),
                _ => return false,
            };
        if !self.policy.allows(byte, false, false, false) {
            return false;
        }
        self.span = a.span;
        let mnemonic = forge_asm::opcode(byte).mnemonic;
        self.load(l);
        if let Some(ins) = setup {
            self.ins(ins);
        }
        self.op(&mnemonic.to_lowercase(), self.addr(n, 0));
        self.change(
            &format!("{mnemonic} verified zero-page fusion"),
            cycles,
            bytes,
        );
        self.span = second.span;
        if let (Some((yes, no)), Some(skip)) = (branches, skip) {
            let next = self.lab();
            self.op(skip, &next);
            self.actions(yes);
            if no.is_empty() {
                self.label(&next);
            } else {
                let done = self.lab();
                self.op("jmp", &done);
                self.label(&next);
                self.actions(no);
                self.label(&done);
            }
        } else if let Some(dst) = dst {
            self.op("sta", self.addr(dst, 0));
        }
        true
    }
    fn replace_stores(&mut self, first: StoreSite<'_>, second: &Action) -> bool {
        let Some(proof) = self.engine.stores(
            self.ir,
            first.at,
            second,
            &self.out[first.start..],
            self.policy,
            self.search,
        ) else {
            return false;
        };
        self.out.truncate(first.start);
        self.lines.truncate(first.start);
        self.index.state = first.state;
        self.changes.truncate(first.changes);
        for op in &proof.replacement {
            self.span = if proof.update_first != op.starts_with("sta ") {
                first.at.span
            } else {
                second.span
            };
            self.line(format!("    {op}"));
        }
        self.changes.push(Change {
            line: first.at.span.line,
            rule: "Crucible: two RAM writes with a live modified byte".into(),
            cycles_saved: proof.original_cost.0 as i32 - proof.replacement_cost.0 as i32,
            bytes_saved: proof.original_cost.1 as i32 - proof.replacement_cost.1 as i32,
            proof: None,
            pair_proof: None,
            store_proof: Some(Box::new(proof)),
        });
        self.span = second.span;
        true
    }
    fn actions(&mut self, b: &[Action]) {
        let scope = self.guards.mark();
        let mut actions = b.iter().peekable();
        let mut pending = None;
        let store_search = self.can_fuse() && self.search > 0;
        while let Some(a) = actions.next() {
            let previous = pending.take();
            if let Some(n) = actions.peek()
                && !n.rare
                && (self.indexed_loop(a, n) || self.fuse_ram(a, n))
            {
                actions.next();
                continue;
            }
            self.span = a.span;
            let rare = a.rare && self.allow_cold && self.cold.len() < 128;
            match &a.effect {
                Effect::Write(n, None, v) if store_search && v.ty == Ty::U8 => {
                    let site = StoreSite {
                        at: a,
                        start: self.out.len(),
                        changes: self.changes.len(),
                        state: self.index.state,
                    };
                    self.store(n, None, v);
                    if !previous.is_some_and(|p| self.replace_stores(p, a)) {
                        pending = Some(site);
                    }
                }
                Effect::Write(n, i, v) => self.store(n, i.as_ref(), v),
                Effect::Call(n, args) => {
                    let start = self.out.len();
                    self.call(n, args);
                    if !self.foreground
                        && args.is_empty()
                        && self.out.len() == start + 1
                        && self.out[start].starts_with("    jsr ")
                    {
                        self.interrupt_calls
                            .insert(start, interrupt::Saved::callee(self.ir, n));
                    }
                }
                Effect::Match(v, arms, other) => {
                    self.load(v);
                    let end = self.lab();
                    // A leading empty zero case is the common "no work"
                    // path. The remaining cases consume the same A, and
                    // the load already established Z. No second read of
                    // the selector, even for a volatile port.
                    let fast_zero = self.speed_handler
                        && self.allow_cold
                        && arms.len() >= 2
                        && self.cold.len() < 128
                        && arms[0].0 == 0
                        && arms[0].1.is_empty()
                        && self.out.last().is_some_and(|s| s.starts_with("    lda "));
                    let arms = if fast_zero {
                        self.op("beq", &end);
                        let entry = self.lab();
                        self.cold.push(cold::Hint {
                            entry: entry.clone(),
                            hot: end.clone(),
                            needs_jump: true,
                        });
                        self.label(&entry);
                        self.allow_cold = false;
                        self.change("dispatch empty zero case from the selector flags", 2, 2);
                        &arms[1..]
                    } else {
                        arms.as_slice()
                    };
                    for (k, body) in arms {
                        let next = self.lab();
                        self.op("cmp", format!("#{}", hex(*k)));
                        self.op("bne", &next);
                        self.actions(body);
                        self.op("jmp", &end);
                        self.label(&next)
                    }
                    self.actions(other);
                    if fast_zero {
                        self.allow_cold = true;
                    }
                    self.label(&end)
                }
                Effect::Check(v) => {
                    if self.checks {
                        self.trap = true;
                        self.branch(v, false, "__ax_fault")
                    }
                }
                Effect::Raw(s) => self.raw(s),
                Effect::Label(name) => self.label(name),
                Effect::Broadcast(value, targets) => {
                    self.load(value);
                    for (n, index) in targets {
                        let off = index.unwrap_or(0) * self.ir.symbols[n].stride;
                        self.op("sta", self.addr(n, off));
                    }
                }
                Effect::Pack(dest, index, values, stride) => {
                    let width = 1 + (values.len() as u16 - 1) * u16::from(*stride);
                    let max_start = self.ir.symbols[dest].count.unwrap() - width;
                    // Check the entire span before reading any source or
                    // publishing the first byte. SSA can reveal an invalid
                    // subscript in a conditionally executed path.
                    let fixed = index
                        .imm()
                        .filter(|i| *i >= 0 && *i <= i32::from(max_start));
                    if fixed.is_none() {
                        if let Some(op) = self.operand(index, 0) {
                            self.load_index(index, op)
                        } else {
                            self.load(index);
                            self.ins("tay");
                        }
                        if self.checks
                            && max_start < 255
                            && !flow::ranges::fits(index, &self.ir.flow, max_start)
                        {
                            self.op("cpy", format!("#{}", max_start + 1));
                            self.fail("bcs");
                        }
                    }
                    for (k, v) in values.iter().enumerate() {
                        debug_assert!(v.packable());
                        let first = self.out.len();
                        self.load(v);
                        debug_assert!(
                            self.out[first..].iter().all(|line| !matches!(
                                line.split_whitespace().next(),
                                Some("tay" | "ldy" | "iny" | "dey" | "jsr")
                            )),
                            "a packed payload changed Y"
                        );
                        let slot = self.addr(
                            dest,
                            fixed.unwrap_or(0) as u16 + k as u16 * u16::from(*stride),
                        );
                        if fixed.is_some() {
                            self.op("sta", slot)
                        } else {
                            self.op("sta", format!("{slot},y"))
                        }
                    }
                }
                Effect::Unpack(ptr, index, dst) => {
                    self.idx(ptr, index);
                    for (i, n) in dst.iter().enumerate() {
                        if i != 0 {
                            self.ins("iny");
                        }
                        self.op("lda", format!("({}),y", self.addr(ptr, 0)));
                        self.op("sta", self.addr(n, 0));
                    }
                }
                Effect::Return(x) => {
                    if let Some(v) = x {
                        self.load(v)
                    }
                    self.op("jmp", self.end.clone())
                }
                Effect::Break | Effect::Continue => {
                    let (t, e) = self.loops.last().unwrap().clone();
                    self.op(
                        "jmp",
                        if matches!(a.effect, Effect::Break) {
                            e
                        } else {
                            t
                        },
                    )
                }
                Effect::Loop(c, body) => {
                    if body.is_empty() && c.as_ref().is_some_and(|v| self.dendy_wait(v)) {
                        continue;
                    }
                    let t = self.lab();
                    let e = self.lab();
                    self.loops.push((t.clone(), e.clone()));
                    self.label(&t);
                    if let Some(v) = c {
                        self.branch(v, false, &e)
                    }
                    self.actions(body);
                    self.op("jmp", &t);
                    self.label(&e);
                    self.loops.pop();
                }
                Effect::If(c, a, b) => {
                    if self.opt != Opt::O0
                        && let Some(x) = c.imm()
                    {
                        self.actions(if x != 0 { a } else { b });
                        continue;
                    }
                    if !rare
                        && self.aggressive()
                        && let [
                            Action {
                                effect: Effect::Write(x, None, l),
                                ..
                            },
                        ] = a.as_slice()
                        && let [
                            Action {
                                effect: Effect::Write(y, None, r),
                                ..
                            },
                        ] = b.as_slice()
                        && x == y
                        && l.ty.bytes() == 1
                        && let (Some(v), Some(_)) = (l.imm(), r.imm())
                    {
                        let no = self.lab();
                        let store = self.lab();
                        self.branch(c, false, &no);
                        self.span = a[0].span;
                        self.load(l);
                        self.op(if v == 0 { "beq" } else { "bne" }, &store);
                        self.label(&no);
                        self.span = b[0].span;
                        self.load(r);
                        self.label(&store);
                        self.op("sta", self.addr(x, 0));
                        continue;
                    }
                    let no = self.lab();
                    let start = self.out.len();
                    self.branch(c, false, &no);
                    let left = self.out.len();
                    let move_arm = rare
                        && !a.is_empty()
                        && left > start
                        && cold::branch(&self.out[left - 1], &no).is_some();
                    if move_arm {
                        let entry = self.lab();
                        self.cold.push(cold::Hint {
                            entry: entry.clone(),
                            hot: no.clone(),
                            needs_jump: b.is_empty(),
                        });
                        self.label(&entry);
                        self.allow_cold = false;
                    }
                    self.actions(a);
                    if move_arm {
                        self.allow_cold = true;
                    }
                    if b.is_empty() {
                        self.label(&no)
                    } else {
                        let end = self.lab();
                        let jump = self.out.len();
                        self.op("jmp", &end);
                        self.label(&no);
                        if !self.store_equal_byte(c, left, &no, b) {
                            self.actions(b);
                        }
                        let after = self.out.len();
                        self.label(&end);
                        if self.layout_allowed
                            && a.iter().chain(b).all(|item| self.plain_store(item))
                        {
                            self.record_choice(start, left, jump, after, no, end);
                        }
                    }
                    self.guards.after_guard(c, a, b);
                }
            }
        }
        self.guards.restore(scope);
    }
    fn begin(&mut self, attrs: &Attrs) -> Result<()> {
        if let Some((first, last)) = origin_range(attrs, self.span)? {
            self.op(".slide", format!("{},{}", mem(first), mem(last)))
        } else if let Some(at) = attr_num(attrs, "at", self.span)? {
            self.op(".org", mem(at))
        }
        if let Some(al) = attr_num(attrs, "align", self.span)? {
            self.op(".align", al)
        }
        Ok(())
    }
    fn routine(&mut self, r: &Routine) -> Result<()> {
        self.guards.enter(r);
        self.foreground = r.context == 1;
        self.span = r.span;
        self.opt = r.opt;
        self.layout_allowed = r.context == 1
            && r.opt != Opt::O0
            && !r.attrs.contains_key("cycles")
            && !r.attrs.contains_key("budget")
            && !r.attrs.contains_key("ppu_by")
            && !r.attrs.contains_key("oam_by")
            && !flow::has_native_code(&r.body);
        let names_y = |v: &String| v.split(',').any(|reg| reg == "y");
        self.scratch_y = !r.attrs.get("preserve").is_some_and(names_y)
            && r.attrs.get("clobber").is_none_or(names_y);
        self.search = crucible::work_for(self.explicit_search, r.opt);
        self.temp = match r.context {
            2 => 0xf0,
            4 => 0xf8,
            _ => 0xe0,
        };
        self.end = self.lab();
        self.policy = self.ir.config.policy;
        if let Some(p) = r.attrs.get("opcodes") {
            self.policy = p
                .parse()
                .map_err(|_| diag(r.span, "E0150", "invalid @opcodes policy"))?;
            self.op(".opcodes", p)
        }
        self.begin(&r.attrs)?;
        self.label(&r.name);
        if let Some(zp) = attr_num(&r.attrs, "registers", r.span)? {
            let count = r
                .args
                .iter()
                .map(|n| self.ir.symbols[n].ty.bytes() as usize)
                .sum::<usize>();
            for (i, op) in ["sta", "stx", "sty"].iter().take(count).enumerate() {
                self.op(op, mem(zp + i as u16));
            }
        }
        let reset = r.attrs.contains_key("reset");
        let handler = r.attrs.contains_key("irq") || r.attrs.contains_key("nmi");
        self.speed_handler = handler
            && r.attrs.get("opt").is_some_and(|s| s == "speed")
            && !flow::has_native_code(&r.body);
        self.allow_cold =
            r.attrs.get("opt").is_some_and(|s| s == "speed") && !flow::has_native_code(&r.body);
        self.cold.clear();
        let block_start = self.out.len();
        let choices_start = self.choices.len();
        if reset {
            self.ins("sei;cld;ldx #$ff;txs");
            for (n, s) in &self.ir.symbols {
                if matches!(s.kind.as_str(), "ram" | "zp" | "sram") {
                    for (i, x) in s.init.iter().enumerate() {
                        for j in 0..s.ty.bytes() {
                            self.op("lda", format!("#{}", hex(x >> (8 * j))));
                            self.op("sta", self.addr(n, i as u16 * s.ty.bytes() + j))
                        }
                    }
                }
            }
        }
        if handler {
            self.ins("pha;txa;pha;tya;pha")
        }
        let body_start = self.out.len();
        self.interrupt_calls.clear();
        if r.attrs.contains_key("mask_irq") {
            self.ins("php;sei")
        }
        if let Some(bindings) = self.ir.register_locals.get(&r.name) {
            self.transfers(&r.body, bindings);
        } else {
            self.actions(&r.body);
        }
        let end = self.end.clone();
        if self.opt != Opt::O0 && self.out.last() == Some(&format!("    jmp {end}")) {
            self.out.pop();
            self.lines.pop();
        }
        self.label(&end);
        if r.attrs.contains_key("mask_irq") {
            self.ins("plp")
        }
        if handler {
            let saved = self.interrupt_saves(r, body_start);
            if saved.y {
                self.ins("pla;tay")
            }
            if saved.x {
                self.ins("pla;tax")
            }
            self.ins("pla");
            if !self.cold.is_empty() {
                self.label(&format!("__rti_{}", r.name));
            }
            self.ins("rti")
        } else if reset {
            self.op("jmp", &end)
        } else if self.static_returns.contains_key(&r.name) {
            self.label(&format!("__return_{}", r.name));
            self.op("jmp", format!("__resume_{}", r.name));
        } else {
            self.ins("rts")
        }
        if !self.cold.is_empty()
            && self.schedule_cold(block_start, self.ir.register_locals.contains_key(&r.name))
        {
            // Branch feedback offsets within this routine refer to its
            // original layout. Explicit hints take priority.
            self.choices.truncate(choices_start);
        }
        if !self.static_returns.is_empty() && self.connect_returns(r, block_start)? {
            self.choices.truncate(choices_start);
        }
        self.label(&format!("__end_{}", r.name));
        if r.attrs.contains_key("opcodes") {
            self.line(".opcodes default")
        }
        Ok(())
    }
}
pub(crate) fn default_bank(c: &Config) -> usize {
    match c.mapper {
        4 | 5 | 12 | 21 => c.prg_kib.saturating_div(8).saturating_sub(1),
        1 | 2 => c.prg_kib.saturating_div(16).saturating_sub(1),
        _ => 0,
    }
}
fn origin(c: &Config, b: usize) -> u16 {
    let d = default_bank(c);
    match c.mapper {
        4 | 5 | 12 | 21 if b == d => 0xe000,
        4 | 5 | 12 | 21 if b + 1 == d => 0xc000,
        1 | 2 if b == d => 0xc000,
        0 | 3 if c.prg_kib == 16 => 0xc000,
        _ => 0x8000,
    }
}
pub fn emit(p: &Program, ir: Ir, opts: &Options) -> Result<Output> {
    let mut g = Gen {
        guards: guards::Guards::new(&ir, p, opts.checks),
        index: index::IndexFacts::new(p, &ir),
        serial: serial::Serial::analyze(p, &ir),
        ir: &ir,
        out: vec![],
        lines: vec![],
        span: Span::default(),
        next: 0,
        loops: vec![],
        temp: 0xe0,
        opt: opts.opt,
        policy: ir.config.policy,
        checks: opts.checks,
        trap: false,
        end: String::new(),
        changes: vec![],
        engine: crucible::Engine::new(opts.limits.clone()),
        explicit_search: opts.search,
        pair_in_progress: false,
        // A DMA from the stack or scratch page could expose the contents
        // of the expression's temporary bytes even after its result dies.
        pair_safe: ir.flow.tracked_ram && !ir.flow.dma_ram_pages.iter().any(|&page| page <= 1),
        custom_runtime: p.vectors.is_some(),
        scratch_y: true,
        choices: Vec::new(),
        layout_allowed: false,
        foreground: false,
        speed_handler: false,
        allow_cold: false,
        cold: Vec::new(),
        static_returns: continuation::targets(&ir)?,
        interrupt_calls: BTreeMap::new(),
        search: opts.search.unwrap_or(match opts.opt {
            Opt::Omax => 16384,
            Opt::O3 => 256,
            _ => 0,
        }),
    };
    g.engine.prepare(&ir, opts.search);
    for (n, s) in &ir.symbols {
        g.span = s.span;
        if let Some(a) = s.addr {
            g.line(format!("{n} = {}", mem(a)))
        } else if s.kind == "const" && s.count.is_none() {
            g.line(format!("{n} = {}", mem((s.init[0] & s.ty.mask()) as u16)))
        }
    }
    for (s, a) in &p.assembly {
        g.span = *s;
        g.raw(a)
    }
    let default = default_bank(&ir.config);
    let mut banks = BTreeMap::<usize, (Vec<&Routine>, Vec<&Global>)>::new();
    for r in &ir.routines {
        if ir.flow.inlined_into.contains_key(&r.name) {
            continue;
        }
        let b = attr_num(&r.attrs, "bank", r.span)?.map_or(default, usize::from);
        banks.entry(b).or_default().0.push(r)
    }
    for v in &p.globals {
        if v.kind == "rom" || (v.kind == "const" && v.count.is_some()) {
            let b = attr_num(&v.attrs, "bank", v.span)?.map_or(default, usize::from);
            banks.entry(b).or_default().1.push(v)
        }
    }
    let mut vectors = String::new();
    if let Some(v) = &p.vectors {
        vectors = v.clone()
    } else {
        let find = |k: &str| {
            ir.routines
                .iter()
                .find(|r| r.attrs.contains_key(k))
                .map(|r| r.name.as_str())
        };
        if let Some(reset) = find("reset") {
            vectors = format!(
                "{},{},{}",
                find("nmi").unwrap_or("__ax_rti"),
                reset,
                find("irq").unwrap_or("__ax_rti")
            )
        }
    }
    let mut keys = banks.keys().copied().collect::<Vec<_>>();
    keys.retain(|b| *b != default);
    keys.push(default);
    for bank in keys {
        let (routines, data) = banks.remove(&bank).unwrap_or_default();
        if !routines.is_empty() || !data.is_empty() || g.trap || vectors.contains("__ax_rti") {
            let mut base = origin(&ir.config, bank);
            if matches!(ir.config.mapper, 4 | 5 | 12 | 21) && base == 0x8000 {
                let mut requested = None;
                for (attrs, span) in routines
                    .iter()
                    .map(|r| (&r.attrs, r.span))
                    .chain(data.iter().map(|v| (&v.attrs, v.span)))
                {
                    if let Some(at) = attr_num(attrs, "at", span)?
                        .or(origin_range(attrs, span)?.map(|(lo, _)| lo))
                    {
                        let page = at & 0xe000;
                        if !matches!(page, 0x8000 | 0xa000)
                            || requested.is_some_and(|old| old != page)
                        {
                            return err(
                                span,
                                "E0193",
                                "one switchable bank needs one consistent $8000 or $A000 window",
                            );
                        }
                        requested = Some(page);
                    }
                }
                if let Some(window) = requested {
                    base = window;
                }
            }
            g.line(format!(".bank {bank}, {}", mem(base)))
        }
        for r in routines {
            g.routine(r)?
        }
        if bank == default {
            if vectors.contains("__ax_rti") {
                g.label("__ax_rti");
                g.ins("rti")
            }
            if g.trap {
                g.label("__ax_fault");
                g.ins("sei");
                g.ins("jmp __ax_fault")
            }
        }
        for v in data {
            g.span = v.span;
            g.begin(&v.attrs)?;
            if v.attrs.contains_key("page") {
                let size = v.count.unwrap_or(1) * v.ty.bytes();
                let at = attr_num(&v.attrs, "at", v.span)?;
                if size > 256 || at.is_some_and(|addr| (addr & 255) + size > 256) {
                    return err(v.span, "E0151", "data exceeds page");
                }
                if at.is_none() {
                    g.op(".align", 256)
                }
            }
            g.label(&v.name);
            if let Some(path) = v.attrs.get("incbin") {
                g.op(".incbin", path);
                g.op(
                    ".assert",
                    format!(
                        "(* - {}) == {}, \"incbin length differs from declared ROM size\"",
                        v.name,
                        v.count.unwrap()
                    ),
                );
            }
            for chunk in ir.symbols[&v.name].init.chunks(16) {
                g.op(
                    if v.ty.bytes() == 2 { ".word" } else { ".byte" },
                    chunk
                        .iter()
                        .map(|x| mem((*x & v.ty.mask()) as u16))
                        .collect::<Vec<_>>()
                        .join(","),
                )
            }
        }
    }
    for (target, found) in &g.static_returns {
        if !found {
            let r = ir.routines.iter().find(|r| &r.name == target).unwrap();
            return err(
                r.span,
                "E0237",
                format!("@static_return {target} needs one emitted call site"),
            );
        }
    }
    if !vectors.is_empty() {
        g.op(".vectors", vectors)
    }
    for asset in &p.graphics {
        g.span = asset.span;
        g.op(".chr", format!("{}, {}", asset.bank, asset.offset));
        g.op(".incbin", format!("\"{}\"", asset.path));
    }
    let assembly = g.out.join("\n") + "\n";
    Ok(Output {
        assembly,
        lines: g.lines,
        changes: g.changes,
        cache_hits: g.engine.hits,
        choices: g.choices,
        feedback: None,
        ir,
    })
}
