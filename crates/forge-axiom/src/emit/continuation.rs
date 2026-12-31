//! A single direct caller permits a fixed continuation in place of a
//! return address. Keep routine boundaries and separately verified bodies.
//! Specialize after register saves, so a return can never bypass a restore.
use super::*;

fn bank(ir: &Ir, r: &Routine) -> Result<usize> {
    Ok(attr_num(&r.attrs, "bank", r.span)?.map_or_else(|| default_bank(&ir.config), usize::from))
}
pub(super) fn targets(ir: &Ir) -> Result<BTreeMap<String, bool>> {
    let mut result = BTreeMap::new();
    for target in &ir.routines {
        if !target.attrs.contains_key("static_return") {
            continue;
        }
        let mut users = ir
            .routines
            .iter()
            .filter(|r| ir.call_graph[&r.name].contains(&target.name));
        let invalid = || {
            diag(
                target.span,
                "E0237",
                format!(
                    "@static_return {} requires a leaf with no arguments or result and one direct caller in its PRG bank. Both routines must use typed code",
                    target.name
                ),
            )
        };
        let caller = users.next().ok_or_else(invalid)?;
        if users.next().is_some()
            || !target.args.is_empty()
            || target.ret.is_some()
            || !ir.call_graph[&target.name].is_empty()
            || bank(ir, target)? != bank(ir, caller)?
            || ["switch", "reset", "irq", "nmi", "registers"]
                .iter()
                .any(|s| target.attrs.contains_key(*s))
            || flow::raw(&target.body)
            || flow::raw(&caller.body)
            || ir.imports.values().any(|x| x.symbol == target.name)
        {
            return Err(invalid());
        }
        result.insert(target.name.clone(), false);
    }
    Ok(result)
}

impl Gen<'_> {
    pub(super) fn connect_returns(&mut self, caller: &Routine, start: usize) -> Result<bool> {
        let callees = &self.ir.call_graph[&caller.name];
        if !callees
            .iter()
            .any(|name| self.static_returns.contains_key(name))
        {
            return Ok(false);
        }
        let mut labels = BTreeMap::<usize, Vec<String>>::new();
        let known: BTreeMap<_, _> = self.out[start..]
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.strip_suffix(':').map(|name| (name, i + start)))
            .collect();
        let mut calls = Vec::new();
        for pc in start..self.out.len() {
            let Some(name) = self.out[pc].strip_prefix("    jsr ") else {
                continue;
            };
            let Some(seen) = self.static_returns.get_mut(name) else {
                continue;
            };
            if *seen || !callees.contains(name) {
                return err(
                    self.lines[pc],
                    "E0237",
                    format!("@static_return {name} has multiple calls"),
                );
            }
            *seen = true;
            // Follow a bounded chain of jumps at the continuation. An
            // interrupt save may require a PLA first, in which case the
            // return goes straight to it and earns only the call saving.
            let after = pc + 1;
            let mut resume = after;
            let mut followed = BTreeSet::new();
            for _ in 0..8 {
                let Some(pc) = (resume..self.out.len()).find(|&i| !self.out[i].ends_with(':'))
                else {
                    break;
                };
                let Some(&join) = self.out[pc]
                    .strip_prefix("    jmp ")
                    .and_then(|label| known.get(label))
                else {
                    break;
                };
                if !followed.insert(pc) {
                    break;
                }
                resume = join;
            }
            if resume >= self.out.len() {
                return err(self.lines[pc], "E0237", "missing static continuation");
            }
            labels
                .entry(pc)
                .or_default()
                .push(format!("__call_{name}:"));
            labels
                .entry(resume)
                .or_default()
                .push(format!("__resume_{name}:"));
            calls.push((pc, name.to_owned(), followed.len() as i32));
        }
        if calls.is_empty() {
            return Ok(false);
        }
        for (pc, name, threaded) in calls {
            self.out[pc] = format!("    jmp {name}");
            self.changes.push(Change {
                line: self.lines[pc].line,
                rule: format!("static return from {name} without a stack address"),
                cycles_saved: 6 + 3 * threaded,
                bytes_saved: -2,
                proof: None,
                pair_proof: None,
                store_proof: None,
            });
        }
        let code = self.out.split_off(start);
        let lines = self.lines.split_off(start);
        for (i, (line, at)) in code.into_iter().zip(lines).enumerate() {
            if let Some(markers) = labels.remove(&(i + start)) {
                for marker in markers {
                    self.out.push(marker);
                    self.lines.push(at);
                }
            }
            self.out.push(line);
            self.lines.push(at);
        }
        Ok(true)
    }
}
