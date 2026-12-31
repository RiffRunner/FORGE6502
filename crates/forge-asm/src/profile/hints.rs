//! Estimate a common shift of a contiguous code interval. The geometry
//! comes from the ordinary link. This is advisory only. Relocations,
//! contracts, effects and reachability still require a fresh link.
use super::*;

const MAX_HINTS: usize = 8;

/// One measured opportunity, evaluated at positive offsets of at most
/// one page minus one byte and limited to the following unoccupied gap.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlacementHint {
    pub bank: usize,
    pub start: u16,
    pub bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    pub sites: usize,
    pub taken: u64,
    pub original_penalties: u64,
    pub proposed_start: u16,
    pub estimated_penalties: u64,
    pub estimated_cycles_saved: u64,
}

fn estimate(
    first: &Line,
    bytes: usize,
    limit: usize,
    rows: &[ProfileBranch],
) -> Option<PlacementHint> {
    let start = usize::from(first.addr);
    let end = start + bytes;
    let mut events = [0i64; 256];
    let mut old = 0;
    let mut taken = 0;
    for b in rows {
        let fall = usize::from(b.pc) + 2;
        let to = usize::from(b.address);
        if !(start..end).contains(&to) || fall >= end {
            // Moving only one end would change the displacement and
            // could require a new encoding. Omit this whole proposal.
            return None;
        }
        taken += b.taken;
        if (fall ^ to) & 0xff00 != 0 {
            old += b.taken;
        }
        let (a, boundary) = crossing_interval(fall, to);
        events[a] += b.taken as i64;
        events[boundary] -= b.taken as i64;
    }
    if old == 0 {
        return None;
    }
    let (mut cost, mut best, mut displacement) = (old as i64, old, 0);
    for (delta, event) in events.iter().enumerate().take(limit + 1).skip(1) {
        cost += event;
        if cost < best as i64 {
            best = cost as u64;
            displacement = delta;
        }
    }
    (best < old).then_some(PlacementHint {
        bank: first.bank,
        start: first.addr,
        bytes,
        symbol: None,
        sites: rows.len(),
        taken,
        original_penalties: old,
        proposed_start: (start + displacement) as u16,
        estimated_penalties: best,
        estimated_cycles_saved: old - best,
    })
}

pub(super) fn rank(
    image: &Image,
    cfg: &Config,
    unit: usize,
    mut samples: &[ProfileBranch],
) -> Vec<PlacementHint> {
    if samples.is_empty() {
        return vec![];
    }
    let mut lines: Vec<_> = image.listing.iter().filter(|r| !r.chr).collect();
    lines.sort_unstable_by_key(|l| l.offset);
    let mut result = Vec::new();
    let mut i = 0;
    while i < lines.len() && !samples.is_empty() {
        let first = lines[i];
        i += 1;
        if !first.code {
            continue;
        }
        let mut end = first.offset + first.bytes.len();
        while let Some(&row) = lines.get(i) {
            if !row.code
                || row.bank != first.bank
                || row.offset != end
                || usize::from(row.addr) != usize::from(first.addr) + end - first.offset
            {
                break;
            }
            end += row.bytes.len();
            i += 1;
        }
        let n = samples.partition_point(|s| s.file_offset < end);
        if n == 0 {
            continue;
        }
        let (region, rest) = samples.split_at(n);
        samples = rest;
        let bank_end = 16 + (first.bank + 1) * unit;
        let reserved = if matches!(cfg.mapper, 1 | 7) || bank_end == 16 + cfg.prg_kib * 1024 {
            6
        } else {
            0
        };
        let upper = lines
            .get(i)
            .map_or(bank_end, |r| r.offset)
            .min(bank_end - reserved);
        let limit = upper.saturating_sub(end).min(255);
        if limit > 0
            && let Some(hint) = estimate(first, end - first.offset, limit, region)
        {
            result.push(hint);
            result.sort_unstable_by_key(|h| {
                (std::cmp::Reverse(h.estimated_cycles_saved), h.bank, h.start)
            });
            result.truncate(MAX_HINTS);
        }
    }
    for (name, addr) in &image.symbols {
        if name.starts_with("__") || name.len() > 128 {
            continue;
        }
        if let Some(&bank) = image.symbol_banks.get(name)
            && let Some(h) = result
                .iter_mut()
                .find(|h| h.bank == bank && h.start == *addr && h.symbol.is_none())
        {
            h.symbol = Some(name.clone());
        }
    }
    result
}
