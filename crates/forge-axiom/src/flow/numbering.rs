//! Local value numbering over uninterrupted scalar stores. All holders are
//! real, disjoint global storage. Unknown effects and interrupt-observable
//! locations separate the runs. No extra spills or hardware reads.
use super::*;
type Id = u32;
type Symbols = BTreeMap<String, Symbol>;
const MAX_IDS: Id = 4096;

#[derive(PartialOrd, Ord, PartialEq, Eq)]
enum Key {
    Constant(Ty, i32),
    Operation(Ty, String, Id, Id),
}
#[derive(Default)]
struct Numbers {
    next: Id,
    terms: BTreeMap<Key, Id>,
    variables: BTreeMap<String, Id>,
    holders: BTreeMap<Id, BTreeSet<String>>,
}

fn scalar(n: &str, syms: &Symbols, access: &access::Access) -> bool {
    let s = &syms[n];
    matches!(s.kind.as_str(), "zp" | "ram") && s.count.is_none() && !access.interrupt.contains(n)
}

fn eligible(v: &Value, syms: &Symbols, access: &access::Access) -> bool {
    match &v.node {
        Node::Imm(_) => true,
        Node::Read(n, None) => scalar(n, syms, access),
        Node::Convert(_, x) => eligible(x, syms, access),
        Node::Binary(op, x, y) => {
            matches!(
                op.as_str(),
                "&" | "|"
                    | "^"
                    | "+%"
                    | "-%"
                    | "+|"
                    | "-|"
                    | "*%"
                    | "*|"
                    | "<<"
                    | ">>"
                    | "=="
                    | "!="
                    | "<"
                    | "<="
                    | ">"
                    | ">="
            ) && eligible(x, syms, access)
                && eligible(y, syms, access)
        }
        _ => false,
    }
}
impl Numbers {
    fn assign(&mut self, n: &str, id: Id) {
        if let Some(old) = self.variables.insert(n.into(), id) {
            let set = self.holders.get_mut(&old).unwrap();
            set.remove(n);
            if set.is_empty() {
                self.holders.remove(&old);
            }
        }
        self.holders.entry(id).or_default().insert(n.into());
    }
    fn input(&mut self, n: &str) -> Id {
        if let Some(&id) = self.variables.get(n) {
            return id;
        }
        self.next += 1;
        self.assign(n, self.next);
        self.next
    }
    fn intern(&mut self, term: Key) -> Id {
        *self.terms.entry(term).or_insert_with(|| {
            self.next += 1;
            self.next
        })
    }
    fn expression(&mut self, v: &mut Value, flow: &mut Flow, syms: &Symbols) -> Id {
        let ty = v.ty;
        let term = match &mut v.node {
            Node::Imm(x) => return self.intern(Key::Constant(ty, *x)),
            Node::Read(n, None) => {
                let id = self.input(n);
                // A cheap, still-live copy can replace an absolute operand.
                // Limit the lookup independently of the number of copies.
                if syms[n.as_str()].kind == "ram"
                    && let Some(zp) = self.holders[&id]
                        .iter()
                        .take(16)
                        .find(|s| syms[*s].kind == "zp")
                {
                    n.clone_from(zp);
                    flow.zero_page_copies += 1;
                }
                return id;
            }
            Node::Convert(op, x) => {
                Key::Operation(ty, op.clone(), self.expression(x, flow, syms), 0)
            }
            Node::Binary(op, x, y) => {
                let a = self.expression(x, flow, syms);
                let b = self.expression(y, flow, syms);
                // Canonicalize the key only. Preserve source evaluation order.
                let (a, b) = if a > b
                    && matches!(
                        op.as_str(),
                        "&" | "|" | "^" | "+%" | "+|" | "*%" | "*|" | "==" | "!="
                    ) {
                    (b, a)
                } else {
                    (a, b)
                };
                Key::Operation(ty, op.clone(), a, b)
            }
            _ => unreachable!("scalar expression eligibility"),
        };
        let id = self.intern(term);
        if let Some(names) = self.holders.get(&id)
            && let Some(n) = names
                .iter()
                .take(16)
                .min_by_key(|name| syms[*name].kind != "zp")
        {
            v.node = Node::Read(n.clone(), None);
            flow.common_values += 1;
        }
        id
    }
}

pub(super) fn rewrite(
    body: &mut [Action],
    syms: &Symbols,
    access: &access::Access,
    flow: &mut Flow,
    write_only: &BTreeSet<String>,
) {
    let mut state = Numbers::default();
    for action in body {
        if state.next >= MAX_IDS {
            state = Numbers::default();
        }
        if let Effect::Write(dst, None, rhs) = &mut action.effect
            && scalar(dst, syms, access)
            && eligible(rhs, syms, access)
        {
            let id = state.expression(rhs, flow, syms);
            // A caller's @reads list can forbid even a regular RAM
            // operand. Do not make that location available as a copy.
            if !write_only.contains(dst) {
                state.assign(dst, id);
            }
        } else if state.next != 0 {
            state = Numbers::default();
        }
    }
}
