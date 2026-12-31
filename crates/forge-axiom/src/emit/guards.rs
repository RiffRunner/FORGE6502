//! Several reads from independent ROM tables often share a checked index.
//! Preserve the outer guard. A later bounds trap is unreachable only when
//! the original by-value argument is unchanged on all continuing paths.
use super::*;

#[derive(Default)]
pub(super) struct Guards {
    stable: BTreeSet<String>,
    active: Vec<String>,
    path: Vec<(String, u16)>,
}

// Parameter slots are allocated independently of lexical locals. Exclude
// assignments anywhere, even under a different label or conditional.
fn mutations(body: &[Action], candidates: &mut BTreeSet<String>) {
    if candidates.is_empty() {
        return;
    }
    for a in body {
        match &a.effect {
            Effect::Write(name, _, _) => {
                candidates.remove(name);
            }
            Effect::Broadcast(_, destinations) => {
                for (name, _) in destinations {
                    candidates.remove(name);
                }
            }
            Effect::Unpack(_, _, names) => {
                for name in names {
                    candidates.remove(name);
                }
            }
            Effect::Pack(name, ..) => {
                candidates.remove(name);
            }
            Effect::If(_, yes, no) => {
                mutations(yes, candidates);
                mutations(no, candidates);
            }
            Effect::Loop(_, inner) => mutations(inner, candidates),
            Effect::Match(_, arms, default) => {
                for (_, block) in arms {
                    mutations(block, candidates);
                }
                mutations(default, candidates);
            }
            Effect::Raw(_) => {
                candidates.clear();
                return;
            }
            Effect::Break
            | Effect::Continue
            | Effect::Check(_)
            | Effect::Label(_)
            | Effect::Return(_)
            | Effect::Call(..) => {}
        }
    }
}

impl Guards {
    pub(super) fn new(ir: &Ir, p: &Program, checked: bool) -> Self {
        // With checks enabled, array stores stay in their assigned slots.
        // Even a single pointer, external call, RAM mirror or hidden entry
        // can defeat the proof. Mapper registers outside RAM do not alias
        // a parameter's zero-page slot.
        if !checked
            || !p.assembly.is_empty()
            || p.vectors.is_some()
            || !ir.imports.is_empty()
            || ir.resources.values().any(|r| !r.unresolved.is_empty())
            || ir.symbols.values().any(|s| {
                s.ty == Ty::Ptr8
                    || s.kind == "view"
                    || s.kind == "reg"
                        && s.addr.is_none_or(|a| {
                            a < 0x2000
                                || u32::from(a)
                                    + u32::from(s.stride) * u32::from(s.count.unwrap_or(1))
                                    > 0x10000
                        })
            })
        {
            return Self::default();
        }
        let mut stable = ir
            .routines
            .iter()
            .filter(|r| {
                r.context.count_ones() == 1
                    && r.opt != Opt::O0
                    && ir
                        .call_graph
                        .get(&r.name)
                        .is_none_or(|calls| calls.is_empty())
            })
            .flat_map(|r| &r.args)
            .filter(|name| ir.symbols[*name].ty == Ty::U8)
            .cloned()
            .collect();
        for r in &ir.routines {
            mutations(&r.body, &mut stable);
        }
        Self {
            stable,
            ..Self::default()
        }
    }

    pub(super) fn enter(&mut self, r: &Routine) {
        self.path.clear();
        self.active.clear();
        if !self.stable.is_empty() {
            self.active.extend(
                r.args
                    .iter()
                    .filter(|arg| self.stable.contains(*arg))
                    .cloned(),
            );
        }
    }

    pub(super) fn mark(&self) -> usize {
        self.path.len()
    }
    pub(super) fn restore(&mut self, n: usize) {
        self.path.truncate(n);
    }

    // Guard facts last only to the end of the current structured block.
    // A nested arm cannot leak a bound to a sibling or to the next iteration.
    pub(super) fn after_guard(&mut self, test: &Value, yes: &[Action], no: &[Action]) {
        if self.active.is_empty()
            || self.path.len() >= 64
            || !no.is_empty()
            || !matches!(
                yes,
                [Action {
                    effect: Effect::Return(_),
                    ..
                }]
            )
        {
            return;
        }
        let Node::Binary(op, v, k) = &test.node else {
            return;
        };
        let Node::Read(name, None) = &v.node else {
            return;
        };
        if v.ty != Ty::U8 || k.ty != Ty::U8 || !self.active.contains(name) {
            return;
        }
        let Some(n @ 0..=255) = k.imm() else { return };
        let exclusive = match op.as_str() {
            ">=" => n,
            ">" => n + 1,
            _ => return,
        };
        if (1..256).contains(&exclusive) {
            self.path.push((name.clone(), exclusive as u16));
        }
    }

    pub(super) fn proves(&self, sym: &Symbol, index: &Value, count: u16) -> bool {
        if !matches!(sym.kind.as_str(), "const" | "rom") || index.ty != Ty::U8 {
            return false;
        }
        let Node::Read(n, None) = &index.node else {
            return false;
        };
        self.path
            .iter()
            .any(|(name, limit)| n == name && *limit <= count)
    }
}
