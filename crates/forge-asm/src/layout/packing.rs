//! Opt-in placement of indivisible sections. Ordinary cursors retain their
//! original sequence. A packed section is first measured at its previous
//! position, then relocated into the final gaps of *this* relaxation pass.
//! Symbols, alignment, branch expansion and zero-page widths must all agree
//! before a plan can become executable.
use super::*;
use std::cmp::Reverse;
mod ports;
mod search;
mod slides;

const MAX_BLOCKS: usize = 4096;
const MAX_SEARCH: usize = 8_000_000;

#[derive(Clone, Copy)]
struct Block {
    first: usize,
    last: usize,
    spec: PackSpec,
    entry: Cursor,
}

/// Gates cover every switched instruction, including both halves of a
/// relaxed branch. A routine with control flow also needs a single entry.
/// Its contiguous extent is keyed by physical bank *and* CPU window.
#[derive(Default)]
pub(super) struct Guards {
    pub(super) gates: BTreeMap<usize, u64>,
    bounded: BTreeMap<(usize, usize), usize>,
}

impl Guards {
    pub(super) fn routine(&self, bank: usize, addr: usize) -> Option<std::ops::Range<usize>> {
        let (&(owner, start), &end) = self.bounded.range(..=(bank, addr)).next_back()?;
        (bank == owner && addr < end).then_some(start..end)
    }
}

#[derive(Clone, Copy)]
struct Gap {
    area: Area,
    bank: usize,
    start: usize,
    end: usize,
}

impl PackRegion {
    fn switched(self) -> bool {
        matches!(self, Self::Switch | Self::SwitchA)
    }
    fn initial(self, cfg: &Config, m: &Mapper) -> Result<Cursor, String> {
        let last = cfg.prg_kib / m.prg_bank_kib.min(cfg.prg_kib) - 1;
        match self {
            Self::Fixed | Self::Dmc if m.fixed_last || last == 0 => Cursor::prg(cfg, m, last, None),
            Self::Fixed | Self::Dmc => {
                Err("multi-bank AxROM has no fixed slot. Use an explicit .bank".into())
            }
            Self::Switch if matches!(m.id, 1 | 2 | 4 | 12 | 21) => {
                Cursor::prg(cfg, m, 0, Some(0x8000))
            }
            Self::Switch => {
                Err(".pack switch requires MMC1, UxROM, MMC3, SL-5020B or VRC4a".into())
            }
            Self::SwitchA if matches!(m.id, 4 | 12 | 21) => Cursor::prg(cfg, m, 0, Some(0xa000)),
            Self::SwitchA => Err(".pack switch_a requires MMC3, SL-5020B or VRC4a".into()),
            Self::Chr => Cursor::chr(cfg, m, 0, 0),
            Self::Zp => Ok(Cursor::ram(Area::Zp, 0, 0x100)),
            Self::Ram => Ok(Cursor::ram(Area::Ram, 0x200, 0x800)),
            Self::Xram if cfg.has_prg_ram() => Ok(Cursor::ram(Area::Xram, 0x6000, 0x8000)),
            Self::Xram => Err("this target has no cartridge RAM for .pack xram".into()),
        }
    }
}

impl Block {
    fn candidate(self, gap: Gap, size: usize, geometry: &Packing) -> Option<usize> {
        if gap.area != self.entry.area
            || size > gap.end - gap.start
            || self.spec.bank.is_some_and(|n| n != gap.bank)
        {
            return None;
        }
        match self.spec.region {
            PackRegion::Fixed | PackRegion::Dmc if gap.bank != self.entry.bank => return None,
            PackRegion::Switch | PackRegion::SwitchA if gap.bank >= geometry.switch_count => {
                return None;
            }
            _ => (),
        }
        // CHR alignment is physical, PRG and RAM alignment is in CPU space.
        let base = if gap.area == Area::Chr {
            gap.bank * geometry.chr_unit
        } else {
            self.entry.base
        };
        // Even on a 32 KiB flat board the DMC cannot start below $C000.
        let floor = if self.spec.region == PackRegion::Dmc {
            0xc000
        } else {
            0
        };
        let mut addr = (base + gap.start)
            .max(floor)
            .next_multiple_of(self.spec.alignment);
        if self.spec.page && addr % 256 + size > 256 {
            if size > 256 {
                return None;
            }
            addr = addr.next_multiple_of(256);
        }
        let local = addr - base;
        (local + size <= gap.end).then_some(local)
    }
    fn cursor(self, gap: Gap, offset: usize, geometry: &Packing) -> Cursor {
        let mut pos = self.entry;
        pos.bank = gap.bank;
        pos.addr += offset;
        match pos.area {
            Area::Prg => pos.offset = 16 + gap.bank * geometry.prg_unit,
            Area::Chr => {
                let preceding = gap.bank * geometry.chr_unit;
                pos.offset += preceding;
                pos.end -= preceding;
            }
            _ => (),
        }
        pos
    }
}

pub(super) struct Packing {
    blocks: Vec<Block>,
    // ROM occupies its real file offsets; CPU RAM follows in a separate
    // namespace. Keeping these coordinates disjoint also handles PRG mirrors.
    reserved: Vec<(usize, usize)>,
    prg_count: usize,
    prg_unit: usize,
    chr_count: usize,
    chr_unit: usize,
    switch_count: usize,
    ux_conflict: bool,
    remaining: usize,
    trial: search::Trial,
    ports: Option<ports::Ports>,
    pub(super) slides: slides::Slides,
}

impl Packing {
    pub(super) fn new<'a>(
        nodes: &[&Node],
        objects: impl Iterator<Item = &'a Object>,
        cfg: &Config,
        m: &Mapper,
    ) -> Result<Self, Error> {
        let prg_unit = m.prg_bank_kib.min(cfg.prg_kib) * 1024;
        let prg_count = cfg.prg_kib * 1024 / prg_unit;
        let chr_unit = m.chr_bank_kib * 1024;
        let chr_count = cfg.chr_kib * 1024 / chr_unit;
        let mut this = Self {
            prg_unit,
            prg_count,
            chr_unit,
            chr_count,
            switch_count: prg_count.saturating_sub(if matches!(m.id, 4 | 12 | 21) { 2 } else { 1 }),
            blocks: Vec::new(),
            reserved: Vec::new(),
            ux_conflict: false,
            remaining: MAX_SEARCH,
            trial: search::Trial::default(),
            ports: None,
            slides: slides::Slides::default(),
        };
        for (index, node) in nodes.iter().enumerate() {
            match node.kind {
                Kind::Slide { first, last } => this.slides.add(index, &node.source, first, last)?,
                Kind::Pack(spec) => {
                    if this.blocks.len() >= MAX_BLOCKS {
                        return Err(node.source.err("E3113", "packed region count exceeds 4096"));
                    }
                    let entry = spec
                        .region
                        .initial(cfg, m)
                        .map_err(|e| node.source.err("E3113", e))?;
                    if let Some(bank) = spec.bank {
                        let allowed = match spec.region {
                            PackRegion::Switch | PackRegion::SwitchA => 0..this.switch_count,
                            PackRegion::Chr => 0..chr_count,
                            PackRegion::Fixed | PackRegion::Dmc => prg_count - 1..prg_count,
                            _ => 0..0,
                        };
                        if !allowed.contains(&bank) {
                            return Err(node.source.err("E3113",format!(
                                "bank {bank} unavailable for {:?} on {}. Available banks {allowed:?} (end excluded)",
                                spec.region, m.name
                            )));
                        }
                    }
                    this.blocks.push(Block {
                        first: index,
                        last: index,
                        spec,
                        entry,
                    });
                }
                Kind::EndPack => {
                    let block = this
                        .blocks
                        .last_mut()
                        .ok_or_else(|| node.source.err("E3100", "unmatched .endpack"))?;
                    block.last = index;
                }
                Kind::FarCall { mapper: 2, .. } => this.ux_conflict = true,
                _ => (),
            }
        }
        if this.blocks.is_empty() {
            return Ok(this);
        }
        let prg_end = 16 + prg_count * prg_unit;
        this.reserved.push((prg_end - 6, prg_end));
        if matches!(m.id, 1 | 7) && prg_count > 1 {
            // Keep every possible reset stub clear even when some banks
            // supply their own vectors. Do not assume power-on PRG mode.
            for bank in 0..prg_count - 1 {
                let end = 16 + (bank + 1) * prg_unit;
                this.reserved.push((end - 16, end));
            }
            this.reserved.push((prg_end - 11, prg_end));
        }
        let ram = this.ram_base();
        for allocation in objects.flat_map(|o| &o.allocations) {
            this.reserved
                .push((ram + allocation.start, ram + allocation.end));
        }
        Ok(this)
    }

    fn ram_base(&self) -> usize {
        16 + self.prg_unit * self.prg_count + self.chr_unit * self.chr_count
    }

    pub(super) fn initial(&self, block: usize) -> Cursor {
        self.blocks[block].entry
    }

    pub(super) fn has_dmc(&self) -> bool {
        self.blocks.iter().any(|b| b.spec.region == PackRegion::Dmc)
    }

    /// Placement data comes from the final relaxation pass. A dry-run size
    /// estimate could be wrong after a zero-page shrink or branch expansion.
    pub(super) fn record(&self, log: &mut LinkAudit, plan: &Plan) -> Result<(), &'static str> {
        let mut active = log.sections.iter_mut().filter(|s| s.kept);
        let mismatch = "packed audit differs from the verified layout";
        for b in &self.blocks {
            let section = active.next().ok_or(mismatch)?;
            let cursor = plan.places[b.first].pos;
            if b.spec.region != section.region
                || b.spec.bank != section.requested_bank
                || b.spec.bank.is_some_and(|bank| cursor.bank != bank)
                || plan.symbols.get(&section.label) != Some(&(cursor.addr as i64))
            {
                return Err(mismatch);
            }
            section.address = Some(u16::try_from(cursor.addr).map_err(|_| mismatch)?);
            section.bank = (!cursor.is_ram()).then_some(cursor.bank);
            section.bytes = Some(plan.places[b.first..=b.last].iter().map(|p| p.size).sum());
        }
        if active.next().is_some() {
            return Err(mismatch);
        }
        Ok(())
    }

    /// A source-level STA symbol may still be absolute before placement.
    /// Size calls using the mandatory final switchable-leaf proof. Exclude
    /// trailing labels which could instead alias a different section.
    pub(super) fn note_leaves<'a>(&self, nodes: &[&'a Node], proven: &mut BTreeSet<&'a str>) {
        for b in self.blocks.iter().filter(|b| b.spec.region.switched()) {
            let mut followed_by_code = false;
            for n in nodes[b.first..=b.last].iter().rev() {
                match &n.kind {
                    Kind::Instruction { .. } => followed_by_code = true,
                    Kind::Label(name) if followed_by_code => {
                        proven.insert(name);
                    }
                    _ => (),
                }
            }
        }
    }

    /// Guard packed switchable code against a raw control transfer that
    /// cannot select its bank. Keep assembly and data boundaries explicit.
    pub(super) fn guards(&self, nodes: &[&Node], plan: &Plan) -> Result<Guards, Error> {
        let mut guards = Guards::default();
        if self.blocks.is_empty() {
            return Ok(guards);
        }
        let mut entries = BTreeMap::<usize, u64>::new();
        for b in &self.blocks {
            if b.entry.area != Area::Prg {
                continue;
            }
            if b.spec.region == PackRegion::Dmc {
                // Check the *final* physical start and count after relaxation,
                // including data split between several directives or includes.
                let start = plan.places[b.first].pos;
                let bytes = plan.places[b.first..=b.last]
                    .iter()
                    .map(|p| p.size)
                    .sum::<usize>();
                if bytes > 4081
                    || bytes % 16 != 1
                    || start.bank + 1 != self.prg_count
                    || start.addr < 0xc000
                    || start.addr % 64 != 0
                    || start.addr + bytes > 0xfffa
                {
                    return Err(nodes[b.first].source.err("E3113",format!(
                        "DMC sample requires a 64-byte aligned fixed address at or above $C000 before vectors and 16n+1 bytes (1..4081), found {bytes} bytes"
                    )));
                }
                continue;
            }
            let mut has_data = false;
            let mut has_code = false;
            let mut terminal = false;
            let mut branches = false;
            let switched = b.spec.region.switched();
            let range = b.first..=b.last;
            for (n, p) in nodes[range.clone()].iter().zip(&plan.places[range]) {
                match n.kind {
                    Kind::Instruction { ref operand, .. } => {
                        let op = opcode(p.byte);
                        has_code = true;
                        if switched {
                            if op.mode == Mode::Rel || p.byte == 0x4c {
                                branches = true;
                            } else if p.byte != 0x60
                                && !farcall::preserving_instruction(p.byte)
                                && !operand
                                    .as_ref()
                                    .and_then(|e| target(e, p.pos.addr, plan).ok())
                                    .is_some_and(|base| farcall::ordinary_ram_store(p.byte, base))
                            {
                                return Err(n.source.err("E3113",format!("{} invalidates the switchable leaf proof. Keep writes in non-stack CPU RAM, use direct local branches and return with RTS, or place the routine manually",op.mnemonic)));
                            }
                            let mask = 1u64 << p.pos.bank;
                            *guards.gates.entry(p.pos.addr).or_default() |= mask;
                            if p.long {
                                *guards.gates.entry(p.pos.addr + 2).or_default() |= mask;
                            }
                        }
                        terminal = p.byte == 0x60
                            || (!switched && matches!(op.mnemonic, "JMP" | "RTI" | "JAM"));
                    }
                    Kind::FarCall { .. } | Kind::BankSelect { .. } => {
                        has_code = true;
                        terminal = false;
                    }
                    _ if p.size > 0 => has_data = true,
                    _ => (),
                }
            }
            let source = &nodes[b.first].source;
            if has_code {
                if !terminal {
                    return Err(source.err("E3113","packed code must end in a terminal instruction. Supply an explicit return or jump"));
                }
                if has_data {
                    return Err(
                        source.err("E3113", "place code and data in separate .pack regions")
                    );
                }
                let pos = plan.places[b.first].pos;
                if branches {
                    guards
                        .bounded
                        .insert((pos.bank, pos.addr), plan.places[b.last].pos.addr);
                }
                *entries.entry(pos.addr).or_default() |= 1u64 << pos.bank;
            }
        }
        if !entries.is_empty() {
            for (n, p) in nodes.iter().zip(&plan.places) {
                let next = match n.kind {
                    Kind::Instruction { .. } => match opcode(p.byte).mnemonic {
                        "JMP" | "RTI" | "RTS" | "JAM" => continue,
                        "BRK" => p.pos.addr + 2,
                        _ => p.pos.addr + p.size,
                    },
                    Kind::FarCall { .. } | Kind::BankSelect { .. } => p.pos.addr + p.size,
                    _ => continue,
                };
                if let Some(mask) = entries.get(&next)
                    && (next / self.prg_unit != p.pos.addr / self.prg_unit
                        || mask & (1u64 << p.pos.bank) != 0)
                {
                    return Err(n.source.err("E3113","fallthrough enters independently packed code. Write an explicit jump or return"));
                }
            }
        }
        Ok(guards)
    }

    fn gaps(&self, plan: &Plan) -> Vec<Gap> {
        let mut taken = self.reserved.clone();
        let mut blocks = self.blocks.iter().peekable();
        let ram = self.ram_base();
        for (i, item) in plan.places.iter().enumerate() {
            if let Some(b) = blocks.peek()
                && i >= b.first
            {
                if i == b.last {
                    blocks.next();
                }
                continue;
            }
            let p = item.pos;
            if item.size == 0 || p.addr >= p.end {
                continue;
            }
            let start = if p.is_ram() {
                ram + p.addr
            } else {
                p.file_offset()
            };
            // A provisional layout can overflow while operands are still
            // absolute. Only reserve the in-range portion on this pass.
            taken.push((start, start + item.size.min(p.end - p.addr)));
        }
        taken.sort_unstable();
        let mut used = taken.into_iter().peekable();
        let mut gaps = Vec::new();
        let mut window = |area, bank, base: usize, bytes: usize| {
            let mut at = base;
            let limit = base + bytes;
            while let Some(&(start, end)) = used.peek() {
                if start >= limit {
                    break;
                }
                if at < start {
                    gaps.push(Gap {
                        area,
                        bank,
                        start: at - base,
                        end: start - base,
                    });
                }
                at = at.max(end);
                if end > limit {
                    break;
                }
                used.next();
            }
            if at < limit {
                gaps.push(Gap {
                    area,
                    bank,
                    start: at - base,
                    end: bytes,
                });
            }
        };
        let mut offset = 16;
        for bank in 0..self.prg_count {
            window(Area::Prg, bank, offset, self.prg_unit);
            offset += self.prg_unit;
        }
        for bank in 0..self.chr_count {
            window(Area::Chr, bank, offset, self.chr_unit);
            offset += self.chr_unit;
        }
        window(Area::Zp, 0, ram, 0x100);
        window(Area::Ram, 0, ram + 0x200, 0x600);
        window(Area::Xram, 0, ram + 0x6000, 0x2000);
        if self.ux_conflict {
            // The conflict-safe write target is selected by the writer from
            // the last still-free byte in the fixed UxROM window.
            if let Some(gap) = gaps
                .iter_mut()
                .rfind(|g| g.area == Area::Prg && g.bank + 1 == self.prg_count)
            {
                gap.end -= 1;
            }
        }
        gaps
    }

    pub(super) fn assign(
        &mut self,
        nodes: &[&Node],
        plan: &mut Plan,
        previous: &Plan,
    ) -> Result<(), Error> {
        if self.blocks.is_empty() {
            return Ok(());
        }
        let mut gaps = self.gaps(plan);
        self.trial.start(&gaps, self.blocks.len());
        let mut requests = Vec::with_capacity(self.blocks.len());
        for (id, block) in self.blocks.iter().enumerate() {
            let size = plan.places[block.first..=block.last]
                .iter()
                .map(|p| p.size)
                .sum::<usize>();
            self.trial.measure(size);
            requests.push((
                (
                    block.spec.region != PackRegion::Dmc,
                    block.spec.bank.is_none(),
                ),
                Reverse(size),
                Reverse(block.spec.alignment),
                id,
                *block,
            ));
        }
        // Reserve constrained DMC slots first. A general fixed section may
        // still fit below $C000 or in a gap whose start is not 64-byte aligned.
        // Place bank-constrained requests before unrestricted peers. The
        // ordering of previously supported layouts is unchanged.
        requests.sort_unstable_by_key(|&(ordinary, size, alignment, id, _)| {
            (ordinary, size, alignment, id)
        });
        let mut failed = None;
        for (_, Reverse(size), _, id, block) in requests {
            let err = |text: String| nodes[block.first].source.err("E3113", text);
            self.remaining = self
                .remaining
                .checked_sub(gaps.len())
                .ok_or_else(|| err("packed placement search exceeded 8000000 gap checks".into()))?;
            let pin = self.trial.pin(id);
            let best = gaps
                .iter()
                .enumerate()
                .filter_map(|(i, &gap)| {
                    let start = if let Some(pin) = pin {
                        if gap.bank != pin.bank || !(gap.start..gap.end).contains(&pin.start) {
                            return None;
                        }
                        // Recheck geometry on every relaxation pass. A wider
                        // operand or expanded branch can invalidate a proposal.
                        let narrowed = Gap {
                            start: pin.start,
                            ..gap
                        };
                        if block.candidate(narrowed, size, self) != Some(pin.start) {
                            return None;
                        }
                        pin.start
                    } else {
                        block.candidate(gap, size, self)?
                    };
                    Some((gap.end - gap.start, start - gap.start, gap.bank, start, i))
                })
                .min();
            let Some((_, _, _, start, index)) = best.filter(|_| size != 0) else {
                // A first pass absolute instruction may still shrink to ZP.
                // Keep provisional positions until address widths stabilize.
                if failed.is_none() {
                    let label = match &nodes[block.first + 1].kind {
                        Kind::Label(s) => s.as_str(),
                        _ => "<unnamed>",
                    };
                    failed = Some(err(format!(
                        "no placement for '{label}' in {:?}{}: need {size} nonempty bytes with alignment {}{}; choose another region or reduce the block",
                        block.spec.region,
                        block
                            .spec
                            .bank
                            .map_or_else(String::new, |b| format!(" bank {b}")),
                        block.spec.alignment,
                        if block.spec.page {
                            " within one page"
                        } else {
                            ""
                        }
                    )));
                }
                continue;
            };
            let gap = gaps.swap_remove(index);
            self.trial.note(id, gap.bank, start);
            if gap.start < start {
                gaps.push(Gap { end: start, ..gap });
            }
            if start + size < gap.end {
                gaps.push(Gap {
                    start: start + size,
                    ..gap
                });
            }
            let mut cursor = block.cursor(gap, start, self);
            let range = block.first..=block.last;
            for (node, item) in nodes[range.clone()].iter().zip(&mut plan.places[range]) {
                item.pos = cursor;
                if let Kind::Label(name) = &node.kind {
                    plan.symbols.insert(name.clone(), cursor.addr as i64);
                    if !cursor.is_ram() {
                        plan.banks.insert(name.clone(), cursor.origin());
                    }
                }
                cursor.addr += item.size;
            }
        }
        if let Some(error) = failed
            && plan == previous
        {
            return Err(error);
        }
        Ok(())
    }
}
