//! Step through linked source using the same call and return boundaries as the GUI.
use super::*;
use crate::navigation::{Site, SourcePath, axiom_file, statement_entry};

fn location(row: &Value) -> Option<(&str, u64)> {
    let line = row.get(4)?.as_u64()?;
    (line != 0).then_some((row.get(3)?.as_str()?, line))
}
impl Probe {
    pub(super) fn mapped_row(&self, site: Site) -> Option<&Value> {
        self.listing.get(&site.offset?.checked_add(16)?)
    }
    pub(super) fn mapped_line(&self, site: Site) -> Option<(&str, u64)> {
        location(self.mapped_row(site)?)
    }
    fn axiom_only(&self, v: &Value) -> R<bool> {
        match v.get("language") {
            None => Ok(false),
            Some(x) if x == "any" => Ok(false),
            Some(x) if x == "axiom" => {
                if !self
                    .listing
                    .values()
                    .any(|l| location(l).is_some_and(|(name, _)| axiom_file(name)))
                {
                    return Err(
                        "no linked AXIOM instructions, use a mapped build or step by opcode".into(),
                    );
                }
                Ok(true)
            }
            _ => Err("language must be any or axiom".into()),
        }
    }
}

pub(super) struct SourceGoal {
    path: SourcePath,
    start: Site,
    depth: Option<usize>,
    axiom: bool,
}

impl SourceGoal {
    pub(super) fn new(p: &Probe, v: &Value) -> R<Self> {
        let mut path = SourcePath::default();
        path.align(&p.m);
        let over = v
            .get("over")
            .map(|x| x.as_bool().ok_or("over requires a boolean"))
            .transpose()?
            .unwrap_or(false);
        Ok(Self {
            path,
            start: Site::here(&p.m),
            depth: over.then(|| p.m.call_depth()),
            axiom: p.axiom_only(v)?,
        })
    }
    pub(super) fn reached(&mut self, p: &Probe, before: Site) -> bool {
        self.path.retired(&p.m, before);
        if self.depth.is_some_and(|d| p.m.call_depth() > d) {
            return false;
        }
        let origin = p.mapped_line(self.start);
        if origin.is_none() && !self.axiom {
            // Unmapped code steps one instruction in the default mode.
            return true;
        }
        let dest = Site::here(&p.m);
        p.mapped_line(dest).is_some_and(|pos| {
            (!self.axiom || axiom_file(pos.0))
                && (Some(pos) != origin
                    || statement_entry(self.path.previous, dest, |s| p.mapped_line(s)).is_some())
        })
    }
}

const VISITS: usize = 32_768;

struct Visit {
    site: Site,
    instruction: u64,
    cycles: u64,
    depth: usize,
}

impl Probe {
    /// Walk a disposable machine, preserving pending stops and the live call stack.
    /// Replay only a contiguous suffix of ordinary execution. Controller changes,
    /// explicit memory edits, resets and disk-state loads form hard boundaries.
    pub(super) fn source_history(&mut self, v: &Value, reverse: bool) -> R<Value> {
        let axiom = self.axiom_only(v)?;
        let file = v.get("file").map(|_| field(v, "file")).transpose()?;
        let line = v
            .get("line")
            .map(|_| count(v, "line", 0, 4 * LIMIT))
            .transpose()?;
        if line.is_some() && (file.is_none() || line == Some(0)) {
            return Err("line requires a file and a positive line number".into());
        }
        let now = self.m.instructions();
        let budget = count(v, "budget", 1_000_000, 100_000_000)? as u64;
        let index = count(v, "index", 0, VISITS - 1)?;
        let offset = count(v, "offset", 0, VISITS)?;
        let limit = count(v, "limit", 32, 2048)?;
        let mut visits = VecDeque::new();
        let mut total = 0usize;
        let window = self.replay_window(budget);
        let start = window.start;
        let boundary = window.boundary;
        if start < now {
            let mut m = self.past_machine(start, budget)?;
            let mut path = SourcePath::default();
            path.align(&m);
            while m.instructions() < now {
                let site = Site::here(&m);
                if let Some((name, n)) =
                    statement_entry(path.previous, site, |s| self.mapped_line(s))
                    && (!axiom || axiom_file(name))
                    && file.is_none_or(|f| navigation::same_document(f, name))
                    && line.is_none_or(|l| l as u64 == n)
                {
                    total += 1;
                    if visits.len() == VISITS {
                        visits.pop_front();
                    }
                    visits.push_back(Visit {
                        site,
                        instruction: m.instructions(),
                        cycles: m.cpu().cycles,
                        depth: m.call_depth(),
                    });
                }
                m.step()?;
                path.retired(&m, site);
            }
            self.check_replay(&m)?;
        }
        if reverse {
            let visit = visits.iter().rev().nth(index).ok_or_else(|| {
                format!(
                    "no matching source entry at index {index} in retained execution ({boundary})"
                )
            })?;
            self.rewind_to(visit.instruction, true, budget)?;
            let mut status = self.status();
            status["instruction"] = json!(visit.instruction);
            status["depth"] = json!(visit.depth);
            return Ok(status);
        }
        let items = visits
            .iter()
            .rev()
            .enumerate()
            .skip(offset)
            .take(limit)
            .map(|(i, row)| {
                json!({"index":i,"instruction":row.instruction,"cycles":row.cycles,"pc":row.site.pc,
                "depth":row.depth,"location":self.mapped_row(row.site)})
            })
            .collect::<Vec<_>>();
        Ok(
            json!({"offset":offset,"items":items,"total":visits.len(),"matched":total,
            "first_instruction":start,"end_instruction":now,"boundary":boundary}),
        )
    }
}
