//! Finite byte sets for resource invariants and index bounds.
//! At each routine entry all declared intervals hold. Validate that every
//! reachable write preserves them. Refinements from branches are local to
//! the path. A call, unknown alias or unbounded back edge clears these facts.
use super::*;

#[derive(Clone, Debug, Serialize)]
pub struct Guarantee {
    pub min: i32,
    pub max: i32,
    pub writes: u32,
    pub guarded: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Set([u64; 4]);
impl Set {
    const ALL: Self = Self([u64::MAX; 4]);
    fn number(x: u8) -> Self {
        let mut result = Self::default();
        result.insert(x);
        result
    }
    fn insert(&mut self, x: u8) {
        self.0[usize::from(x / 64)] |= 1u64 << (x % 64)
    }
    fn filter(self, pred: impl Fn(u8) -> bool) -> Self {
        let mut set = Self::default();
        for x in self.values() {
            if pred(x) {
                set.insert(x)
            }
        }
        set
    }
    fn union(self, other: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i] | other.0[i]))
    }
    fn count(self) -> usize {
        self.0.into_iter().map(|x| x.count_ones() as usize).sum()
    }
    fn values(self) -> impl Iterator<Item = u8> {
        self.0.into_iter().enumerate().flat_map(|(i, mut bits)| {
            std::iter::from_fn(move || {
                if bits == 0 {
                    return None;
                }
                let n = bits.trailing_zeros() as u8;
                bits &= bits - 1;
                Some((i as u8) * 64 + n)
            })
        })
    }
    fn bounds(self) -> (i32, i32) {
        let lo = self
            .0
            .iter()
            .enumerate()
            .find(|(_, w)| **w != 0)
            .map_or(0, |(i, w)| i as i32 * 64 + w.trailing_zeros() as i32);
        let hi = self
            .0
            .iter()
            .enumerate()
            .rfind(|(_, w)| **w != 0)
            .map_or(255, |(i, w)| i as i32 * 64 + 63 - w.leading_zeros() as i32);
        (lo, hi)
    }
}

type Facts = BTreeMap<String, Set>;
type Rules = BTreeMap<String, Guarantee>;

fn declared(rules: &Rules, name: &str) -> Set {
    if let Some(r) = rules.get(name) {
        Set::ALL.filter(|v| (r.min..=r.max).contains(&i32::from(v)))
    } else {
        Set::ALL
    }
}
fn possible(v: &Value, rules: &Rules, facts: &Facts, fuel: &mut usize) -> Set {
    if v.ty != Ty::U8 || *fuel == 0 {
        return Set::ALL;
    }
    *fuel -= 1;
    match &v.node {
        Node::Imm(k) => Set::number(*k as u8),
        Node::Read(name, None) => facts
            .get(name)
            .copied()
            .unwrap_or_else(|| declared(rules, name)),
        Node::Convert(op, x) if op == "~" => {
            let mut result = Set::default();
            for value in possible(x, rules, facts, fuel).values() {
                result.insert(!value)
            }
            result
        }
        Node::Binary(op, l, r) if l.ty == Ty::U8 && r.ty == Ty::U8 => {
            let a = possible(l, rules, facts, fuel);
            let b = possible(r, rules, facts, fuel);
            let work = a.count() * b.count();
            if work > 4096 || work > *fuel {
                return Set::ALL;
            }
            *fuel -= work;
            let mut result = Set::default();
            for x in a.values() {
                for y in b.values() {
                    if (matches!(op.as_str(), "/" | "%") && y == 0)
                        || (matches!(op.as_str(), "<<" | ">>") && y >= 8)
                    {
                        return Set::ALL;
                    }
                    let Ok(n) =
                        lower::fold(Ty::U8, op, i32::from(x), i32::from(y), Span::default())
                    else {
                        return Set::ALL;
                    };
                    result.insert(n as u8);
                }
            }
            result
        }
        _ => Set::ALL,
    }
}
fn bounds(v: &Value, rules: &Rules, facts: &Facts, fuel: &mut usize) -> (i32, i32) {
    let old = interval(v);
    if v.ty != Ty::U8 {
        return old;
    }
    let (lo, hi) = possible(v, rules, facts, fuel).bounds();
    (lo.max(old.0), hi.min(old.1))
}
pub(crate) fn fits(v: &Value, flow: &Flow, maximum: u16) -> bool {
    // This fact never depends on a transient branch or register value.
    let (lo, hi) = bounds(v, &flow.ranges, &Facts::new(), &mut 4096);
    lo >= 0 && lo <= hi && hi <= i32::from(maximum)
}
fn calls(v: &Value) -> bool {
    match &v.node {
        Node::Call(..) => true,
        Node::Read(_, Some(index)) | Node::Convert(_, index) | Node::Window(_, index) => {
            calls(index)
        }
        Node::Pair(a, b) | Node::Binary(_, a, b) => calls(a) || calls(b),
        _ => false,
    }
}
fn join(a: &mut Facts, b: &Facts) {
    a.retain(|key, prior| {
        if let Some(next) = b.get(key) {
            *prior = prior.union(*next);
            true
        } else {
            false
        }
    });
}

struct Check<'a> {
    symbols: &'a BTreeMap<String, Symbol>,
    rules: Rules,
    access: &'a access::Access,
    fuel: usize,
}
impl Check<'_> {
    fn refine(&mut self, env: &mut Facts, v: &Value, yes: bool) {
        if self.fuel < 256 {
            return;
        }
        match &v.node {
            Node::Convert(op, test) if op == "!" => self.refine(env, test, !yes),
            Node::Binary(op, a, b) if op == "&&" && yes || op == "||" && !yes => {
                self.refine(env, a, yes);
                self.refine(env, b, yes);
            }
            Node::Binary(op, a, b)
                if matches!(op.as_str(), "==" | "!=" | "<" | "<=" | ">" | ">=") =>
            {
                let (x, k, inverted) = if let Some(k) = b.imm() {
                    (a, k, false)
                } else if let Some(k) = a.imm() {
                    (b, k, true)
                } else {
                    return;
                };
                let Node::Read(n, None) = &x.node else { return };
                if x.ty != Ty::U8 || !self.scalar(n) || env.len() >= 128 {
                    return;
                }
                self.fuel -= 256;
                let base = env
                    .get(n)
                    .copied()
                    .unwrap_or_else(|| declared(&self.rules, n));
                let next = base.filter(|byte| {
                    let (l, r) = if inverted {
                        (k, i32::from(byte))
                    } else {
                        (i32::from(byte), k)
                    };
                    let condition = match op.as_str() {
                        "==" => l == r,
                        "!=" => l != r,
                        "<" => l < r,
                        "<=" => l <= r,
                        ">" => l > r,
                        _ => l >= r,
                    };
                    condition == yes
                });
                env.insert(n.clone(), next);
            }
            _ => {}
        }
    }
    fn scalar(&self, n: &str) -> bool {
        self.symbols
            .get(n)
            .is_some_and(|s| s.count.is_none() && s.ordinary())
            && !self.access.changed_by_interrupt.contains(n)
    }
    fn record(&mut self, n: &str, v: &Value, env: &Facts, span: Span) -> Result<()> {
        if let Some(r) = self.rules.get(n) {
            let (lo, hi) = bounds(v, &self.rules, env, &mut self.fuel);
            if lo < r.min || hi > r.max || hi < lo {
                return err(
                    span,
                    "E0180",
                    format!(
                        "cannot prove {n} stays in {}..{}, possible {lo}..{hi}",
                        r.min, r.max
                    ),
                );
            }
            let guarded = !env.is_empty() && {
                let wider = bounds(v, &self.rules, &Facts::new(), &mut 4096);
                wider.0 < r.min || wider.1 > r.max
            };
            let r = self.rules.get_mut(n).unwrap();
            r.writes += 1;
            r.guarded += u32::from(guarded);
        }
        Ok(())
    }
    fn block(&mut self, body: &[Action], env: &mut Facts) -> Result<bool> {
        for a in body {
            match &a.effect {
                Effect::Broadcast(v, targets) => {
                    if calls(v) {
                        env.clear()
                    }
                    // The one value precedes every write. A prior target
                    // must not change the input facts used for a later one.
                    for (name, _) in targets {
                        self.record(name, v, env, a.span)?;
                    }
                    env.clear();
                }
                Effect::Write(n, ix, v) => {
                    if ix.is_some() {
                        env.clear();
                        continue;
                    }
                    if calls(v) {
                        env.clear()
                    }
                    self.record(n, v, env, a.span)?;
                    // Evaluate before removing the old definition. Reads of
                    // volatile ports yield all values, but masking such a
                    // value can establish a fact for a private RAM byte.
                    let next = if v.ty == Ty::U8
                        && self.scalar(n)
                        && (env.contains_key(n) || env.len() < 128)
                    {
                        Some(possible(v, &self.rules, env, &mut self.fuel))
                    } else {
                        None
                    };
                    env.remove(n);
                    if let Some(set) = next.filter(|&s| s != Set::ALL) {
                        env.insert(n.clone(), set);
                    }
                }
                Effect::If(test, t, f) => {
                    let may_call = calls(test);
                    if may_call {
                        env.clear()
                    }
                    let mut other = env.clone();
                    if !may_call {
                        self.refine(env, test, true);
                        self.refine(&mut other, test, false);
                    }
                    let left = self.block(t, env)?;
                    let right = self.block(f, &mut other)?;
                    match (left, right) {
                        (true, true) => join(env, &other),
                        (false, true) => *env = other,
                        (false, false) => return Ok(false),
                        (true, false) => {}
                    }
                }
                Effect::Loop(test, body) => {
                    env.clear();
                    if let Some(test) = test
                        && !calls(test)
                    {
                        self.refine(env, test, true)
                    }
                    self.block(body, env)?;
                    env.clear();
                }
                Effect::Match(v, arms, other) => {
                    if calls(v) {
                        env.clear()
                    }
                    for &(k, ref actions) in arms {
                        let mut arm = env.clone();
                        if v.ty == Ty::U8
                            && let Node::Read(n, None) = &v.node
                            && self.scalar(n)
                        {
                            arm.insert(n.clone(), Set::number(k as u8));
                        }
                        self.block(actions, &mut arm)?;
                    }
                    self.block(other, env)?;
                    env.clear();
                }
                Effect::Break | Effect::Continue | Effect::Return(_) => return Ok(false),
                Effect::Call(callee, args) if !args.iter().any(calls) => {
                    self.access.invalidate(callee, env, self.symbols);
                }
                Effect::Call(..)
                | Effect::Pack(..)
                | Effect::Unpack(..)
                | Effect::Raw(..)
                | Effect::Check(_) => env.clear(),
                Effect::Label(_) => env.clear(),
            }
        }
        Ok(true)
    }
}
pub(super) fn prove(ir: &Ir, rules: Rules, access: &access::Access) -> Result<Rules> {
    if rules.is_empty() {
        return Ok(rules);
    }
    let mut c = Check {
        symbols: &ir.symbols,
        rules,
        access,
        fuel: 4_194_304,
    };
    for r in &ir.routines {
        c.block(&r.body, &mut Facts::new())?;
    }
    Ok(c.rules)
}
