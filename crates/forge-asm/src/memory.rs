//! Physical byte accounting. CPU RAM and ROM occupy separate address spaces.
//! All intervals are half-open. A RAM allocation never changes ROM bytes.
use super::*;
mod generated;
pub(crate) use generated::GeneratedCall;
pub(crate) const MAX_RAM_RANGES: usize = 256 + 1536 + 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentKind {
    Code,
    Data,
    Vectors,
    Bootstrap,
    Trampoline,
    Selector,
    Conflict,
    Alignment,
    Reservation,
    Fixed,
    Shared,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RamAllocation {
    pub name: String,
    pub start: usize,
    pub end: usize,
    pub kind: SegmentKind,
}

/// A named, non-allocating subrange of a fixed owner. Half-open CPU addresses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RamView {
    pub owner: String,
    pub name: String,
    pub start: usize,
    pub end: usize,
}

pub(crate) fn valid_owner(name: &str) -> bool {
    expr::valid_name(name) && !name.starts_with(['@', '.']) && !name.starts_with("__")
}

/// Classification for a half-open run of linked listing rows. Ordinary
/// code and data rows need no extra metadata. This never grants execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RomAllocation {
    pub first: usize,
    pub end: usize,
    pub kind: SegmentKind,
}

impl RamAllocation {
    pub(crate) fn validate(&self, object: bool) -> Result<(), &'static str> {
        if self.start >= self.end
            || !((self.start < 0x100 && self.end <= 0x100)
                || (self.start >= 0x200 && self.end <= 0x800)
                || (self.start >= 0x6000 && self.end <= 0x8000))
        {
            return Err(
                "RAM range must fit ZP $0000..$00FF, RAM $0200..$07FF or cartridge RAM $6000..$7FFF",
            );
        }
        if self.name.len() > 512 || self.name.chars().any(char::is_control) {
            return Err("invalid RAM allocation name");
        }
        match self.kind {
            SegmentKind::Fixed | SegmentKind::Shared if !self.name.is_empty() => Ok(()),
            SegmentKind::Reservation | SegmentKind::Alignment if !object => Ok(()),
            _ => Err("invalid RAM allocation kind or missing name"),
        }
    }
}

impl Object {
    /// Absolute reservations carried by this object. Native .res directives
    /// are resolved later during placement. Legacy objects have no entries.
    pub fn allocations(&self) -> &[RamAllocation] {
        &self.allocations
    }

    /// Reserve an absolute RAM range with no implicit initialization. This
    /// records storage for an existing symbol or compiler-owned object. It
    /// does not define a symbol or advance a segment cursor.
    pub fn reserve_ram(&mut self, name: &str, addr: u16, bytes: usize) -> Result<(), Error> {
        self.reserve(name, addr, bytes, SegmentKind::Fixed)
    }

    /// Identical shared declarations coalesce across selected objects.
    pub fn reserve_shared_ram(&mut self, name: &str, addr: u16, bytes: usize) -> Result<(), Error> {
        self.reserve(name, addr, bytes, SegmentKind::Shared)
    }

    fn reserve(
        &mut self,
        name: &str,
        addr: u16,
        bytes: usize,
        kind: SegmentKind,
    ) -> Result<(), Error> {
        let err = |message: &str| Error {
            code: "E3112".into(),
            file: if self.name.len() <= limits::MAX_PATH {
                self.name.clone()
            } else {
                "<object>".into()
            },
            line: 1,
            column: 1,
            message: message.into(),
        };
        if self.allocations.len() >= MAX_RAM_RANGES || name.len() > 512 {
            return Err(err("RAM allocation count or name length limit exceeded"));
        }
        let start = usize::from(addr);
        let end = start
            .checked_add(bytes)
            .ok_or_else(|| err("RAM allocation size overflow"))?;
        let allocation = RamAllocation {
            name: name.into(),
            start,
            end,
            kind,
        };
        allocation.validate(true).map_err(err)?;
        self.allocations.push(allocation);
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct MemoryMap {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prg_fill: Option<u8>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ram_views: Vec<RamView>,
    pub zp: RegionUsage,
    pub ram: RegionUsage,
    pub sram: RegionUsage,
    pub prg: RegionUsage,
    pub chr: RegionUsage,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RegionUsage {
    pub capacity: usize,
    pub used: usize,
    pub free: usize,
    pub shared: usize,
    pub alignment: usize,
    pub largest_gap: usize,
    pub max_bank_used: usize,
    pub bank_size: usize,
    pub bank_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub banks: Vec<BankUsage>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct BankUsage {
    pub bank: usize,
    pub base: usize,
    pub capacity: usize,
    pub used: usize,
    pub free: usize,
    pub largest_gap: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_offset: Option<usize>,
    pub segments: Vec<Segment>,
    pub gaps: Vec<Gap>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub start: usize,
    pub end: usize,
    pub kind: SegmentKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// PRG CPU address. RAM starts are already absolute CPU addresses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_start: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Gap {
    pub start: usize,
    pub end: usize,
}

fn invalid(message: &str) -> Error {
    Error {
        code: "E3112".into(),
        file: "<memory>".into(),
        line: 1,
        column: 1,
        message: message.into(),
    }
}

// Each supported RAM span and ROM bank consists of whole 64-byte words.
// Summary memory is one bit per byte of physical capacity. A summary never
// constructs a segment list or duplicates source strings.
struct Region {
    report: RegionUsage,
    occupied: Vec<u64>,
}
impl Region {
    fn new(
        start: usize,
        capacity: usize,
        unit: usize,
        file_offset: Option<usize>,
        detail: bool,
    ) -> Self {
        let count = capacity / unit;
        let banks = if detail {
            (0..count)
                .map(|bank| BankUsage {
                    bank,
                    base: start,
                    capacity: unit,
                    file_offset: file_offset.map(|offset| offset + bank * unit),
                    ..Default::default()
                })
                .collect()
        } else {
            vec![]
        };
        Self {
            report: RegionUsage {
                capacity,
                bank_count: count,
                bank_size: unit,
                banks,
                ..Default::default()
            },
            occupied: vec![0; capacity / 64],
        }
    }

    /// Offset is measured from the start of the physical region, excluding
    /// any header. CHR binary includes can span successive physical banks.
    fn mark(
        &mut self,
        offset: usize,
        bytes: usize,
        kind: SegmentKind,
        name: &str,
        cpu: Option<u16>,
    ) -> Result<(), Error> {
        let end = offset
            .checked_add(bytes)
            .filter(|&end| bytes != 0 && end <= self.report.capacity)
            .ok_or_else(|| invalid("allocation outside physical region"))?;
        let mut at = offset;
        while at < end {
            let next = end.min((at | 63) + 1);
            let bits = (u64::MAX << (at % 64)) & (u64::MAX >> (63 - ((next - 1) % 64)));
            let word = &mut self.occupied[at / 64];
            if *word & bits != 0 {
                return Err(invalid("overlapping memory ranges"));
            }
            *word |= bits;
            at = next;
        }
        if kind == SegmentKind::Shared {
            self.report.shared += bytes;
        }
        if kind == SegmentKind::Alignment {
            self.report.alignment += bytes;
        }
        if self.report.banks.is_empty() {
            return Ok(());
        }
        let unit = self.report.bank_size;
        let mut at = offset;
        while at < end {
            let bank = &mut self.report.banks[at / unit];
            let next = end.min((bank.bank + 1) * unit);
            let start = bank.base + at % unit;
            let tag = Segment {
                start,
                end: start + (next - at),
                kind,
                name: (!name.is_empty()).then(|| name.to_owned()),
                cpu_start: cpu,
            };
            if let Some(prev) = bank.segments.last_mut()
                && prev.can_merge(&tag)
            {
                prev.end = tag.end;
            } else {
                bank.segments.push(tag);
            }
            at = next;
        }
        Ok(())
    }

    fn finish(mut self) -> RegionUsage {
        let size = self.report.bank_size;
        for (index, words) in self.occupied.chunks_exact(size / 64).enumerate() {
            let mut used = 0;
            let mut largest = 0;
            let mut gap = 0;
            for &bits in words {
                used += bits.count_ones() as usize;
                if bits == 0 {
                    gap += 64;
                    largest = largest.max(gap);
                } else if bits == u64::MAX {
                    gap = 0;
                } else {
                    // Scan the runs of a mixed word. Count the leading gap
                    // together with a possible suffix from the last word.
                    let mut i = 0;
                    while i < 64 {
                        let zeros = (bits >> i).trailing_zeros().min(64 - i);
                        gap += zeros as usize;
                        largest = largest.max(gap);
                        i += zeros;
                        if i == 64 {
                            break;
                        }
                        gap = 0;
                        i += (bits >> i).trailing_ones();
                    }
                }
            }
            self.report.used += used;
            self.report.max_bank_used = self.report.max_bank_used.max(used);
            self.report.largest_gap = self.report.largest_gap.max(largest);
            if let Some(bank) = self.report.banks.get_mut(index) {
                bank.used = used;
                bank.free = size - used;
                bank.largest_gap = largest;
                bank.segments.sort_unstable_by_key(|s| s.start);
                bank.segments.dedup_by(|right, left| {
                    if left.can_merge(right) {
                        left.end = right.end;
                        true
                    } else {
                        false
                    }
                });
                let mut cursor = bank.base;
                for segment in &bank.segments {
                    if cursor < segment.start {
                        bank.gaps.push(Gap {
                            start: cursor,
                            end: segment.start,
                        });
                    }
                    cursor = segment.end;
                }
                if cursor < bank.base + size {
                    bank.gaps.push(Gap {
                        start: cursor,
                        end: bank.base + size,
                    });
                }
            }
        }
        self.report.free = self.report.capacity - self.report.used;
        self.report
    }
}

impl Segment {
    fn can_merge(&self, next: &Self) -> bool {
        self.kind == next.kind
            && self.end == next.start
            && self.name.is_none()
            && next.name.is_none()
            && self.cpu_start.map(|a| a as usize + self.end - self.start)
                == next.cpu_start.map(usize::from)
    }
}

impl Image {
    pub(crate) fn tag_rows(&mut self, first: usize, kind: SegmentKind) {
        let end = self.listing.len();
        if end <= first {
            return;
        }
        if let Some(prev) = self.rom_allocations.last_mut()
            && prev.end == first
            && prev.kind == kind
        {
            prev.end = end;
        } else {
            self.rom_allocations
                .push(RomAllocation { first, end, kind });
        }
    }

    /// Occupancy and largest single-bank gaps without per-bank segments.
    pub fn memory_summary(&self, cfg: &Config) -> Result<MemoryMap, Error> {
        self.account(cfg, false)
    }
    /// Sorted, half-open segments and gaps per physical bank. ZP, RAM and
    /// SRAM ranges use absolute CPU addresses. PRG and CHR are bank-relative.
    pub fn memory_map(&self, cfg: &Config) -> Result<MemoryMap, Error> {
        self.account(cfg, true)
    }

    pub(crate) fn check_views(&self) -> Result<(), String> {
        if self.ram_views.is_empty() {
            return Ok(());
        }
        if self.ram_views.len() > MAX_RAM_RANGES {
            return Err("too many RAM views".into());
        }
        let mut fixed = BTreeMap::new();
        for row in self
            .ram_allocations
            .iter()
            .filter(|r| r.kind == SegmentKind::Fixed)
        {
            fixed
                .entry(row.name.as_str())
                .and_modify(|previous| *previous = None)
                .or_insert(Some(row));
        }
        let mut cursor = 0;
        let mut seen = std::collections::BTreeSet::new();
        for view in &self.ram_views {
            if !valid_owner(&view.owner)
                || !expr::valid_scoped_name(&view.name)
                || view.owner == view.name
                || !seen.insert(view.name.as_str())
            {
                return Err("invalid or duplicate RAM view name".into());
            }
            let Some(Some(owner)) = fixed.get(view.owner.as_str()) else {
                return Err(format!(
                    "RAM view '{}' needs one fixed owner '{}'",
                    view.name, view.owner
                ));
            };
            if view.start >= view.end || view.start < owner.start || view.end > owner.end {
                return Err(format!(
                    "RAM view '{}' lies outside owner '{}'",
                    view.name, view.owner
                ));
            }
            if view.start < cursor {
                return Err(format!("overlapping or unsorted RAM view '{}'", view.name));
            }
            // A recovered sidecar has occupancy metadata but no symbol table.
            if !self.symbols.is_empty()
                && (self.symbols.get(&view.name).copied().map(usize::from) != Some(view.start)
                    || self.symbols.get(&view.owner).copied().map(usize::from) != Some(owner.start)
                    || self.symbol_banks.contains_key(&view.owner)
                    || self.symbol_banks.contains_key(&view.name))
            {
                return Err(format!(
                    "RAM view '{}' does not match the linked address of '{}'",
                    view.name, view.owner
                ));
            }
            cursor = view.end;
        }
        Ok(())
    }

    pub(crate) fn mapped_ram(&self, cfg: &Config, detail: bool) -> Result<[RegionUsage; 3], Error> {
        let mut zp = Region::new(0, 256, 256, None, detail);
        let mut ram = Region::new(0x200, 1536, 1536, None, detail);
        let mut sram = Region::new(
            0x6000,
            if cfg.has_prg_ram() { 8192 } else { 0 },
            8192,
            None,
            detail,
        );
        let mut shared = std::collections::BTreeSet::new();
        if self.ram_allocations.len() > MAX_RAM_RANGES {
            return Err(invalid("too many linked RAM reservations"));
        }
        self.check_views().map_err(|e| invalid(&e))?;
        for row in &self.ram_allocations {
            row.validate(false).map_err(invalid)?;
            if row.kind == SegmentKind::Shared && !shared.insert(&row.name) {
                return Err(invalid("duplicate linked shared reservation"));
            }
            let (region, base) = match row.start {
                0..=255 => (&mut zp, 0),
                0x200..=0x7ff => (&mut ram, 0x200),
                _ => (&mut sram, 0x6000),
            };
            region.mark(
                row.start - base,
                row.end - row.start,
                row.kind,
                &row.name,
                None,
            )?;
        }
        Ok([zp.finish(), ram.finish(), sram.finish()])
    }

    fn account(&self, cfg: &Config, detail: bool) -> Result<MemoryMap, Error> {
        let board = cfg.validate().map_err(|m| invalid(&m))?;
        let header = cfg.header().map_err(|m| invalid(&m))?;
        let prg_end = 16 + cfg.prg_kib * 1024;
        if self.rom.len() != prg_end + cfg.chr_kib * 1024 || self.rom[..16] != header {
            return Err(invalid(
                "cartridge geometry disagrees with memory configuration",
            ));
        }
        let [zp, ram, sram] = self.mapped_ram(cfg, detail)?;
        let unit = board.prg_bank_kib.min(cfg.prg_kib) * 1024;
        let chr_unit = board.chr_bank_kib * 1024;
        let mut prg = Region::new(0, cfg.prg_kib * 1024, unit, Some(16), detail);
        let mut chr = Region::new(0, cfg.chr_kib * 1024, chr_unit, Some(prg_end), detail);
        self.validate_rom_tags(cfg)?;
        let mut marks = self.rom_allocations.iter().peekable();
        for (i, line) in self.listing.iter().enumerate() {
            if marks.peek().is_some_and(|m| m.end == i) {
                marks.next();
            }
            let kind = if let Some(tag) = marks.peek().filter(|m| m.first <= i) {
                tag.kind
            } else if line.code {
                SegmentKind::Code
            } else {
                SegmentKind::Data
            };
            let len = line.bytes.len();
            let address = usize::from(line.addr);
            if line.chr {
                let off = line
                    .offset
                    .checked_sub(prg_end)
                    .ok_or_else(|| invalid("invalid CHR offset"))?;
                if line.code
                    || line.bank >= chr.report.bank_count
                    || address >= chr_unit
                    || off != line.bank * chr_unit + address
                {
                    return Err(invalid("invalid CHR mapping"));
                }
                chr.mark(off, len, kind, "", None)?;
            } else {
                let off = line
                    .offset
                    .checked_sub(16)
                    .ok_or_else(|| invalid("invalid PRG offset"))?;
                let within = address & (unit - 1);
                if !board.accepts_prg(prg.report.bank_count, line.bank, address)
                    || off != line.bank * unit + within
                    || len > unit - within
                {
                    return Err(invalid("invalid PRG mapping"));
                }
                let bank_vectors =
                    line.bank + 1 == prg.report.bank_count || matches!(cfg.mapper, 1 | 7);
                let at_vectors = unit - 6;
                if bank_vectors && !line.code && within + len > at_vectors {
                    let before = at_vectors.saturating_sub(within);
                    if before > 0 {
                        prg.mark(off, before, kind, "", Some(line.addr))?;
                    }
                    prg.mark(
                        off + before,
                        len - before,
                        SegmentKind::Vectors,
                        "",
                        Some(line.addr + before as u16),
                    )?;
                } else {
                    prg.mark(off, len, kind, "", Some(line.addr))?;
                }
            }
        }
        let prg = prg.finish();
        let chr = chr.finish();
        if prg.used != self.prg_used || chr.used != self.chr_used {
            return Err(invalid(
                "physical occupancy differs from linked byte counts",
            ));
        }
        Ok(MemoryMap {
            prg_fill: self.prg_fill,
            ram_views: if detail {
                self.ram_views.clone()
            } else {
                vec![]
            },
            zp,
            ram,
            sram,
            prg,
            chr,
        })
    }
}
