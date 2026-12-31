//! Memory SSA over structured scalar definitions. Interrupts, unknown
//! aliases, raw assembly and calls constrain the usable facts. A loop entry
//! drops reaching definitions rather than assuming a trip count.
use super::*;
mod access;
mod locals;
mod numbering;
pub(crate) mod ranges;
pub use ranges::Guarantee;
#[derive(Debug, Clone, Serialize)]
pub struct Definition {
    pub id: u32,
    pub name: String,
    pub span: Span,
    pub inputs: Vec<u32>,
    pub constant: Option<i32>,
    pub phi: bool,
}
#[derive(Default, Clone, Debug, Serialize)]
pub struct Flow {
    pub ranges: BTreeMap<String, Guarantee>,
    pub inlined_into: BTreeMap<String, String>,
    pub elided_local_stores: Vec<Span>,
    pub defs: Vec<Definition>,
    pub replacements: usize,
    pub specializations: usize,
    pub dead_stores: usize,
    pub dead_actions: usize,
    pub interrupt_observed: Vec<String>,
    pub interrupt_dma: bool,
    pub tracked_ram: bool,
    pub dma_ram_pages: BTreeSet<u8>,
    pub retained_across_calls: usize,
    pub path_constants: usize,
    pub common_values: usize,
    pub zero_page_copies: usize,
}
impl Symbol {
    pub(crate) fn on_page(&self, pages: &BTreeSet<u8>) -> bool {
        let Some(start) = self.addr else { return true };
        let end =
            u32::from(start) + u32::from(self.stride) * u32::from(self.count.unwrap_or(1)) - 1;
        pages
            .iter()
            .any(|&page| (u32::from(start >> 8)..=end >> 8).contains(&u32::from(page)))
    }
}
impl Ir {
    pub(crate) fn private_ram(&self, name: &str) -> bool {
        let s = &self.symbols[name];
        self.flow.tracked_ram
            && s.ordinary()
            && self
                .flow
                .interrupt_observed
                .binary_search_by(|n| n.as_str().cmp(name))
                .is_err()
            && !s.on_page(&self.flow.dma_ram_pages)
    }
}
type Env = BTreeMap<String, u32>;
pub(crate) fn raw(body: &[Action]) -> bool {
    body.iter().any(|a| match &a.effect {
        Effect::Raw(_) => true,
        Effect::If(_, l, r) => raw(l) || raw(r),
        Effect::Loop(_, b) => raw(b),
        Effect::Match(_, a, b) => raw(b) || a.iter().any(|(_, v)| raw(v)),
        _ => false,
    })
}
pub fn has_native_code(body: &[Action]) -> bool {
    raw(body)
}
fn pure(v: &Value, syms: &BTreeMap<String, Symbol>) -> bool {
    match &v.node {
        Node::Imm(_) => true,
        Node::Read(n, None) => syms[n].ordinary(),
        Node::Convert(_, a) => pure(a, syms),
        Node::Binary(op, a, b) => {
            !matches!(op.as_str(), "+?" | "-?" | "*?" | "/" | "%") && pure(a, syms) && pure(b, syms)
        }
        _ => false,
    }
}
fn interval(v: &Value) -> (i32, i32) {
    if let Some(x) = v.imm() {
        return (x, x);
    }
    if !v.ty.signed()
        && let Node::Binary(op, a, b) = &v.node
    {
        if op == "&" {
            return (0, interval(a).1.min(interval(b).1));
        }
        if op == ">>" {
            return (0, interval(a).1 >> b.imm().unwrap_or(0));
        }
        if op == "%"
            && let Some(k) = b.imm().filter(|k| *k != 0)
        {
            return (0, k - 1);
        }
        if op == "|" || op == "^" {
            let x = interval(a).1 | interval(b).1;
            return (0, (1i64 << (32 - x.leading_zeros())) as i32 - 1);
        }
    }
    (v.ty.min(), v.ty.max())
}
pub(crate) fn tracked_ram(ir: &Ir, p: &Program) -> bool {
    let opaque = !p.assembly.is_empty()
        || !ir.imports.is_empty()
        || p.vectors.is_some()
        || ir.routines.iter().any(|r| raw(&r.body))
        || ir.symbols.values().any(|s| {
            s.ty == Ty::Ptr8
                || s.kind == "view"
                || s.kind == "reg"
                    && s.addr.is_some_and(|a| {
                        let end =
                            u32::from(a) + u32::from(s.stride) * u32::from(s.count.unwrap_or(1));
                        a < 0x2000 || end > 0x6000
                    })
        });
    !opaque
}
pub fn optimize(ir: &mut Ir, p: &Program) -> Result<()> {
    let opaque = !tracked_ram(ir, p);
    let mut rules = BTreeMap::new();
    for g in &p.globals {
        if let Some(s) = g.attrs.get("range") {
            let Some((l, h)) = s.split_once(',') else {
                return err(g.span, "E0181", "use @range(min,max)");
            };
            let lo = number(l).ok_or_else(|| diag(g.span, "E0181", "invalid lower bound"))?;
            let hi = number(h).ok_or_else(|| diag(g.span, "E0181", "invalid upper bound"))?;
            let sym = &ir.symbols[&g.name];
            if opaque
                || !matches!(sym.kind.as_str(), "zp" | "ram")
                || sym.count.is_some()
                || lo > hi
                || !g.ty.fits(lo)
                || !g.ty.fits(hi)
                || !sym.init.first().is_some_and(|v| *v >= lo && *v <= hi)
                || !ir.routines.iter().any(|r| r.attrs.contains_key("reset"))
            {
                return err(
                    g.span,
                    "E0181",
                    "range requires a zp or ram scalar with proven initial value and no untracked aliases or assembly",
                );
            }
            rules.insert(
                g.name.clone(),
                Guarantee {
                    min: lo,
                    max: hi,
                    writes: 0,
                    guarded: 0,
                },
            );
        }
    }
    let eligible =
        |r: &Routine| r.context == 1 && matches!(r.opt, Opt::O3 | Opt::Omax | Opt::Os | Opt::Oz);
    let analyze = !opaque && (!rules.is_empty() || ir.routines.iter().any(eligible));
    let access = if !opaque {
        access::Access::analyze(ir, analyze)
    } else {
        access::Access::default()
    };
    ir.flow.tracked_ram = !opaque;
    ir.flow.interrupt_observed = access.interrupt.iter().cloned().collect();
    ir.flow.interrupt_dma = access.dma;
    ir.flow.dma_ram_pages = access.dma_pages.clone();
    ir.flow.ranges = ranges::prove(ir, rules, &access)?;
    if !opaque {
        locals::optimize(ir);
    }
    if !analyze {
        return Ok(());
    }
    let mut specialized = BTreeMap::new();
    for r in &ir.routines {
        if let [
            Action {
                effect: Effect::Return(Some(v)),
                ..
            },
        ] = r.body.as_slice()
            && !r.attrs.contains_key("noinline")
            && r.opt != Opt::O0
            && r.context == 1
            && pure(v, &ir.symbols)
        {
            specialized.insert(r.name.clone(), (r.args.clone(), v.clone()));
        }
    }
    for r in &mut ir.routines {
        if !eligible(r) || ir.register_locals.contains_key(&r.name) {
            continue;
        }
        let mut state = Pass {
            flow: &mut ir.flow,
            write_only: &ir.resources[&r.name].write_only,
            access: &access,
            symbols: &ir.symbols,
            functions: &specialized,
        };
        state.block(&mut r.body, &mut Env::new());
    }
    Ok(())
}
type Functions = BTreeMap<String, (Vec<String>, Value)>;
struct Pass<'a> {
    flow: &'a mut Flow,
    write_only: &'a BTreeSet<String>,
    access: &'a access::Access,
    symbols: &'a BTreeMap<String, Symbol>,
    functions: &'a Functions,
}
impl Pass<'_> {
    fn define(
        &mut self,
        env: &mut Env,
        n: &str,
        span: Span,
        inputs: Vec<u32>,
        constant: Option<i32>,
        phi: bool,
    ) {
        let id = self.flow.defs.len() as u32;
        self.flow.defs.push(Definition {
            id,
            name: n.into(),
            span,
            inputs,
            constant,
            phi,
        });
        env.insert(n.into(), id);
    }
    fn expr(&mut self, v: &mut Value, env: &mut Env, uses: &mut Vec<u32>) {
        match &mut v.node {
            Node::Read(n, None) => {
                if let Some(&id) = env.get(n) {
                    uses.push(id);
                    if let Some(c) = self.flow.defs[id as usize].constant {
                        v.node = Node::Imm(c);
                        self.flow.replacements += 1
                    }
                }
            }
            Node::Read(n, Some(i)) => self.index(n, i, env, uses),
            Node::Window(_, i) => self.expr(i, env, uses),
            Node::Convert(op, a) => {
                self.expr(a, env, uses);
                if let Some(x) = a.imm() {
                    let z = match op.as_str() {
                        "hi" => (x & a.ty.mask()) >> 8,
                        "!" => x ^ 1,
                        "~" => !x,
                        _ => x,
                    };
                    v.node = Node::Imm(v.ty.wrap(z))
                }
            }
            Node::Binary(op, l, r) => {
                self.expr(l, env, uses);
                self.expr(r, env, uses);
                if let (Some(x), Some(y)) = (l.imm(), r.imm())
                    && let Ok(k) = lower::fold(l.ty, op, x, y, Span::default())
                {
                    v.node = Node::Imm(k)
                }
            }
            Node::Call(n, args) => {
                for x in args.iter_mut() {
                    self.expr(x, env, uses)
                }
                if let Some((params, ret)) = self.functions.get(n)
                    && args.iter().all(|x| x.imm().is_some())
                {
                    let mut inner = Env::new();
                    for (p, arg) in params.iter().zip(args) {
                        self.define(&mut inner, p, Span::default(), vec![], arg.imm(), false)
                    }
                    let mut x = ret.clone();
                    self.expr(&mut x, &mut inner, uses);
                    if x.imm().is_some() {
                        *v = x;
                        self.flow.specializations += 1;
                        return;
                    }
                }
                self.flow.retained_across_calls += self.access.invalidate(n, env, self.symbols);
            }
            Node::Pair(lo, hi) => {
                self.expr(lo, env, uses);
                self.expr(hi, env, uses);
            }
            Node::Address(_) | Node::Imm(_) => {}
        }
    }
    fn index(&mut self, n: &str, index: &mut Value, env: &mut Env, uses: &mut Vec<u32>) {
        if self.symbols[n].kind == "reg" {
            // An indexed store always reads a tentative address. An indexed
            // load also reads it on a page crossing. Converting a dynamic
            // register subscript into a constant would drop those accesses.
            // The unexamined index expression itself can contain calls.
            env.clear();
        } else {
            self.expr(index, env, uses);
        }
    }
    fn constrain(&mut self, v: &Value, constant: i32, span: Span, env: &mut Env) {
        if let Node::Read(n, None) = &v.node
            && self.symbols[n].ordinary()
            && !self.access.interrupt.contains(n)
        {
            let sources = env.get(n).copied().into_iter().collect();
            self.define(env, n, span, sources, Some(constant), false);
            self.flow.path_constants += 1;
        }
    }
    fn edges(&mut self, cond: &Value, span: Span, yes: &mut Env, no: &mut Env) {
        match &cond.node {
            Node::Read(_, None) if cond.ty == Ty::Bool => {
                // A raw byte consumed by a boolean test can be any nonzero
                // value. Only the zero edge fixes its entire representation.
                self.constrain(cond, 0, span, no);
            }
            Node::Convert(op, x) if op == "!" => self.edges(x, span, no, yes),
            Node::Binary(op, x, y) if op == "==" || op == "!=" => {
                let equality = if op == "==" { yes } else { no };
                if let Some(c) = x.imm() {
                    self.constrain(y, c, span, equality);
                } else if let Some(c) = y.imm() {
                    self.constrain(x, c, span, equality);
                }
            }
            _ => {}
        }
    }
    fn join(&mut self, span: Span, left: &mut Env, right: &Env) {
        // Only definitions present on every live incoming edge survive.
        left.retain(|n, _| right.contains_key(n));
        let conflicts = left
            .iter()
            .filter(|(n, id)| right[*n] != **id)
            .map(|(n, &a)| (n.clone(), a, right[n]))
            .collect::<Vec<_>>();
        for (n, a, b) in conflicts {
            let x = self.flow.defs[a as usize].constant;
            let y = self.flow.defs[b as usize].constant;
            self.define(
                left,
                &n,
                span,
                vec![a, b],
                if x == y { x } else { None },
                true,
            );
        }
    }
    // A true result means this edge can fall through to the next action.
    fn block(&mut self, b: &mut Vec<Action>, env: &mut Env) -> bool {
        numbering::rewrite(b, self.symbols, self.access, self.flow, self.write_only);
        let mut out: Vec<Action> = vec![];
        let mut terminated = false;
        for mut a in std::mem::take(b) {
            if terminated {
                self.flow.dead_actions += 1;
                continue;
            }
            let mut uses = vec![];
            match &mut a.effect {
                Effect::Write(n, i, v) => {
                    if let Some(idx) = i {
                        self.index(n, idx, env, &mut uses)
                    }
                    self.expr(v, env, &mut uses);
                    if i.is_none()
                        && self.symbols[n].ordinary()
                        && !self.access.interrupt.contains(n)
                    {
                        if !self.symbols[n].on_page(&self.access.interrupt_pages) && v.imm().is_some() && out.last().is_some_and(|p| matches!(&p.effect,Effect::Write(prev,None,x) if prev==n && pure(x,self.symbols))){
                            out.pop();
                            self.flow.dead_stores+=1;
                        }
                        self.define(env, n, a.span, uses, v.imm(), false)
                    }
                }
                Effect::Return(x) => {
                    if let Some(v) = x {
                        self.expr(v, env, &mut uses)
                    }
                    terminated = true
                }
                Effect::Continue | Effect::Break => terminated = true,
                Effect::Broadcast(v, _) => {
                    self.expr(v, env, &mut uses);
                    env.clear();
                }
                Effect::Pack(_, idx, values, _) => {
                    self.expr(idx, env, &mut uses);
                    for v in values {
                        self.expr(v, env, &mut uses);
                    }
                    env.clear();
                }
                Effect::Call(n, args) => {
                    for v in args {
                        self.expr(v, env, &mut uses)
                    }
                    self.flow.retained_across_calls += self.access.invalidate(n, env, self.symbols);
                }
                Effect::If(cond, l, r) => {
                    self.expr(cond, env, &mut uses);
                    if let Some(x) = cond.imm() {
                        let mut chosen = if x == 0 {
                            std::mem::take(r)
                        } else {
                            std::mem::take(l)
                        };
                        terminated = !self.block(&mut chosen, env);
                        out.extend(chosen);
                        self.flow.dead_actions += 1;
                        continue;
                    }
                    let mut right = env.clone();
                    self.edges(cond, a.span, env, &mut right);
                    match (self.block(l, env), self.block(r, &mut right)) {
                        (true, true) => self.join(a.span, env, &right),
                        (false, true) => *env = right,
                        (false, false) => terminated = true,
                        (true, false) => {}
                    }
                }
                Effect::Loop(_, body) => {
                    env.clear();
                    self.block(body, &mut Env::new());
                }
                Effect::Match(sel, arms, otherwise) => {
                    self.expr(sel, env, &mut uses);
                    if let Some(k) = sel.imm() {
                        let mut chosen = arms
                            .iter_mut()
                            .find(|(v, _)| *v == k)
                            .map(|(_, b)| std::mem::take(b))
                            .unwrap_or_else(|| std::mem::take(otherwise));
                        terminated = !self.block(&mut chosen, env);
                        out.extend(chosen);
                        self.flow.dead_actions += 1;
                        continue;
                    }
                    let mut merged: Option<Env> = None;
                    for (k, body) in arms {
                        let mut state = env.clone();
                        self.constrain(sel, *k, a.span, &mut state);
                        if self.block(body, &mut state) {
                            if let Some(left) = &mut merged {
                                self.join(a.span, left, &state);
                            } else {
                                merged = Some(state);
                            }
                        }
                    }
                    match (self.block(otherwise, env), merged) {
                        (true, Some(other)) => self.join(a.span, env, &other),
                        (false, Some(other)) => *env = other,
                        (false, None) => terminated = true,
                        (true, None) => {}
                    }
                }
                Effect::Check(v) => {
                    self.expr(v, env, &mut uses);
                    env.clear()
                }
                Effect::Raw(_) | Effect::Label(_) | Effect::Unpack(..) => env.clear(),
            }
            out.push(a)
        }
        *b = out;
        !terminated
    }
}
