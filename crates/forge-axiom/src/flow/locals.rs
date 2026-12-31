//! Non-escaping lexical storage. A local store disappears only when a
//! later read is impossible AND evaluating the RHS cannot have effects.
//! Caches and liveness are independent of physical overlay placement.
use super::*;

type Live<'a> = BTreeSet<&'a str>;
type Symbols = BTreeMap<String, Symbol>;
fn reads<'a>(v: &Value, syms: &'a Symbols, live: &mut Live<'a>) {
    match &v.node {
        Node::Read(name, index) => {
            if let Some((key, s)) = syms.get_key_value(name)
                && s.kind == "local"
            {
                live.insert(key);
            }
            if let Some(i) = index {
                reads(i, syms, live)
            }
        }
        Node::Convert(_, x) | Node::Window(_, x) => reads(x, syms, live),
        Node::Call(_, args) => {
            for arg in args {
                reads(arg, syms, live)
            }
        }
        Node::Pair(l, r) | Node::Binary(_, l, r) => {
            reads(l, syms, live);
            reads(r, syms, live);
        }
        Node::Imm(_) | Node::Address(_) => {}
    }
}
fn removable(v: &Value, syms: &Symbols) -> bool {
    match &v.node {
        Node::Imm(_) | Node::Address(_) => true,
        Node::Read(name, None) => syms[name].ordinary(),
        Node::Convert(_, x) => removable(x, syms),
        Node::Binary(op, l, r) => {
            !matches!(op.as_str(), "+?" | "-?" | "*?" | "/" | "%")
                && removable(l, syms)
                && removable(r, syms)
        }
        // Indexed reads can take a trap with --checks. Call and pointer
        // effects are also outside this analysis.
        _ => false,
    }
}

fn collect_reads<'a>(body: &[Action], syms: &'a Symbols, live: &mut Live<'a>) {
    for a in body {
        match &a.effect {
            Effect::Write(_, i, v) => {
                reads(v, syms, live);
                if let Some(i) = i {
                    reads(i, syms, live);
                }
            }
            Effect::Pack(_, i, values, _) => {
                reads(i, syms, live);
                for v in values {
                    reads(v, syms, live)
                }
            }
            Effect::Call(_, args) => {
                for arg in args {
                    reads(arg, syms, live);
                }
            }
            Effect::Return(Some(v)) | Effect::Check(v) | Effect::Broadcast(v, _) => {
                reads(v, syms, live)
            }
            Effect::If(c, l, r) => {
                reads(c, syms, live);
                collect_reads(l, syms, live);
                collect_reads(r, syms, live);
            }
            Effect::Match(v, arms, other) => {
                reads(v, syms, live);
                for (_, arm) in arms {
                    collect_reads(arm, syms, live)
                }
                collect_reads(other, syms, live);
            }
            Effect::Loop(c, inner) => {
                if let Some(c) = c {
                    reads(c, syms, live)
                }
                collect_reads(inner, syms, live);
            }
            _ => {}
        }
    }
}

fn prune<'a>(
    body: &mut Vec<Action>,
    syms: &'a Symbols,
    live: &mut Live<'a>,
    enclosing: Option<&Live<'a>>,
    removed: &mut Vec<Span>,
) {
    let mut retained = Vec::with_capacity(body.len());
    for mut a in std::mem::take(body).into_iter().rev() {
        match &mut a.effect {
            Effect::Write(name, i, v) => {
                if i.is_none()
                    && syms[name.as_str()].kind == "local"
                    && !live.remove(name.as_str())
                    && removable(v, syms)
                {
                    removed.push(a.span);
                    continue;
                }
                reads(v, syms, live);
                if let Some(i) = i {
                    reads(i, syms, live)
                }
            }
            Effect::Pack(_, i, values, _) => {
                reads(i, syms, live);
                for v in values {
                    reads(v, syms, live)
                }
            }
            Effect::Call(_, args) => {
                for arg in args {
                    reads(arg, syms, live)
                }
            }
            Effect::Broadcast(v, _) => reads(v, syms, live),
            Effect::Return(v) => {
                live.clear();
                if let Some(v) = v {
                    reads(v, syms, live)
                }
            }
            Effect::If(c, l, r) => {
                let mut other = live.clone();
                prune(l, syms, live, enclosing, removed);
                prune(r, syms, &mut other, enclosing, removed);
                live.extend(other);
                reads(c, syms, live);
            }
            Effect::Match(v, arms, other) => {
                let after = live.clone();
                prune(other, syms, live, enclosing, removed);
                for (_, b) in arms {
                    let mut branch = after.clone();
                    prune(b, syms, &mut branch, enclosing, removed);
                    live.extend(branch);
                }
                reads(v, syms, live);
            }
            Effect::Loop(c, b) => {
                // A backedge can reach any read in the condition or body
                // as well as a zero-trip exit. Include break targets too.
                let mut head = live.clone();
                if let Some(c) = c {
                    reads(c, syms, &mut head)
                }
                collect_reads(b, syms, &mut head);
                let mut before = head.clone();
                prune(b, syms, &mut before, Some(&head), removed);
                live.extend(before);
                if let Some(c) = c {
                    reads(c, syms, live)
                }
            }
            Effect::Break | Effect::Continue => {
                live.clone_from(enclosing.expect("loop control is lexically checked"));
            }
            Effect::Check(v) => reads(v, syms, live),
            Effect::Label(_) => {}
            Effect::Unpack(..) | Effect::Raw(_) => unreachable!("opaque unit"),
        }
        retained.push(a);
    }
    retained.reverse();
    *body = retained;
}

// Only count calls in statement position. A void function can never be
// used as a value. The language disallows recursive call graphs.
fn count_calls<'a>(
    r: &'a Routine,
    body: &'a [Action],
    calls: &mut BTreeMap<&'a str, Option<&'a Routine>>,
) {
    for a in body {
        match &a.effect {
            Effect::Call(n, _) => {
                calls
                    .entry(n.as_str())
                    .and_modify(|e| *e = None)
                    .or_insert(Some(r));
            }
            Effect::If(_, x, y) => {
                count_calls(r, x, calls);
                count_calls(r, y, calls);
            }
            Effect::Loop(_, x) => count_calls(r, x, calls),
            Effect::Match(_, arms, x) => {
                for (_, arm) in arms {
                    count_calls(r, arm, calls)
                }
                count_calls(r, x, calls);
            }
            _ => {}
        }
    }
}
fn linear_leaf(body: &[Action]) -> bool {
    body.iter().all(|a| match &a.effect {
        Effect::If(_, a, b) => linear_leaf(a) && linear_leaf(b),
        Effect::Write(..) | Effect::Check(_) => true,
        _ => false,
    })
}
fn speed(r: &Routine) -> bool {
    matches!(r.opt, Opt::O3 | Opt::Omax | Opt::Os | Opt::Oz)
}

pub(super) fn optimize(ir: &mut Ir) {
    // Page DMA can copy even a location without a lexical read to OAM.
    // Until the page is proven disjoint, preserve those stores.
    let dma = ir
        .symbols
        .values()
        .any(|s| s.kind == "local" && s.addr.is_some() && s.on_page(&ir.flow.dma_ram_pages));
    if !ir.locals.is_empty() && !dma {
        for r in &mut ir.routines {
            if speed(r) && !ir.register_locals.contains_key(&r.name) {
                let mut dropped = Vec::new();
                prune(
                    &mut r.body,
                    &ir.symbols,
                    &mut Live::new(),
                    None,
                    &mut dropped,
                );
                ir.flow.dead_stores += dropped.len();
                ir.flow.elided_local_stores.extend(dropped);
            }
        }
    }
    // Retain all entry points in library units. Only fold single-use
    // foreground leaves into a caller under an identical code policy.
    if !ir.routines.iter().any(|r| r.attrs.contains_key("reset")) {
        return;
    }
    let mut calls = BTreeMap::new();
    for r in &ir.routines {
        count_calls(r, &r.body, &mut calls)
    }
    for r in &ir.routines {
        if ir.register_locals.contains_key(&r.name)
            || !speed(r)
            || r.context != 1
            || r.ret.is_some()
            || !r.args.is_empty()
            || !ir.call_graph[&r.name].is_empty()
            || !linear_leaf(&r.body)
            || r.attrs
                .keys()
                .any(|k| !matches!(k.as_str(), "only" | "opt"))
        {
            continue;
        }
        let Some(Some(parent)) = calls.get(r.name.as_str()) else {
            continue;
        };
        if parent.opt == r.opt
            && parent.context == 1
            && !["bank", "opcodes", "switch", "at", "noinline", "assume"]
                .iter()
                .any(|k| parent.attrs.contains_key(*k))
        {
            ir.flow
                .inlined_into
                .insert(r.name.clone(), parent.name.clone());
        }
    }
}
