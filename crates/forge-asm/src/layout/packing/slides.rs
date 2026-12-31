//! Search on explicitly authorised PRG origins. A curve estimates the page
//! penalties of a region translated by 0..255 bytes. Every proposed origin
//! is sent back through the linker before its actual cost can be compared.
use super::*;
mod guard;

#[derive(Default)]
pub(in crate::layout) struct Slides {
    sites: Vec<Site>,
    offsets: Vec<u8>,
    capture: bool,
    reference: Option<guard::Control>,
    curves: Vec<Curve>,
    joints: Vec<Joint>,
    profile: Option<crate::profile::Applied>,
    penalties: u64,
}

struct Site {
    node: usize,
    audit: SlideAudit,
}

struct Joint {
    sites: Vec<usize>,
    curve: Curve,
}

// A common shift wins a tie with an individual move. The later full
// linker check can still reject it, e.g. on an absolute transfer.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Choice {
    Joint(usize),
    Single(usize),
}

// A branch adds one crossing on a circular interval of translations.
// Record the two change points instead of scanning each instruction 256 times.
struct Curve {
    weights: [i64; 256],
    branches: [i32; 256],
    wrap: [i32; 256],
    reads: i32,
}

impl Curve {
    fn new() -> Self {
        Self {
            weights: [0; 256],
            branches: [0; 256],
            wrap: [0; 256],
            reads: 0,
        }
    }
    fn branch(&mut self, next: usize, dest: usize, taken: i64) {
        let (start, end) = crate::profile::crossing_interval(next, dest);
        self.branches[start] += 1;
        self.branches[end] -= 1;
        self.weights[start] += taken;
        self.weights[end] -= taken;
        if start > end {
            self.branches[0] += 1;
            self.weights[0] += taken;
        }
    }
    fn indexed(&mut self, address: usize) {
        self.reads += 1;
        self.wrap[address.wrapping_neg() & 255] -= 256;
    }
    fn changes(&self) -> impl Iterator<Item = (i64, i32, i32)> {
        let mut weight = 0;
        let mut branches = 0;
        let mut index = 0;
        // Costs are relative to the nominal start. Both counts at zero
        // displacement are constant and can be omitted during ranking.
        (1..256).map(move |d| {
            branches += self.branches[d];
            weight += self.weights[d];
            index += self.reads + self.wrap[d];
            (weight, branches, index)
        })
    }
}

impl Slides {
    pub(super) fn add(
        &mut self,
        node: usize,
        source: &Source,
        first: u16,
        last: u16,
    ) -> Result<(), Error> {
        if self.sites.len() >= 64 {
            return Err(source.err("E3113", "at most 64 .slide directives per link"));
        }
        self.sites.push(Site {
            node,
            audit: SlideAudit {
                first,
                last,
                selected: first,
                bank: 0,
                probes: 0,
                nominal_bytes: 0,
                free_after: 0,
                file: source.file.clone(),
                line: source.line,
                column: source.column,
            },
        });
        Ok(())
    }

    pub(in crate::layout) fn origin(&mut self, node: usize, bank: usize) -> Option<usize> {
        let id = self.sites.partition_point(|s| s.node < node);
        let site = &mut self.sites.get_mut(id)?.audit;
        if !self.offsets.is_empty() && site.bank != bank {
            return None;
        }
        site.bank = bank;
        Some(usize::from(site.first) + usize::from(self.offsets.get(id).copied().unwrap_or(0)))
    }

    /// A missing baseline geometry cannot establish control identity. In
    /// that case leave all origins fixed and retain the ordinary diagnostic.
    pub(in crate::layout) fn capturing(&self) -> bool {
        self.capture
    }

    pub(in crate::layout) fn observe(
        &mut self,
        nodes: &[&Node],
        plan: &Plan,
        image: &Image,
        cfg: &Config,
        m: &Mapper,
        profile: Option<&PlacementProfile>,
    ) -> Result<(), Error> {
        if self.capture {
            self.reference = guard::Control::capture(image, plan, cfg, m);
            if self.reference.is_some() {
                self.profile = profile.map(|p| p.bind(image, cfg)).transpose()?;
                self.measure(nodes, plan, image);
            }
        } else if !self.offsets.is_empty() {
            let source = &nodes[self.sites[0].node].source;
            let fail = |e| source.err("E3113", e);
            let current = guard::Control::capture(image, plan, cfg, m).ok_or_else(|| {
                fail("indirect jump budget exceeded while checking .slide".into())
            })?;
            let base = self
                .reference
                .as_ref()
                .ok_or_else(|| fail("missing nominal .slide layout".into()))?;
            base.compare(&current).map_err(fail)?;
            if let Some(bound) = &self.profile {
                if !current.preserves_mirrors(&bound.mirrors) {
                    return Err(fail(
                        "placement would take a mirrored branch outside its PRG window".into(),
                    ));
                }
                self.penalties = current.penalties(&bound.branches);
            }
        }
        Ok(())
    }

    pub(super) fn profile_report(&self) -> Option<&ProfileAudit> {
        self.profile.as_ref().map(|p| &p.report)
    }

    pub(super) fn penalties(&self) -> u64 {
        self.penalties
    }

    // Moving only the leading interval can overwrite the next one.
    // Moving only its successor can open a gap in valid fallthrough.
    // Build maximal contiguous runs from nominal CPU addresses, regardless
    // of source order, but never join across a bank or mapping boundary.
    fn join(
        &mut self,
        plan: &Plan,
        ranges: &BTreeMap<(usize, usize), (usize, usize)>,
    ) -> Vec<Option<usize>> {
        let mut member = vec![None; self.sites.len()];
        let mut previous: Option<((usize, usize, usize), usize)> = None;
        self.joints.clear();
        for (&(bank, start), &(end, id)) in ranges {
            let window = plan.places[self.sites[id].node].pos.end;
            if let Some((preceding, i)) = previous
                && preceding == (bank, start, window)
            {
                let joint = *member[i].get_or_insert_with(|| {
                    self.joints.push(Joint {
                        sites: vec![i],
                        curve: Curve::new(),
                    });
                    self.joints.len() - 1
                });
                self.joints[joint].sites.push(id);
                member[id] = Some(joint);
            }
            previous = Some(((bank, end, window), id));
        }
        member
    }

    fn measure(&mut self, nodes: &[&Node], plan: &Plan, image: &Image) {
        // Use physical file offsets to include mirrored PRG and other CPU
        // windows mapped to the same bank. Nominal conflicts are demoted,
        // not removed: neighbouring sections may also be relocatable.
        let mut occupied: Vec<_> = image
            .listing
            .iter()
            .filter(|l| !l.chr && !l.bytes.is_empty())
            .map(|l| l.offset)
            .collect();
        occupied.sort_unstable();
        let mut ranges = BTreeMap::new();
        for (id, site) in self.sites.iter_mut().enumerate() {
            let a = &mut site.audit;
            let start = usize::from(a.first);
            let mut end = start;
            // Stop estimating at a cursor change or variable alignment.
            // The real relocation pass handles those and all later nodes.
            for (n, p) in nodes.iter().zip(&plan.places).skip(site.node + 1) {
                if matches!(
                    n.kind,
                    Kind::Org(_)
                        | Kind::Slide { .. }
                        | Kind::Bank(..)
                        | Kind::Segment(_)
                        | Kind::Chr(..)
                        | Kind::Mapped(_)
                        | Kind::PushSegment
                        | Kind::PopSegment
                        | Kind::Pack(_)
                        | Kind::Vectors(_)
                        | Kind::Reserve { align: true, .. }
                ) {
                    break;
                }
                end = end.max(p.pos.addr + p.size);
            }
            let cursor = plan.places[site.node].pos;
            a.nominal_bytes = end - start;
            let past = cursor.file_offset() + a.nominal_bytes;
            let limit = cursor.file_offset() + (cursor.end - cursor.addr);
            let slot = occupied.partition_point(|&n| n < past);
            let next = occupied.get(slot).copied().unwrap_or(limit);
            a.free_after = next.min(limit).saturating_sub(past);
            if end > start {
                ranges.insert((a.bank, start), (end, id));
            }
        }
        self.curves = (0..self.sites.len()).map(|_| Curve::new()).collect();
        let joint = self.join(plan, &ranges);
        let owner = |bank: usize, addr: usize| {
            let (&(b, _), &(end, id)) = ranges.range(..=(bank, addr)).next_back()?;
            (b == bank && addr < end).then_some(id)
        };
        for (node, p) in nodes.iter().zip(&plan.places) {
            let Kind::Instruction {
                operand: Some(e), ..
            } = &node.kind
            else {
                continue;
            };
            let op = opcode(p.byte);
            let at = p.pos.addr;
            match op.mode {
                Mode::Rel if !p.long => {
                    if let Some(i) = owner(p.pos.bank, at)
                        && let Ok(dest) = unsigned(e, at, plan)
                        && let Some(j) = owner(p.pos.bank, dest)
                    {
                        let taken = self
                            .profile
                            .as_ref()
                            .and_then(|bound| bound.weights.get(&(p.pos.bank, at)))
                            .copied()
                            .unwrap_or(0);
                        if i == j {
                            self.curves[i].branch(at + 2, dest, taken);
                        }
                        // A cross-site branch stays relative under equal
                        // translation, even at the exact touching boundary.
                        if let Some(g) = joint[i]
                            && joint[j] == Some(g)
                        {
                            self.joints[g].curve.branch(at + 2, dest, taken);
                        }
                    }
                }
                Mode::AbsX | Mode::AbsY if op.page_cross => {
                    if let Origin::Prg(bank) = e.origin(&plan.banks, p.pos.origin())
                        && let Ok(addr) = unsigned(e, at, plan)
                        && let Some(i) = owner(bank, addr)
                    {
                        self.curves[i].indexed(addr);
                        if let Some(g) = joint[i] {
                            self.joints[g].curve.indexed(addr);
                        }
                    }
                }
                _ => (),
            }
        }
    }

    pub(super) fn any(&self) -> bool {
        !self.sites.is_empty()
    }
    pub(super) fn begin(&mut self) {
        self.capture = self.any();
    }
    pub(super) fn choose(&mut self, offsets: Vec<u8>) {
        self.offsets = offsets;
    }

    pub(super) fn selected(&self, log: &mut PlacementAudit) {
        if let Some(info) = &mut log.profile {
            info.selected_penalties = self.penalties;
            info.estimated_cycles_saved = info.baseline_penalties as i64 - self.penalties as i64;
        }
        for (id, site) in log.slides.iter_mut().enumerate() {
            site.selected = site.first + u16::from(self.offsets.get(id).copied().unwrap_or(0));
        }
    }

    pub(super) fn note_joint(&self, log: &mut PlacementAudit, verified: bool) {
        for group in &mut log.joints {
            if let Some(delta) = group.proposed
                && group
                    .sites
                    .iter()
                    .all(|&s| self.offsets.get(s) == Some(&delta))
            {
                group.attempted = true;
                group.verified = verified;
            }
        }
    }

    pub(super) fn proposals(&mut self, log: &mut PlacementAudit, share: bool) -> Vec<Vec<u8>> {
        self.capture = false;
        if !self.any() {
            return vec![];
        }
        let limit = if share {
            log.limit.div_ceil(2)
        } else {
            log.limit
        };
        let trials = if share {
            log.trial_limit.div_ceil(2)
        } else {
            log.trial_limit
        };
        let mut candidates = vec![];
        let mut available = 0;
        for (id, (site, curve)) in self.sites.iter_mut().zip(&self.curves).enumerate() {
            let n = usize::from(site.audit.last - site.audit.first);
            available += n;
            let uses = n.min(limit.saturating_sub(log.probes));
            site.audit.probes = uses;
            log.probes += uses;
            for (index, cost) in curve.changes().take(uses).enumerate() {
                candidates.push((
                    index >= site.audit.free_after,
                    cost,
                    (index + 1) as u8,
                    Choice::Single(id),
                ));
            }
        }
        log.slides = self.sites.iter().map(|s| s.audit.clone()).collect();
        // Individual sites keep first use of the probe budget. Charge
        // each extra simultaneous shift once. Retain just the best shift
        // for each run, including a neutral one that may rescue a budget.
        for group in &self.joints {
            let Some(&tail) = group.sites.last() else {
                continue;
            };
            let max_delta = group
                .sites
                .iter()
                .fold(log.slides[tail].free_after, |n, &id| {
                    let site = &log.slides[id];
                    n.min(usize::from(site.last - site.first))
                });
            available += max_delta;
            let probes = max_delta.min(limit.saturating_sub(log.probes));
            log.probes += probes;
            let best = group
                .curve
                .changes()
                .take(probes)
                .enumerate()
                .map(|(i, cost)| (cost, (i + 1) as u8))
                .min();
            if let Some((cost, shift)) = best {
                candidates.push((false, cost, shift, Choice::Joint(log.joints.len())));
            }
            log.joints.push(JointAudit {
                sites: group.sites.clone(),
                max_delta,
                probes,
                proposed: best.map(|(_, d)| d),
                attempted: false,
                verified: false,
            });
        }
        candidates.sort_unstable();
        let mut proposals = Vec::new();
        let mut common = vec![0; self.sites.len()];
        for &(blocked, change, by, choice) in &candidates {
            if let Choice::Single(id) = choice
                && !blocked
                && change < (0, 0, 0)
                && common[id] == 0
            {
                common[id] = by;
            }
        }
        if trials != 0 && common.iter().filter(|&&d| d != 0).count() > 1 {
            proposals.push(common);
        }
        let clipped = candidates.len() + proposals.len() > trials;
        for (_, _, by, choice) in candidates.into_iter().take(trials - proposals.len()) {
            let mut variant = vec![0; self.sites.len()];
            match choice {
                Choice::Single(id) => variant[id] = by,
                Choice::Joint(id) => {
                    for &site in &log.joints[id].sites {
                        variant[site] = by;
                    }
                }
            }
            proposals.push(variant);
        }
        log.stop = if self.reference.is_none() {
            "no_geometry"
        } else if clipped {
            "trial_limit"
        } else if log.probes < available {
            "probe_limit"
        } else {
            "anchors_exhausted"
        };
        proposals
    }
}

#[cfg(test)]
mod tests {
    use super::Curve;
    #[test]
    fn event_curve_matches_direct_page_checks() {
        for next in 0x9000..0x9100 {
            let mut curve = Curve::new();
            let targets = [next - 128, next - 7, next, next + 1, next + 127];
            for dest in targets {
                curve.branch(next, dest, 8_000_000);
            }
            curve.indexed(next);
            let count = |delta: usize| {
                targets
                    .iter()
                    .filter(|&&d| (next + delta) >> 8 != (d + delta) >> 8)
                    .count() as i32
            };
            for (i, (weight, branches, index)) in curve.changes().enumerate() {
                let d = i + 1;
                assert_eq!(branches, count(d) - count(0));
                assert_eq!(weight, i64::from(branches) * 8_000_000);
                assert_eq!(index, ((next + d) & 255) as i32 - (next & 255) as i32);
            }
        }
    }
}
