//! Partial redundancy elimination for an otherwise unused, saved Y.
//! Only closed, forward-only regions of the typed instruction stream can
//! participate. A call on a rare edge may need a fresh LDY on return.
use super::*;

#[derive(Default)]
pub(super) struct Plan {
    pub before: BTreeMap<usize, String>,
    pub after: BTreeMap<usize, String>,
}
fn data(operand: &str) -> bool {
    direct(operand) || operand.strip_prefix('#').is_some_and(direct)
}
fn transfer(line: &str) -> Option<&str> {
    let (op, dest) = line.strip_prefix("    ")?.split_once(' ')?;
    matches!(
        op,
        "jmp" | "bne" | "beq" | "bcc" | "bcs" | "bvs" | "bvc" | "bpl" | "bmi"
    )
    .then_some(dest)
}
fn plain(line: &str) -> bool {
    if line.ends_with(':') {
        return line.starts_with("__ax");
    }
    if let Some((op, operand)) = line.trim().split_once(' ') {
        return transfer(line).is_some()
            || matches!(
                op,
                "lda" | "sta" | "cmp" | "ldx" | "stx" | "and" | "ora" | "eor" | "inc" | "dec"
            ) && data(operand);
    }
    matches!(line.trim(), "tax" | "txa" | "pha" | "pla" | "sec" | "clc")
}
// A and N/Z must be dead after these stores. No indexing or alternate
// entries are permitted within the run.
fn stores(code: &[String], load: usize, store: &str) -> Option<usize> {
    let mut end = load + 1;
    while code.get(end)?.strip_prefix(store).is_some_and(direct) {
        end += 1;
    }
    if end == load + 1 {
        return None;
    }
    // The earlier straight-line pass keeps an empty slot for a deleted
    // LDY. Its indexed LDA is still the next executed instruction.
    let kill = (end..code.len()).find(|&i| !code[i].is_empty())?;
    code[kill].starts_with("    lda ").then_some(end)
}
fn private_labels(code: &[String]) -> BTreeMap<String, usize> {
    code.iter()
        .enumerate()
        .filter_map(|(i, s)| s.strip_suffix(':').map(|k| (k.to_owned(), i)))
        .collect()
}
fn overwrite_nz(
    code: &[String],
    labels: &BTreeMap<String, usize>,
    mut at: usize,
    end: usize,
) -> bool {
    while at < end {
        let line = &code[at];
        if line.ends_with(':') {
            at += 1;
        } else if let Some(target) = line.strip_prefix("    jmp ") {
            let Some(&to) = labels.get(target) else {
                return false;
            };
            if to <= at || to > end {
                return false;
            }
            at = to;
        } else {
            return ["    cmp ", "    lda ", "    ldx ", "    pla"]
                .iter()
                .any(|p| line.starts_with(p));
        }
    }
    at == end
}
fn returns_y(ir: &Ir, name: &str, constant: u8) -> bool {
    let Some(bindings) = ir.register_locals.get(name) else {
        return false;
    };
    let Some(r) = ir.routines.iter().find(|r| r.name == name) else {
        return false;
    };
    // Y can change only through an explicit binding. With a guard or
    // early return there need not be one last assignment on every path.
    if !bindings.values().any(|&reg| reg == 'y') {
        return true;
    }
    if r.body
        .iter()
        .any(|a| matches!(a.effect, Effect::If(..) | Effect::Return(_)))
    {
        return false;
    }
    for a in r.body.iter().rev() {
        if let Effect::Write(dst, None, v) = &a.effect
            && bindings.get(dst) == Some(&'y')
        {
            return v.imm() == Some(i32::from(constant));
        }
    }
    true
}

impl Gen<'_> {
    pub(super) fn retain_across_branches(
        &mut self,
        code: &mut [String],
        spans: &[Span],
        base: usize,
    ) -> Plan {
        let mut plan = Plan::default();
        if code.len() > 2048 {
            return plan;
        }
        let labels = private_labels(code);
        let mut edges = Vec::new();
        for (i, line) in code.iter().enumerate() {
            if let Some(key) = transfer(line) {
                let Some(&to) = labels.get(key) else {
                    return plan;
                };
                if to <= i {
                    return plan;
                }
                edges.push((i, to));
            }
        }
        let cold = self
            .cold
            .iter()
            .filter_map(|h| Some((*labels.get(&h.entry)?, *labels.get(&h.hot)?)))
            .collect::<Vec<_>>();
        let mut covered = 0;
        for first in 0..code.len() {
            if first < covered {
                continue;
            }
            let Some(k) = code[first]
                .strip_prefix("    lda #$")
                .and_then(|v| u8::from_str_radix(v, 16).ok())
            else {
                continue;
            };
            let Some(stop) = stores(code, first, "    sta ") else {
                continue;
            };
            // If a simple guard skips this assignment, materialize Y
            // before the guard's load overwrites its N and Z flags.
            let start = if first >= covered + 2
                && transfer(&code[first - 1]).is_some()
                && code[first - 2].strip_prefix("    lda ").is_some_and(data)
            {
                first - 2
            } else {
                first
            };
            let load = format!("    ldy #${k:02X}");
            let mut restore = Vec::new();
            for end in stop..code.len().min(first + 129) {
                let line = &code[end];
                let held = line == &load;
                if held || line == &code[first] {
                    let Some(last) = stores(code, end, if held { "    sty " } else { "    sta " })
                    else {
                        break;
                    };
                    // An original LDY kills prior Y. When changing a
                    // second LDA instead, Y must stay dead through RTI.
                    if !held && !code[last..].iter().all(|line| plain(line)) {
                        break;
                    }
                    let within = start..end;
                    if edges
                        .iter()
                        .any(|(a, b)| within.contains(a) != within.contains(b))
                        || restore
                            .iter()
                            .any(|&i| !overwrite_nz(code, &labels, i + 1, end))
                    {
                        break;
                    }
                    plan.before.insert(start, load.clone());
                    for &call in &restore {
                        plan.after.insert(call, load.clone());
                    }
                    code[first].clear();
                    for op in &mut code[first + 1..stop] {
                        op.replace_range(6..7, "y");
                    }
                    code[end].clear();
                    if !held {
                        for op in &mut code[end + 1..last] {
                            op.replace_range(6..7, "y");
                        }
                    }
                    self.changes.push(Change {
                        line: spans[first].line,
                        rule: format!(
                            "keep ${k:02X} in Y across guards, {} rare reloads",
                            restore.len()
                        ),
                        cycles_saved: if restore.is_empty() { 2 } else { 0 },
                        bytes_saved: 2 - 2 * restore.len() as i32,
                        proof: None,
                        pair_proof: None,
                        store_proof: None,
                    });
                    covered = last + 1;
                    break;
                }
                if let Some(name) = line.strip_prefix("    jsr ") {
                    if !self.interrupt_calls.contains_key(&(base + end))
                        || !cold.iter().any(|&(a, b)| a < end && end < b)
                    {
                        break;
                    }
                    if !returns_y(self.ir, name, k) {
                        restore.push(end);
                    }
                } else if !plain(line) {
                    break;
                }
            }
        }
        plan
    }
}
