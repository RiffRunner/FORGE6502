//! Lexical storage uses fixed memory. Parent and child activations can
//! overlap, as can different interrupt contexts. Siblings cannot overlap
//! in the checked, acyclic, single-threaded AXIOM call graph.
use super::*;

#[derive(Debug, Clone, Serialize)]
pub struct Local {
    pub owner: String,
    pub name: String,
    pub symbol: String,
    pub placement: Placement,
    /// Inclusive statement interval in the expanded AXIR traversal.
    pub first: usize,
    pub last: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct LocalSlot {
    pub addr: u16,
    pub bytes: u16,
    pub bindings: Vec<usize>,
}

fn references(body: &[Action], uses: &mut BTreeMap<String, usize>) {
    fn count(n: &str, u: &mut BTreeMap<String, usize>) {
        if let Some(x) = u.get_mut(n) {
            *x += 1
        }
    }
    fn expression(v: &Value, u: &mut BTreeMap<String, usize>) {
        match &v.node {
            Node::Read(n, i) => {
                count(n, u);
                if let Some(v) = i {
                    expression(v, u);
                }
            }
            Node::Pair(a, b) | Node::Binary(_, a, b) => {
                expression(a, u);
                expression(b, u)
            }
            Node::Convert(_, x) | Node::Window(_, x) => expression(x, u),
            Node::Call(_, args) => {
                for v in args {
                    expression(v, u)
                }
            }
            _ => {}
        }
    }
    for action in body {
        match &action.effect {
            Effect::Write(n, i, v) => {
                count(n, uses);
                if let Some(i) = i {
                    expression(i, uses)
                }
                expression(v, uses);
            }
            Effect::Return(Some(v)) | Effect::Check(v) | Effect::Broadcast(v, _) => {
                expression(v, uses)
            }
            Effect::Call(_, args) => {
                for a in args {
                    expression(a, uses)
                }
            }
            Effect::If(c, a, b) => {
                expression(c, uses);
                references(a, uses);
                references(b, uses)
            }
            Effect::Match(v, arms, other) => {
                expression(v, uses);
                for (_, body) in arms {
                    references(body, uses)
                }
                references(other, uses);
            }
            Effect::Loop(c, body) => {
                if let Some(c) = c {
                    expression(c, uses)
                }
                references(body, uses)
            }
            Effect::Pack(_, i, values, _) => {
                expression(i, uses);
                for v in values {
                    expression(v, uses);
                }
            }
            Effect::Unpack(p, i, names) => {
                count(p, uses);
                expression(i, uses);
                for n in names {
                    count(n, uses)
                }
            }
            _ => {}
        }
    }
}

impl Lower<'_> {
    pub(super) fn allocate_locals(&mut self, p: &Program) -> Result<()> {
        if self.ir.locals.is_empty() {
            return Ok(());
        }
        assign_registers(&mut self.ir)?;
        // Separate slots are the conservative fallback when the call graph
        // can be bypassed or a raw pointer could name a compiler slot.
        let closed = flow::tracked_ram(&self.ir, p);
        // In an open unit the caller can make a per-function ABI promise
        // about its hidden references. This never permits sharing with a
        // non-participant and does not establish general SSA/alias facts.
        let mut private = false;
        let mut routines = BTreeMap::new();
        let mut uses = self
            .ir
            .locals
            .iter()
            .map(|l| (l.symbol.clone(), 0usize))
            .collect::<BTreeMap<_, _>>();
        for r in &self.ir.routines {
            let assumes = r.attrs.contains_key("assume");
            private |= assumes;
            routines.insert(r.name.clone(), (r.context, r.opt, assumes));
            references(&r.body, &mut uses);
        }
        // Reachability is needed only for routines that own locals. At
        // most 4096 such routines use a 2 MiB bit matrix.
        let mut ids = BTreeMap::new();
        for l in &self.ir.locals {
            let id = ids.len();
            ids.entry(l.owner.clone()).or_insert(id);
        }
        let mut conflicts = vec![vec![0u64; ids.len().div_ceil(64)]; ids.len()];
        if closed || private {
            for (name, &id) in &ids {
                let mut seen = BTreeSet::new();
                let mut visit = vec![name];
                while let Some(node) = visit.pop() {
                    if !seen.insert(node) {
                        continue;
                    }
                    if let Some(&other) = ids.get(node) {
                        conflicts[id][other / 64] |= 1 << (other % 64);
                        conflicts[other][id / 64] |= 1 << (id % 64);
                    }
                    visit.extend(&self.ir.call_graph[node]);
                }
            }
        }
        let compatible = |a: &Local, b: &Local| {
            let (ca, oa, pa) = routines[&a.owner];
            let (cb, ob, pb) = routines[&b.owner];
            if !(closed || pa && pb) || ca != cb || ca == 0 || oa == Opt::O0 || ob == Opt::O0 {
                return false;
            }
            if a.owner == b.owner {
                return a.last < b.first || b.last < a.first;
            }
            let (i, j) = (ids[&a.owner], ids[&b.owner]);
            conflicts[i][j / 64] & (1 << (j % 64)) == 0
        };
        let placement = |l: &Local, t: Ty| {
            if t == Ty::Ptr8 {
                Placement::Zp
            } else {
                l.placement
            }
        };
        let mut order = (0..self.ir.locals.len()).collect::<Vec<_>>();
        order.sort_by_key(|&i| {
            let l = &self.ir.locals[i];
            let ty = self.ir.symbols[&l.symbol].ty;
            (
                placement(l, ty) == Placement::Auto,
                std::cmp::Reverse(uses[&l.symbol]),
                std::cmp::Reverse(ty.bytes()),
                i,
            )
        });
        let room = self.ir.limits.get("zp").copied().unwrap_or(256).min(256);
        let mut used = 256 - self.ram[..0xe0].iter().filter(|x| !**x).count();
        for id in order {
            let local = &self.ir.locals[id];
            if matches!(local.placement, Placement::A | Placement::X | Placement::Y) {
                continue;
            }
            let sym = &self.ir.symbols[&local.symbol];
            let (size, span) = (sym.ty.bytes(), sym.span);
            let requested = placement(local, sym.ty);
            let reuse = self.ir.slots.iter().position(|slot| {
                let zp = slot.addr < 256;
                slot.bytes == size
                    && !(zp && requested == Placement::Ram || !zp && requested == Placement::Zp)
                    && slot
                        .bindings
                        .iter()
                        .all(|&other| compatible(local, &self.ir.locals[other]))
            });
            let addr = if let Some(i) = reuse {
                let slot = &mut self.ir.slots[i];
                slot.bindings.push(id);
                slot.addr
            } else {
                let alloc = Attrs::new();
                let address = match requested {
                    Placement::Zp => self.allocate("zp", size, &alloc, span)?,
                    Placement::Ram => self.allocate("ram", size, &alloc, span)?,
                    Placement::A | Placement::X | Placement::Y => {
                        unreachable!("register placement has no slot")
                    }
                    Placement::Auto if used + usize::from(size) <= room => self
                        .allocate("zp", size, &alloc, span)
                        .or_else(|_| self.allocate("ram", size, &alloc, span))?,
                    Placement::Auto => self.allocate("ram", size, &alloc, span)?,
                };
                if address < 256 {
                    used += usize::from(size);
                }
                self.ir.slots.push(LocalSlot {
                    addr: address,
                    bytes: size,
                    bindings: vec![id],
                });
                address
            };
            let name = &self.ir.locals[id].symbol;
            self.ir.symbols.get_mut(name).unwrap().addr = Some(addr);
        }
        Ok(())
    }
}

// Register locals have lexical ownership but no address. Check every
// clobber and join before emission. Never spill to hidden memory.
fn assign_registers(ir: &mut Ir) -> Result<()> {
    let mut ends = BTreeMap::new();
    for l in &ir.locals {
        let reg = match l.placement {
            Placement::A => 'a',
            Placement::X => 'x',
            Placement::Y => 'y',
            _ => continue,
        };
        let sym = &ir.symbols[&l.symbol];
        if sym.ty != Ty::U8 {
            return err(sym.span, "E0234", "register locals require u8");
        }
        if ends
            .insert((l.owner.as_str(), reg), l.last)
            .is_some_and(|last| last >= l.first)
        {
            return err(
                sym.span,
                "E0234",
                format!("overlapping bindings in register {reg}"),
            );
        }
        ir.register_locals
            .entry(l.owner.clone())
            .or_default()
            .insert(l.symbol.clone(), reg);
    }
    for r in &ir.routines {
        let Some(held) = ir.register_locals.get(&r.name) else {
            continue;
        };
        let invalid = |s| {
            diag(
                s,
                "E0235",
                "a register transfer function requires no arguments, result, register ABI or storage assumption",
            )
        };
        if !r.args.is_empty()
            || r.ret.is_some()
            || r.attrs.contains_key("registers")
            || r.attrs.contains_key("assume")
        {
            return Err(invalid(r.span));
        }
        validate_transfers(ir, held, &r.body, TransferState::default())?;
    }
    Ok(())
}

#[derive(Default, Clone, Copy)]
struct TransferState<'a> {
    accumulator: Option<&'a str>,
    returned: bool,
}
impl<'a> TransferState<'a> {
    fn merge(self, other: Self) -> Self {
        if self.returned {
            return other;
        }
        if other.returned || self.accumulator == other.accumulator {
            return self;
        }
        Self::default()
    }

    fn require(self, name: &str, reg: char, span: Span) -> Result<()> {
        if reg == 'a' && self.accumulator != Some(name) {
            return err(
                span,
                "E0241",
                "the accumulator binding was overwritten on a continuing path. Use reg(x) or reg(y), or reload A before this use",
            );
        }
        Ok(())
    }
}

impl Value {
    /// Only in-place, wrapping unit steps have a single implied encoding.
    /// In particular, an indexed load from a live port must never be repeated.
    pub(crate) fn index_step(&self, dst: &str, reg: char) -> Option<&'static str> {
        let Node::Binary(op, lhs, rhs) = &self.node else {
            return None;
        };
        if self.ty != Ty::U8
            || lhs.ty != Ty::U8
            || rhs.ty != Ty::U8
            || !matches!(&lhs.node, Node::Read(name, None) if name == dst)
            || rhs.imm() != Some(1)
        {
            return None;
        }
        match (reg, op.as_str()) {
            ('x', "+%") => Some("inx"),
            ('x', "-%") => Some("dex"),
            ('y', "+%") => Some("iny"),
            ('y', "-%") => Some("dey"),
            _ => None,
        }
    }
}

/// LDX, LDY, wrapping index steps and comparisons leave A intact. An ordinary memory copy
/// loads A before storing it. Reject a later read of any such displaced
/// binding, even when only one incoming path would overwrite the byte.
fn validate_transfers<'a>(
    ir: &Ir,
    held: &BTreeMap<String, char>,
    body: &'a [Action],
    mut state: TransferState<'a>,
) -> Result<TransferState<'a>> {
    let direct = |name: &str, index: Option<&Value>| {
        let sym = &ir.symbols[name];
        sym.ty == Ty::U8
            && match (sym.count, index) {
                (None, None) => true,
                (Some(n), Some(v)) => v.imm().is_some_and(|i| (0..i32::from(n)).contains(&i)),
                _ => false,
            }
    };
    for action in body {
        let span = action.span;
        let reject = || {
            diag(
                span,
                "E0235",
                "register transfers permit direct u8 assignments, broadcasts, wrapping X/Y steps by one, register comparisons with literal bytes and return",
            )
        };
        let (v, dst) = match &action.effect {
            Effect::Return(None) => {
                state.returned = true;
                continue;
            }
            Effect::If(cond, yes, no) => {
                let Node::Binary(op, x, k) = &cond.node else {
                    return Err(reject());
                };
                let Node::Read(name, None) = &x.node else {
                    return Err(reject());
                };
                let Some(&reg) = held.get(name) else {
                    return Err(reject());
                };
                if !matches!(op.as_str(), "==" | "!=" | "<" | ">=" | ">" | "<=")
                    || x.ty != Ty::U8
                    || k.ty != Ty::U8
                    || !k.imm().is_some_and(|v| (0..=255).contains(&v))
                {
                    return Err(reject());
                }
                state.require(name, reg, span)?;
                let left = validate_transfers(ir, held, yes, state)?;
                let right = validate_transfers(ir, held, no, state)?;
                state = left.merge(right);
                continue;
            }
            Effect::Write(name, index, v) if direct(name, index.as_ref()) => {
                (v, held.get(name).map(|reg| (name.as_str(), *reg)))
            }
            Effect::Broadcast(v, targets)
                if targets.iter().all(|(name, _)| !held.contains_key(name)) =>
            {
                (v, None)
            }
            _ => return Err(reject()),
        };
        if v.ty != Ty::U8 {
            return Err(reject());
        }
        if let Some((name, reg)) = dst
            && v.index_step(name, reg).is_some()
        {
            continue;
        }
        let src = match &v.node {
            Node::Imm(_) => None,
            Node::Read(name, index) if direct(name, index.as_deref()) => {
                if let Some(&reg) = held.get(name) {
                    state.require(name, reg, span)?;
                }
                held.get(name)
            }
            _ => return Err(reject()),
        };
        match (src, dst) {
            (Some(_), Some(_)) => return Err(reject()),
            (None, Some((name, 'a'))) => state.accumulator = Some(name),
            (None, None) => state.accumulator = None,
            _ => (),
        }
    }
    Ok(state)
}
