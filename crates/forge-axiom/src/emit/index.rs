//! Keep ordinary byte indices in Y across proven control-flow edges.
//! Invalidations track physical locations, including overlaid lexical slots.
//! Unknown code, aliases and indexed zero-page stores lose the fact.
use super::*;

#[derive(Default)]
pub(super) struct IndexFacts {
    pub(super) state: registers::State,
    joins: registers::Joins,
    interrupt_writes: Option<BTreeSet<u16>>,
}

fn internal(s: &Symbol) -> bool {
    s.ordinary() || s.kind == "field" && s.addr.is_some_and(|a| a < 0x800)
}
fn mark_writes(ir: &Ir, body: &[Action], out: &mut BTreeSet<u16>) {
    for a in body {
        match &a.effect {
            Effect::Write(n, _, _) | Effect::Pack(n, ..) => {
                let s = &ir.symbols[n];
                if internal(s)
                    && let Some(at) = s.addr
                {
                    // Account for the whole possible Y displacement even
                    // when bounds checks are disabled on the handler.
                    if s.count.is_some() {
                        if at < 256 {
                            out.extend(0..=255);
                        }
                        out.extend((0..=256).map(|i| (at + i) & 0x7ff));
                    } else {
                        out.extend(at..at + s.ty.bytes())
                    }
                }
            }
            Effect::Broadcast(_, targets) => {
                for (name, index) in targets {
                    let s = &ir.symbols[name];
                    if internal(s)
                        && let Some(at) = s.addr
                    {
                        out.insert(at + index.unwrap_or(0) * s.stride);
                    }
                }
            }
            Effect::If(_, l, r) => {
                mark_writes(ir, l, out);
                mark_writes(ir, r, out);
            }
            Effect::Match(_, arms, other) => {
                for (_, arm) in arms {
                    mark_writes(ir, arm, out)
                }
                mark_writes(ir, other, out);
            }
            Effect::Loop(_, b) => mark_writes(ir, b, out),
            _ => {}
        }
    }
}

impl IndexFacts {
    pub(super) fn new(p: &Program, ir: &Ir) -> Self {
        if !flow::tracked_ram(ir, p) {
            return Self::default();
        }
        let mut writes = BTreeSet::new();
        for r in &ir.routines {
            if r.context != 1 {
                mark_writes(ir, &r.body, &mut writes);
                for n in &r.args {
                    let s = &ir.symbols[n];
                    if let Some(at) = s.addr {
                        writes.extend(at..at + s.ty.bytes());
                    }
                }
            }
        }
        Self {
            interrupt_writes: Some(writes),
            ..Self::default()
        }
    }

    pub(super) fn emitted(&mut self, line: &str) {
        if self.interrupt_writes.is_some() {
            self.joins.emit(&mut self.state, line);
        }
    }

    pub(super) fn interrupt_safe(&self, addr: u16) -> bool {
        self.interrupt_writes
            .as_ref()
            .is_some_and(|writes| !writes.contains(&addr))
    }
}

pub(super) fn disjoint(addr: u16, operand: &str) -> bool {
    let (base, idx) = operand.split_once(',').unwrap_or((operand, ""));
    let Some(at) = base
        .strip_prefix('$')
        .and_then(|v| u16::from_str_radix(v, 16).ok())
    else {
        return false;
    };
    if at >= 0x800 {
        return false;
    }
    match idx {
        "" => at != addr,
        "x" | "y" => !(at < 256 && addr < 256) && addr.wrapping_sub(at) & 0x7ff > 255,
        _ => false,
    }
}

impl Gen<'_> {
    pub(super) fn use_register_facts(&self) -> bool {
        self.index.interrupt_writes.is_some()
            && !self.custom_runtime
            && matches!(self.opt, Opt::O3 | Opt::Omax | Opt::Oz | Opt::Os)
    }
    pub(super) fn use_index_selector(&self) -> bool {
        self.scratch_y
            && !self.custom_runtime
            && matches!(self.opt, Opt::O3 | Opt::Omax | Opt::Oz | Opt::Os)
    }
    pub(super) fn load_index(&mut self, i: &Value, operand: String) {
        let addr = if self.use_index_selector()
            && let Some(writes) = &self.index.interrupt_writes
            && let Node::Read(n, None) = &i.node
            && self.ir.symbols[n].ordinary()
        {
            self.ir.symbols[n].addr.filter(|a| !writes.contains(a))
        } else {
            None
        };
        if let Some(at) = addr
            && self.index.state.held == addr
        {
            // idx callers overwrite NZ before inspecting it. They need
            // only the Y value, never the flags of this omitted LDY.
            if at < 256 {
                self.change("reuse zero-page index in Y", 3, 2);
            } else {
                self.change("reuse RAM index in Y", 4, 3);
            }
        } else {
            self.op("ldy", operand);
            self.index.state.held = addr;
        }
    }

    // The RHS must admit LDY index followed by a single absolute,Y
    // read. LDY preserves the left operand in A. The final operation
    // reads the same effective address, including page-cross dummy cycles.
    pub(super) fn indexed_rhs(&mut self, b: &Value) -> Option<String> {
        if !self.use_index_selector() {
            return None;
        }
        let Node::Read(n, Some(i)) = &b.node else {
            return None;
        };
        let s = &self.ir.symbols[n];
        // A PRG table read through absolute,Y has the same effective and
        // dummy addresses with ORA/ADC/etc. as with the original LDA.
        let data = internal(s) || matches!(s.kind.as_str(), "rom" | "const");
        let (offset, _, local) = s.split_index(i);
        if s.stride != 1
            || s.ty.bytes() != 1
            || !data
            || !self.ordinary(local)
            || self.check_index(s, i)
        {
            return None;
        }
        let operand = self.operand(local, 0)?;
        self.load_index(local, operand);
        // PHA, LDA abs,Y, STA tmp, PLA, op tmp -> op abs,Y
        self.change("indexed byte operand in accumulator", 13, 6);
        Some(format!("{},y", self.addr(n, offset)))
    }

    // Byte expressions that keep the destination index in Y. Both
    // inputs can refer to the same index only when it cannot be changed
    // asynchronously. No calls, widening operations or helper loops.
    fn same_y_read(&self, v: &Value) -> bool {
        if self.operand(v, 0).is_some() {
            return true;
        }
        let Node::Read(n, Some(i)) = &v.node else {
            return false;
        };
        let s = &self.ir.symbols[n];
        let (_, _, local) = s.split_index(i);
        self.index.state.held.is_some()
            && internal(s)
            && !self.check_index(s, i)
            && s.stride == 1
            && matches!(&local.node,Node::Read(name,None) if self.ordinary(local)
                && self.ir.symbols[name].addr==self.index.state.held)
    }
    pub(super) fn holds_store_y(&self, v: &Value) -> bool {
        if !self.use_index_selector() || v.ty.bytes() != 1 || !self.scratch_y {
            return false;
        }
        match &v.node {
            Node::Read(..) | Node::Imm(_) => self.same_y_read(v),
            Node::Convert(_, src) => self.holds_store_y(src),
            Node::Binary(op, l, r)
                if v.ty != Ty::Bool
                    && matches!(
                        op.as_str(),
                        "+%" | "-%" | "+?" | "-?" | "+|" | "-|" | "&" | "|" | "^" | "<<" | ">>"
                    ) =>
            {
                self.same_y_read(r) && self.holds_store_y(l)
            }
            _ => false,
        }
    }
}
