//! Optional alternatives for the ordinary packer. Observe the baseline's last
//! gap geometry and measured block sizes. Re-run the *whole* relocation and
//! verification pipeline for every proposed layout, including operand widths.
//! No candidate is committed solely on the strength of its provisional fit.
use super::*;
use std::collections::BinaryHeap;

const MAX_DEPTH: usize = 64;
const MAX_TRIALS: usize = 32;
const MAX_ANCHORS: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Anchor {
    pub bank: usize,
    pub start: usize,
}

#[derive(Default)]
struct Snapshot {
    gaps: Vec<Gap>,
    sizes: Vec<usize>,
    placed: Vec<Option<Anchor>>,
}

#[derive(Default)]
pub(super) struct Trial {
    snapshot: Option<Snapshot>,
    pinned: Vec<Anchor>,
}

impl Trial {
    pub(super) fn start(&mut self, gaps: &[Gap], n: usize) {
        if let Some(seed) = &mut self.snapshot {
            seed.gaps.clear();
            seed.gaps.extend_from_slice(gaps);
            seed.sizes.clear();
            seed.placed.clear();
            seed.placed.resize(n, None);
        }
    }

    pub(super) fn measure(&mut self, size: usize) {
        if let Some(seed) = &mut self.snapshot {
            seed.sizes.push(size);
        }
    }

    pub(super) fn pin(&self, id: usize) -> Option<Anchor> {
        self.pinned.get(id).copied()
    }

    pub(super) fn note(&mut self, id: usize, bank: usize, start: usize) {
        if let Some(seed) = &mut self.snapshot {
            seed.placed[id] = Some(Anchor { bank, start });
        }
    }
}

impl PlacementCost {
    fn measured(image: &Image, log: &LinkAudit) -> Self {
        let mut cost = Self {
            budget_max_sum: log.budgets.iter().map(|b| u64::from(b.bounds.max)).sum(),
            prg_bytes: image.prg_used,
            ..Self::default()
        };
        for line in image.listing.iter().filter(|l| l.code) {
            let op = opcode(line.bytes[0]);
            match op.mode {
                Mode::Rel => {
                    let next = line.addr.wrapping_add(2);
                    let dest = next.wrapping_add_signed(i16::from(line.bytes[1] as i8));
                    cost.crossing_branches += usize::from(next >> 8 != dest >> 8);
                }
                Mode::AbsX | Mode::AbsY if op.page_cross => {
                    // For a base ending in b, exactly b of 256 possible
                    // unsigned index values make the high byte change.
                    cost.indexed_reads += 1;
                    cost.indexed_crossings += usize::from(line.bytes[1]);
                }
                _ => {}
            }
        }
        cost
    }

    fn key(self, penalties: u64) -> (u64, usize, u64, usize, usize) {
        (
            self.budget_max_sum,
            self.prg_bytes,
            penalties,
            self.crossing_branches,
            self.indexed_crossings,
        )
    }
}

struct Explore<'a> {
    layout: &'a Packing,
    report: &'a mut PlacementAudit,
    sizes: &'a [usize],
    baseline: &'a [Option<Anchor>],
    order: Vec<usize>,
    assigned: Vec<Anchor>,
    solutions: Vec<Vec<Anchor>>,
    gaps: Vec<Gap>,
    clipped: bool,
}

impl Explore<'_> {
    fn generate(
        layout: &Packing,
        mut seed: Snapshot,
        report: &mut PlacementAudit,
    ) -> Vec<Vec<Anchor>> {
        let mut order: Vec<_> = (0..layout.blocks.len()).collect();
        order.sort_unstable_by_key(|&i| {
            let b = layout.blocks[i];
            (
                b.spec.region != PackRegion::Dmc,
                b.spec.bank.is_none(),
                !b.spec.page,
                Reverse(b.spec.alignment),
                Reverse(seed.sizes[i]),
                i,
            )
        });
        // Regions absent from the live object can never be probed. Dropping
        // these also keeps e.g. unused MMC3 CHR pages out of PRG searches.
        let mut live = [false; 5];
        for b in &layout.blocks {
            live[b.entry.area as usize] = true;
        }
        seed.gaps.retain(|g| live[g.area as usize]);
        let mut state = Explore {
            layout,
            report,
            sizes: &seed.sizes,
            baseline: &seed.placed,
            assigned: vec![Anchor::default(); order.len()],
            solutions: vec![],
            gaps: seed.gaps,
            order,
            clipped: false,
        };
        state.walk(0);
        state.report.stop = if state.solutions.len() == state.report.trial_limit {
            "trial_limit"
        } else if state.report.probes == state.report.limit {
            "probe_limit"
        } else if state.clipped {
            "anchor_limit"
        } else {
            "anchors_exhausted"
        };
        state.solutions
    }

    fn walk(&mut self, depth: usize) {
        if depth == self.order.len() {
            if self
                .assigned
                .iter()
                .zip(self.baseline)
                .any(|(&a, &b)| Some(a) != b)
            {
                self.solutions.push(self.assigned.clone());
            }
            return;
        }
        let id = self.order[depth];
        let block = self.layout.blocks[id];
        let size = self.sizes[id];
        if size == 0 {
            return;
        }

        // Examine at most three anchors per free gap. Keep only the most
        // promising distinct choices at each level, independent of input size.
        let mut choices = BinaryHeap::new();
        for (index, &gap) in self.gaps.iter().enumerate() {
            if self.report.probes == self.report.limit {
                break;
            }
            self.report.probes += 1;
            let Some(first) = block.candidate(gap, size, self.layout) else {
                continue;
            };
            let page = first.next_multiple_of(256);
            let base = if gap.area == Area::Chr {
                gap.bank * self.layout.chr_unit
            } else {
                block.entry.base
            };
            let align = block.spec.alignment;
            let mut last = (base + gap.end - size) & !(align - 1);
            if block.spec.page && last % 256 + size > 256 {
                last = ((last & !255) + 256 - size) & !(align - 1);
            }
            let late = last.saturating_sub(base);
            let anchors = [first, page, late];
            for (j, &start) in anchors.iter().enumerate() {
                if start < first
                    || start + size > gap.end
                    || anchors[..j].contains(&start)
                    || (base + start) % align != 0
                {
                    continue;
                }
                let page_cost = match gap.area {
                    Area::Prg | Area::Ram | Area::Xram => (base + start) % 256,
                    _ => 0,
                };
                let anchor = Anchor {
                    bank: gap.bank,
                    start,
                };
                choices.push((
                    page_cost,
                    gap.end - gap.start,
                    start - gap.start,
                    anchor,
                    index,
                ));
                if choices.len() > MAX_ANCHORS {
                    choices.pop();
                    self.clipped = true;
                }
            }
        }
        for (_, _, _, anchor, index) in choices.into_sorted_vec() {
            if self.solutions.len() == self.report.trial_limit {
                return;
            }
            if depth + 1 < self.order.len() && self.report.probes == self.report.limit {
                return;
            }
            let old = self.gaps.swap_remove(index);
            let kept = self.gaps.len();
            if old.start < anchor.start {
                self.gaps.push(Gap {
                    end: anchor.start,
                    ..old
                });
            }
            if anchor.start + size < old.end {
                self.gaps.push(Gap {
                    start: anchor.start + size,
                    ..old
                });
            }
            self.assigned[id] = anchor;
            self.walk(depth + 1);
            // Undo the exact swap so ties remain independent of visited paths.
            self.gaps.truncate(kept);
            self.gaps.push(old);
            self.gaps.swap(index, kept);
        }
    }
}

impl Packing {
    pub(in crate::layout) fn capturing(&self) -> bool {
        self.trial.snapshot.is_some() || self.slides.capturing()
    }

    pub(in crate::layout) fn improve(
        &mut self,
        nodes: usize,
        audit: &mut LinkAudit,
        check: Option<archive::SelectedConstraint<'_>>,
        mut link: impl FnMut(&mut Self, Option<&mut LinkAudit>) -> Result<Image, Error>,
    ) -> Result<Image, Error> {
        let Some(mut report) = audit.placement.take() else {
            return link(self, Some(audit));
        };
        report.blocks = self.blocks.len();
        report.trial_limit = MAX_TRIALS.min(1_000_000 / nodes.max(1));
        let profiled = check.is_some_and(|(v, _)| v.profile.is_some());
        if profiled && (!self.slides.any() || self.blocks.len() > MAX_DEPTH) {
            return Err(crate::profile::invalid(
                "a placement profile requires a live .slide and at most 64 live .pack sections",
            ));
        }
        // Moving separately packed routines can change the instruction
        // stream. Only slide trials prove an ordinal-to-ordinal mapping.
        let enabled = !profiled && !self.blocks.is_empty() && self.blocks.len() <= MAX_DEPTH;
        if enabled {
            self.trial.snapshot = Some(Snapshot::default());
        }
        if self.blocks.len() <= MAX_DEPTH {
            self.slides.begin();
        }
        let mut constraints = check.map(|_| ConstraintAudit::default());
        let mut run = |packing: &mut Self, log: &mut LinkAudit, baseline: bool| {
            let image = link(packing, Some(log))?;
            if let Some((validate, members)) = check {
                let counts = constraints.get_or_insert_default();
                counts.checked += 1;
                if let Err(error) = (validate.check)(&image, members) {
                    *counts.rejected.entry(error.code.clone()).or_default() += 1;
                    if baseline {
                        counts.baseline_error = Some(error.code.clone());
                    }
                    return Err(error);
                }
            }
            Ok(image)
        };
        let mut best = run(self, audit, true);
        if profiled {
            let Some(info) = self.slides.profile_report() else {
                // A constraint can be recovered only after an intact,
                // profile-matched control graph has been established.
                return best.and_then(|_| {
                    Err(crate::profile::invalid(
                        "no verified nominal control graph for profile",
                    ))
                });
            };
            report.profile = Some(info.clone());
        }
        report.baseline_gap_checks = MAX_SEARCH - self.remaining;
        match &best {
            Ok(image) => {
                report.selected = PlacementCost::measured(image, audit);
                report.baseline = Some(report.selected);
                report.outcome = "unchanged";
            }
            Err(e) => report.baseline_error = Some(e.code.clone()),
        }
        let snapshot = self
            .trial
            .snapshot
            .take()
            .filter(|s| s.sizes.len() == self.blocks.len());
        let mut alternatives: Vec<_> = self
            .slides
            .proposals(&mut report, snapshot.is_some())
            .into_iter()
            .map(|motion| (vec![], motion))
            .collect();
        if let Some(seed) = snapshot {
            let cap = report.trial_limit;
            report.trial_limit -= alternatives.len();
            if report.trial_limit != 0 {
                let pins = Explore::generate(self, seed, &mut report);
                alternatives.extend(pins.into_iter().map(|pins| (pins, vec![])));
            }
            report.trial_limit = cap;
        } else if self.blocks.len() > MAX_DEPTH {
            report.stop = "section_limit";
        } else if !self.slides.any() {
            report.stop = if enabled {
                "no_geometry"
            } else {
                "no_sections"
            };
        }
        if !alternatives.is_empty() {
            // Avoid repeatedly cloning archive triggers and discarded member
            // metadata. A successful replay overwrites all live placements.
            let mut trial = LinkAudit::default();
            trial.sections.clone_from(&audit.sections);
            for (candidate, motion) in alternatives {
                if self.remaining == 0 {
                    report.stop = "link_gap_limit";
                    break;
                }
                self.trial.pinned = candidate;
                self.slides.choose(motion);
                trial.budgets.clear();
                trial.routines.clear();
                report.trials += 1;
                let result = run(self, &mut trial, false);
                self.slides.note_joint(&mut report, result.is_ok());
                match result {
                    Ok(image) => {
                        report.verified += 1;
                        let cost = PlacementCost::measured(&image, &trial);
                        let previous = report.profile.as_ref().map_or(0, |r| r.selected_penalties);
                        if best.is_err()
                            || cost.key(self.slides.penalties()) < report.selected.key(previous)
                        {
                            report.selected = cost;
                            self.slides.selected(&mut report);
                            report.outcome = if report.baseline.is_some() {
                                "improved"
                            } else {
                                "rescued"
                            };
                            std::mem::swap(&mut audit.sections, &mut trial.sections);
                            std::mem::swap(&mut audit.budgets, &mut trial.budgets);
                            std::mem::swap(&mut audit.routines, &mut trial.routines);
                            best = Ok(image);
                        }
                    }
                    Err(e) => *report.rejected.entry(e.code).or_default() += 1,
                }
            }
        }
        report.constraints = constraints;
        if let Err(err) = &mut best
            && (!self.blocks.is_empty() || self.slides.any())
        {
            err.message.push_str(&format!(
                " (placement search: {} probes, {} alternative links, {}; no verified layout found)",
                report.probes, report.trials, report.stop));
            if let Some(counts) = &report.constraints
                && !counts.rejected.is_empty()
            {
                let reasons = counts
                    .rejected
                    .iter()
                    .map(|(code, count)| format!("{code} x{count}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                err.message.push_str(&format!(
                    " (image constraint failures across {} checks: {reasons})",
                    counts.checked
                ));
            }
        }
        report.replay_gap_checks = MAX_SEARCH - self.remaining - report.baseline_gap_checks;
        audit.placement = Some(report);
        best
    }
}
