//! Bind a bounded FORGE branch profile to actual PRG instructions before
//! using it to rank layouts. Frequencies are cost hints, never control facts.
use super::*;
mod binding;
mod hints;
pub use binding::{BranchFeedback, BranchMap, ProfileBranch};
pub use hints::PlacementHint;

const MAX_SITES: usize = 65_536;

#[derive(Clone, Debug, Deserialize)]
struct Counts {
    offset: usize,
    file_offset: usize,
    pc: u16,
    address: u16,
    opcode: u8,
    taken: u64,
    not_taken: u64,
}

fn read_sites<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Counts>, D::Error> {
    use serde::de::{Error as _, SeqAccess, Visitor};
    struct Sites;
    impl<'de> Visitor<'de> for Sites {
        type Value = Vec<Counts>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an array of up to 65536 physical branch counts")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut rows: A) -> Result<Self::Value, A::Error> {
            let mut counts = Vec::new();
            while let Some(row) = rows.next_element()? {
                if counts.len() == MAX_SITES {
                    return Err(A::Error::custom("more than 65536 branch sites"));
                }
                counts.push(row);
            }
            Ok(counts)
        }
    }
    deserializer.deserialize_seq(Sites)
}

/// Direct JSON input from 'forge profile --collect-branches'. The linker
/// validates all counts, offsets, CPU addresses and targets against the
/// nominal cartridge, including branches outside any movable region.
#[derive(Clone, Debug, Deserialize)]
pub struct PlacementProfile {
    schema: String,
    pub rom_crc32: String,
    frames: u32,
    observed: u64,
    omitted: u64,
    #[serde(deserialize_with = "read_sites")]
    branches: Vec<Counts>,
}

/// Model of added CPU cycles for taken branches crossing a page, holding
/// observed path frequencies fixed. Unobserved branches still participate
/// in static penalties, target verification and all worst-case budgets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProfileAudit {
    pub rom_crc32: String,
    pub frames: u32,
    pub sites: usize,
    pub observed: u64,
    pub omitted: u64,
    pub taken: u64,
    pub baseline_penalties: u64,
    pub selected_penalties: u64,
    pub estimated_cycles_saved: i64,
}

pub(crate) struct Applied {
    pub report: ProfileAudit,
    // File offsets would become stale. Each replay preserves the verified
    // instruction ordinals and the full nominal control graph.
    pub branches: Vec<(usize, u64)>,
    // Only needed when the physical branch executed through the other
    // CPU window of a fixed mirror or a declared MMC3 alias.
    pub mirrors: Vec<usize>,
    pub weights: BTreeMap<(usize, usize), i64>,
}

/// Only the low pair of windows can share profile coordinates. Branch
/// source, displacement, fallthrough and target must remain in one slot.
pub(crate) fn local_to_prg_window(pc: u16, dest: u16, unit: usize) -> bool {
    let pc = usize::from(pc);
    (0x8000..0x8000 + unit * 2).contains(&pc)
        && (pc + 2) / unit == pc / unit
        && usize::from(dest) / unit == pc / unit
}

/// Circular shift interval on which a relative branch crosses a page.
pub(crate) fn crossing_interval(fall: usize, dest: usize) -> (usize, usize) {
    (
        fall.max(dest).wrapping_neg() & 255,
        fall.min(dest).wrapping_neg() & 255,
    )
}

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error {
        code: "E3115".into(),
        file: "<placement-profile>".into(),
        line: 1,
        column: 1,
        message: message.into(),
    }
}

impl PlacementProfile {
    fn validate(&self, image: &Image, allow_empty: bool) -> Result<(), Error> {
        if self.schema != "forge.branches.v1" {
            return Err(invalid("expected a forge.branches.v1 branch profile"));
        }
        let crc = format!("{:08x}", crc32fast::hash(&image.rom));
        if self.rom_crc32 != crc {
            return Err(invalid(format!(
                "profile does not match nominal ROM {crc}. Collect branches from a build without placement search using the same target, sources and options"
            )));
        }
        // The collector stops at 100000 cycles per frame. Each branch takes
        // at least two. Allow the final instruction spanning a frame edge.
        if !(1..=36_000).contains(&self.frames)
            || self.observed > u64::from(self.frames) * 50_001
            || self.omitted > self.observed
            || !allow_empty && self.branches.is_empty()
        {
            return Err(invalid("empty or out-of-range branch profile"));
        }
        let mut total = self.omitted;
        let mut previous = None;
        for row in &self.branches {
            if row.offset.checked_add(16) != Some(row.file_offset)
                || previous.is_some_and(|n| n >= row.file_offset)
            {
                return Err(invalid(
                    "expected unique, increasing PRG offsets and file_offset = offset + 16",
                ));
            }
            total = row
                .taken
                .checked_add(row.not_taken)
                .filter(|&n| n != 0)
                .and_then(|n| n.checked_add(total))
                .ok_or_else(|| invalid("empty or overflowing branch counts"))?;
            previous = Some(row.file_offset);
        }
        if total != self.observed {
            return Err(invalid("branch counts plus omitted must equal observed"));
        }
        Ok(())
    }

    pub(crate) fn bind(&self, image: &Image, cfg: &Config) -> Result<Applied, Error> {
        self.validate(image, false)?;
        let map = BranchMap::from_verified(image, cfg)?;
        let mut branches = Vec::with_capacity(self.branches.len());
        let mut mirrors = Vec::new();
        let mut weights = BTreeMap::new();
        let (mut taken, mut penalties) = (0, 0);
        for row in &self.branches {
            let (id, line, dest) = map.lookup(row.file_offset, row.pc, row.address, row.opcode)?;
            let next = line.addr.wrapping_add(2);
            if row.pc != line.addr {
                mirrors.push(id);
            }
            taken += row.taken;
            if (next ^ dest) & 0xff00 != 0 {
                penalties += row.taken;
            }
            branches.push((id, row.taken));
            weights.insert((line.bank, usize::from(line.addr)), row.taken as i64);
        }
        Ok(Applied {
            report: ProfileAudit {
                rom_crc32: self.rom_crc32.clone(),
                frames: self.frames,
                sites: branches.len(),
                observed: self.observed,
                omitted: self.omitted,
                taken,
                baseline_penalties: penalties,
                selected_penalties: penalties,
                estimated_cycles_saved: 0,
            },
            branches,
            mirrors,
            weights,
        })
    }
}
