//! Explicitly rare conditional arms can live behind an unconditional
//! jump or return. Move whole blocks with all their source spans after
//! selection and interrupt-save insertion. Operands are symbolic until
//! linking, so branch relaxation and cycle analysis see the final CFG.
use super::*;

pub(super) struct Hint {
    pub entry: String,
    pub hot: String,
    pub needs_jump: bool,
}

pub(super) fn branch<'a>(line: &'a str, target: &str) -> Option<&'a str> {
    let (op, dest) = line.strip_prefix("    ")?.split_once(' ')?;
    (dest == target
        && matches!(
            op,
            "bcc" | "bcs" | "bne" | "beq" | "bpl" | "bmi" | "bvs" | "bvc"
        ))
    .then_some(op)
}

type Part = Vec<(String, Span)>;

// Only for choosing a nearby gap. The assembler owns actual byte widths.
fn width(line: &str) -> usize {
    let Some((op, operand)) = line.trim().split_once(' ') else {
        return usize::from(!line.ends_with(':'));
    };
    if op.starts_with('b')
        || operand.starts_with('#')
        || operand.ends_with(",y") && operand.starts_with('(')
        || operand.strip_prefix('$').is_some_and(|x| x.len() <= 2)
    {
        2
    } else {
        3
    }
}

fn gap(line: &str) -> bool {
    line.starts_with("    jmp ") || matches!(line, "    rts" | "    rti")
}

// One JMP over a run of rare arms costs three hot cycles. A branch
// relaxed into the inverse over JMP costs at least one extra cycle on
// *every* fallthrough, plus three bytes. Only model the narrow transfer
// selector, whose operands are fixed. The linker still checks all spans.
struct Layout {
    // (branch after which to insert, exclusive end of the group)
    jumps: Vec<(usize, usize)>,
    long: usize,
}

fn transfer_layout(blocks: &[(usize, Part)], end: usize) -> Option<Layout> {
    // The selector limits hints to 128. Plan disjoint consecutive groups
    // from right to left. No branch crosses another group's inserted code.
    let n = blocks.len();
    if !(4..=128).contains(&n) {
        return None;
    }
    let mut prefix = vec![0];
    let mut long = 0;
    for (from, block) in blocks {
        if !block.last().is_some_and(|(s, _)| gap(s))
            || block.iter().any(|(s, _)| s.starts_with("    b"))
        {
            return None;
        }
        let before = *prefix.last()?;
        long += usize::from(end + before > from + 127);
        prefix.push(before + block.iter().map(|(s, _)| width(s)).sum::<usize>());
    }
    if long <= 3 {
        return None;
    }
    // Source positions are relative to the PC *after* each branch. For
    // group [a,b) around anchor k, forward targets precede the resume
    // label, starting at PC[k]+3. All later sources move by 3+group size.
    // The greatest displacement on each side is monotone as that side
    // grows. Reject a group as soon as a signed byte can no longer span it.
    let mut cost = vec![n + 1; n + 1];
    let mut step = vec![None; n];
    cost[n] = 0;
    for a in (0..n).rev() {
        if (a..n).all(|i| end + (prefix[i] - prefix[a]) <= blocks[i].0 + 127) {
            cost[a] = 0;
            continue;
        }
        for k in a..n {
            let pos = blocks[k].0;
            if (a..=k).any(|i| pos + 3 + (prefix[i] - prefix[a]) > blocks[i].0 + 127) {
                break;
            }
            let mut backward = 0;
            for b in k + 1..=n {
                if b > k + 1 {
                    backward = backward.max(blocks[b - 1].0 - pos) + (prefix[b] - prefix[b - 1]);
                    if backward > 128 {
                        break;
                    }
                }
                // On ties prefer a later skip and a longer group, keeping
                // the short prefixes free of extra jumps.
                if cost[b] < cost[a] {
                    cost[a] = 1 + cost[b];
                    step[a] = Some((k, b));
                }
            }
        }
    }
    if 3 * cost[0] >= long {
        return None;
    }
    let mut jumps = Vec::with_capacity(cost[0]);
    let mut a = 0;
    while let Some((anchor, next)) = step.get(a).copied().flatten() {
        jumps.push((anchor, next));
        a = next;
    }
    Some(Layout { jumps, long })
}

impl Gen<'_> {
    pub(super) fn schedule_cold(&mut self, start: usize, transfers: bool) -> bool {
        let labels = self.out[start..]
            .iter()
            .enumerate()
            .filter_map(|(i, l)| l.strip_suffix(':').map(|label| (label, i)))
            .collect::<BTreeMap<_, _>>();
        let mut ranges = BTreeMap::new();
        for hint in &self.cold {
            let (Some(&begin), Some(&after)) = (
                labels.get(hint.entry.as_str()),
                labels.get(hint.hot.as_str()),
            ) else {
                continue;
            };
            if begin == 0 || after <= begin + 1 {
                continue;
            }
            let Some(op) = branch(&self.out[start + begin - 1], &hint.hot) else {
                continue;
            };
            ranges.insert(begin - 1, (after, inverse(op), hint));
        }
        if ranges.is_empty() {
            return false;
        }
        // Keep markers disjoint. Hints in an already cold block were
        // intentionally ignored at selection.
        let original = self
            .out
            .split_off(start)
            .into_iter()
            .zip(self.lines.split_off(start));
        let mut stream = original.enumerate().peekable();
        let mut hot = Part::new();
        let mut blocks = Vec::new();
        let mut anchors = Vec::new();
        let mut gaps = Vec::new();
        let mut offset = 0;
        while let Some((i, (line, span))) = stream.next() {
            if let Some(&(after, op, hint)) = ranges.get(&i) {
                hot.push((format!("    {op} {}", hint.entry), span));
                offset += 2;
                let mut block = Part::new();
                while let Some((_, value)) = stream.next_if(|(j, _)| *j < after) {
                    block.push(value);
                }
                let append = hint.needs_jump && !block.last().is_some_and(|(s, _)| gap(s));
                if append {
                    block.push((format!("    jmp {}", hint.hot), span));
                }
                self.changes.push(Change {
                    line: span.line,
                    rule: "move rare arm behind a jump or return".into(),
                    bytes_saved: if append { -3 } else { 0 },
                    cycles_saved: 0,
                    proof: None,
                    pair_proof: None,
                    store_proof: None,
                });
                anchors.push(hot.len() - 1);
                blocks.push((offset, block));
            } else {
                offset += width(&line);
                if gap(&line) {
                    gaps.push((offset, hot.len()));
                }
                hot.push((line, span));
            }
        }
        // End-of-routine is always a return or reset park jump.
        let mut insert = BTreeMap::<usize, Part>::new();
        if transfers
            && gaps.len() == 1
            && hot.iter().filter(|(s, _)| s.starts_with("    b")).count() == blocks.len()
            && let Some(layout) = transfer_layout(&blocks, gaps[0].0)
        {
            let mut first = 0;
            let skips = layout.jumps.len();
            for (anchor, next) in layout.jumps {
                let index = anchors[anchor];
                let span = hot[index].1;
                let resume = self.lab();
                let extra = insert.entry(index).or_default();
                extra.push((format!("    jmp {resume}"), span));
                for (_, block) in &mut blocks[first..next] {
                    extra.append(block);
                }
                extra.push((format!("{resume}:"), span));
                first = next;
            }
            blocks.drain(..first);
            self.change(
                "group rare transfer exits to shorten fallthrough branches",
                (layout.long - 3 * skips) as u32,
                (3 * (layout.long - skips)) as u32,
            );
        }
        for (from, block) in blocks {
            let (_, at) = gaps
                .iter()
                .copied()
                .min_by_key(|(to, _)| from.abs_diff(*to))
                .expect("routine terminator");
            insert.entry(at).or_default().extend(block);
        }
        for (index, (line, span)) in hot.into_iter().enumerate() {
            self.out.push(line);
            self.lines.push(span);
            if let Some(extra) = insert.remove(&index) {
                for (line, span) in extra {
                    self.out.push(line);
                    self.lines.push(span);
                }
            }
        }
        true
    }
}
