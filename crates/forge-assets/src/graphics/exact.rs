//! Repair an otherwise lossy palette fit. Each attribute cell needs one
//! hardware palette with three free slots after the shared background.
//! Search only when the initial deterministic fit would change colors.
use super::{Hist, Palette, choose, cost};
use std::collections::BTreeSet;

const LIMIT: usize = 16_384;
type Bins = [u64; 4];

fn mask(h: &Hist) -> u64 {
    h.iter()
        .enumerate()
        .fold(0, |v, (i, &n)| if n == 0 { v } else { v | 1u64 << i })
}

fn search(needs: &[u64], bins: Bins, used: &mut usize, seen: &mut BTreeSet<Bins>) -> Option<Bins> {
    let Some(&need) = needs.iter().find(|&&n| !bins.iter().any(|&b| n & !b == 0)) else {
        return Some(bins);
    };
    if *used >= LIMIT || !seen.insert(bins) {
        return None;
    }
    *used += 1;
    // Canonical order makes palette permutations equivalent. Try occupied
    // slots first. Equal bins have interchangeable successor states.
    for i in (0..4).rev() {
        if i < 3 && bins[i] == bins[i + 1] {
            continue;
        }
        let merged = bins[i] | need;
        if merged.count_ones() > 3 {
            continue;
        }
        let mut next = bins;
        next[i] = merged;
        next.sort_unstable();
        if let Some(result) = search(needs, next, used, seen) {
            return Some(result);
        }
    }
    None
}

fn assign(masks: &[u64], free: u64, visited: &mut usize) -> Option<Bins> {
    let mut needs = Vec::new();
    for &m in masks {
        let colors = m & !free;
        if colors.count_ones() > 3 {
            return None;
        }
        if colors != 0 {
            needs.push(colors);
        }
    }
    needs.sort_unstable_by_key(|&m| (std::cmp::Reverse(m.count_ones()), m));
    needs.dedup();
    let mut maximal: Vec<u64> = Vec::new();
    for n in needs {
        if maximal.iter().any(|&other| n & !other == 0) {
            continue;
        }
        maximal.push(n);
        // A three-color set contains at most seven non-empty subsets.
        if maximal.len() > 4 * 7 {
            return None;
        }
    }
    search(&maximal, [0; 4], visited, &mut BTreeSet::new())
}

pub(super) fn repair(
    hist: &Hist,
    regions: &[Hist],
    default: u8,
    sprite: bool,
    flexible: bool,
    visited: &mut usize,
) -> Option<Vec<Palette>> {
    if mask(hist).count_ones() > if sprite { 12 } else { 13 } {
        return None;
    }
    let masks = regions.iter().map(mask).collect::<Vec<_>>();
    let alternatives = (0..64u8).filter(|&c| flexible && c != default && hist[c as usize] != 0);
    for back in std::iter::once(default).chain(alternatives) {
        let free = if sprite {
            0
        } else {
            (0..64u8)
                .filter(|&c| cost(c, back) == 0)
                .fold(0, |v, c| v | 1u64 << c)
        };
        let Some(bins) = assign(&masks, free, visited) else {
            continue;
        };
        let mut palettes = vec![];
        for b in bins.into_iter().filter(|&m| m != 0) {
            let mut p = [back; 4];
            let colors = (0..64u8).filter(|&i| b & (1u64 << i) != 0);
            for (slot, c) in p.iter_mut().skip(1).zip(colors) {
                *slot = c;
            }
            palettes.push(p);
        }
        if palettes.is_empty() {
            palettes.push([back; 4]);
        }
        // Re-test the candidate with the actual hardware palette mapper.
        if regions.iter().all(|h| choose(h, &palettes, sprite).0 == 0) {
            return Some(palettes);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    // Straight enumeration of labeled bins, with no sorting or memoization.
    fn oracle(masks: &[u64], bins: Bins) -> bool {
        let Some((&first, rest)) = masks.split_first() else {
            return true;
        };
        (0..4).any(|i| {
            let mut next = bins;
            next[i] |= first;
            next[i].count_ones() <= 3 && oracle(rest, next)
        })
    }
    #[test]
    fn checker_agrees_with_exhaustive_palette_assignments() {
        let mut seed = 0x2c02_6502u32;
        let mut draw = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed >> 8
        };
        let mut outcomes = [0, 0];
        for _ in 0..2048 {
            let mut masks = vec![];
            for _ in 0..4 + draw() % 5 {
                let mut set = 0u64;
                for _ in 0..1 + draw() % 3 {
                    set |= 1u64 << (draw() % 10);
                }
                masks.push(set);
            }
            let mut count = 0;
            let result = assign(&masks, 0, &mut count);
            assert!(count <= LIMIT);
            assert_eq!(result.is_some(), oracle(&masks, [0; 4]), "{masks:?}");
            outcomes[result.is_some() as usize] += 1;
        }
        assert!(outcomes.into_iter().all(|n| n > 0));
    }
}
