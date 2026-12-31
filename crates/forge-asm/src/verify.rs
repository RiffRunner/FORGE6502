//! Post-link checks over declared instruction boundaries. Unknown data bytes
//! are never decoded as opcodes. The report states exactly how many bytes are
//! covered and does not claim that dynamically computed jumps are safe.
use super::*;
mod selected;

/// Invariant ISA effects used repeatedly in the linker, timing and final
/// byte passes. Build from the same 256 encodings as the disassembler.
struct Effects {
    access: Access,
    writes: &'static str,
}

static EFFECTS: std::sync::LazyLock<[Effects; 256]> = std::sync::LazyLock::new(|| {
    std::array::from_fn(|byte| {
        let op = opcode(byte as u8);
        Effects {
            access: op.access(),
            writes: op.registers_written(),
        }
    })
});

pub(super) fn access(byte: u8) -> Access {
    EFFECTS[usize::from(byte)].access
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Verification {
    pub instructions: usize,
    pub code_bytes: usize,
    pub data_bytes: usize,
    pub chr_bytes: usize,
    pub automatic_undocumented: usize,
    pub explicit_undocumented: usize,
    pub vectors: [u16; 3],
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EncodingCount {
    pub byte: u8,
    pub mnemonic: String,
    pub mode: Mode,
    pub stability: Stability,
    pub explicit: usize,
    pub automatic: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Compatibility {
    pub policy: Policy,
    pub cpu: String,
    pub mapper: u16,
    pub region: String,
    pub encodings: Vec<EncodingCount>,
    pub sensitive: usize,
    pub jam: usize,
    pub warnings: Vec<String>,
}

fn invalid(msg: impl Into<String>) -> Error {
    Error {
        code: "E3110".into(),
        file: "<image>".into(),
        line: 1,
        column: 1,
        message: msg.into(),
    }
}
impl Image {
    /// Does this instruction have a write capable of changing the physical
    /// PRG bank in its executing slot? Unresolved mapper geometry or invalid
    /// instruction boundaries answer yes. Call verify on the complete image
    /// first and supply a row from that verified listing.
    pub fn may_remap(&self, line: &Line) -> bool {
        self.may_remap_indexed(line, None)
    }

    /// As may_remap, with an optional proven pre-instruction value of the
    /// index register used by this encoding. Useful in bounded loop checks.
    pub fn may_remap_indexed(&self, line: &Line, index: Option<u8>) -> bool {
        let Some(header) = self.rom.get(..16) else {
            return true;
        };
        let Some(&byte) = line.bytes.first() else {
            return true;
        };
        let nes2 = header[7] & 12 == 8;
        if &header[..4] != b"NES\x1a"
            || header[6] & 4 != 0
            || header[7] & 12 != 0 && !nes2
            || nes2 && (header[8] & 15 != 0 || header[9] != 0)
            || !line.code
            || line.chr
            || line.addr < 0x8000
            || line.bytes.len() != usize::from(opcode(byte).len)
            || line.cycles != opcode(byte).cycles
        {
            return true;
        }
        let id = u16::from(header[6] >> 4 | (header[7] & 0xf0));
        let Some(board) = mapper(id) else {
            return true;
        };
        if nes2 && !board.accepts_submapper(header[8] >> 4) {
            return true;
        }
        // The bounded ELROM, SL-5020B and VRC4a profiles assume ROM-only boards.
        // A legacy header cannot establish zero cartridge RAM. Reject
        // different board declarations even when their byte totals match.
        if matches!(id, 5 | 12 | 21)
            && (header[6] & !1 != (id as u8) << 4
                || header[7] != ((id as u8 & 0xf0) | 8)
                || id == 5 && !matches!(header[5], 16 | 32 | 64)
                || id == 12 && header[5] != 64
                || header[10] != 0
                || header[11] != 0
                || !matches!(header[12], 0 | 1 | 3)
                || header[13..16] != [0, 0, 0])
        {
            return true;
        }
        let prg = usize::from(header[4]) * 16;
        let chr = usize::from(header[5]) * 8;
        if !prg.is_power_of_two()
            || !(board.min_prg_kib..=board.max_prg_kib).contains(&prg)
            || chr == 0 && !board.supports_chr_ram
            || chr != 0 && (!chr.is_power_of_two() || chr > board.max_chr_kib)
            || self.rom.len() != 16 + (prg + chr) * 1024
        {
            return true;
        }
        let unit = board.prg_bank_kib.min(prg) * 1024;
        let count = prg * 1024 / unit;
        let at = usize::from(line.addr) & (unit - 1);
        if !board.accepts_prg(count, line.bank, line.addr as usize)
            || at + line.bytes.len() > unit
            || line.offset != 16 + line.bank * unit + at
            || self.rom[line.offset..line.offset + line.bytes.len()] != line.bytes
        {
            return true;
        }
        remap_indexed(id, count - 1, line, index).is_some()
    }

    pub fn verify(&self, cfg: &Config) -> Result<Verification, Error> {
        self.verify_layout(cfg, false, &BTreeMap::new(), &BTreeMap::new())
    }
    pub(crate) fn verify_layout(
        &self,
        cfg: &Config,
        fragment: bool,
        gates: &BTreeMap<usize, u64>,
        symbols: &BTreeMap<usize, usize>,
    ) -> Result<Verification, Error> {
        let header = cfg.header().map_err(invalid)?;
        let expected = 16 + (cfg.prg_kib + cfg.chr_kib) * 1024;
        if self.rom.len() != expected || self.rom[..16] != header {
            return Err(invalid(
                "cartridge size or header disagrees with target configuration",
            ));
        }
        let mapper = cfg.validate().map_err(invalid)?;
        let generated = self.validate_rom_tags(cfg)?;
        if !self.ram_allocations.is_empty() || !self.ram_views.is_empty() {
            self.mapped_ram(cfg, false)?;
        }
        let unit = mapper.prg_bank_kib.min(cfg.prg_kib) * 1024;
        let prg_end = 16 + cfg.prg_kib * 1024;
        let prg_count = (prg_end - 16) / unit;
        let chr_unit = mapper.chr_bank_kib * 1024;
        let chr_count = cfg.chr_kib * 1024 / chr_unit;
        let mut map = ExecutableMap::new(cfg, mapper, expected);
        let fixed = if matches!(mapper.id, 2 | 4 | 12) {
            65536 - unit
        } else {
            65536
        };
        let mut starts = [0u64; 256];
        let mut result = Verification {
            instructions: 0,
            code_bytes: 0,
            data_bytes: 0,
            chr_bytes: 0,
            automatic_undocumented: 0,
            explicit_undocumented: 0,
            vectors: [0; 3],
        };
        for l in &self.listing {
            let err = |message: &str| Error {
                code: "E3110".into(),
                file: l.file.clone(),
                line: l.line,
                column: 1,
                message: message.into(),
            };
            if l.file.len() > limits::MAX_PATH || l.file.contains('\0') || l.line == 0 {
                return Err(invalid("invalid listing source location"));
            }
            if l.bytes.is_empty() {
                return Err(err("empty listing entry"));
            }
            let end = l
                .offset
                .checked_add(l.bytes.len())
                .ok_or_else(|| err("listing offset overflow"))?;
            if l.offset < 16
                || end > expected
                || l.chr != (l.offset >= prg_end)
                || !l.chr && end > prg_end
            {
                return Err(err("listing entry outside its ROM area"));
            }
            let within = l.addr as usize & (unit - 1);
            if !l.chr
                && (!mapper.accepts_prg(prg_count, l.bank, l.addr as usize)
                    || l.offset != 16 + l.bank * unit + within
                    || l.bytes.len() > unit - within)
            {
                return Err(err(
                    "PRG mapping disagrees with listing bank or CPU address",
                ));
            }
            if l.chr
                && (l.bank >= chr_count
                    || l.addr as usize >= chr_unit
                    || l.offset != prg_end + l.bank * chr_unit + l.addr as usize)
            {
                return Err(err(
                    "CHR listing bank or address disagrees with physical offset",
                ));
            }
            if self.rom[l.offset..end] != l.bytes {
                return Err(err("ROM bytes differ from listing"));
            }
            if map.cells[l.offset..end].iter().any(|&c| c != Cell::Fill) {
                return Err(err("overlapping listing entries"));
            }
            if !l.chr {
                map.note_slot(l);
            }
            if !l.code {
                if l.cycles != 0 || l.explicit || l.local_policy.is_some() {
                    return Err(err("data must not carry instruction cycles or provenance"));
                }
                map.cells[l.offset..end].fill(Cell::Data);
                if l.chr {
                    result.chr_bytes += l.bytes.len()
                } else {
                    result.data_bytes += l.bytes.len()
                }
                continue;
            }
            let op = opcode(l.bytes[0]);
            if l.chr || op.cycles != l.cycles || op.len as usize != l.bytes.len() {
                return Err(err("invalid instruction length, cycle cost or ROM area"));
            }
            map.cells[l.offset] = Cell::Code;
            map.cells[l.offset + 1..end].fill(Cell::Operand);
            if usize::from(l.addr) >= fixed {
                let offset = usize::from(l.addr) - fixed;
                starts[offset / 64] |= 1 << (offset % 64);
            }
            check_policy(cfg, l.local_policy, op.byte, l.explicit).map_err(|m| err(&m))?;
            if !l.explicit && op.mnemonic == "NOP" && matches!(op.mode, Mode::Abs | Mode::AbsX) {
                let addr = u16::from_le_bytes([l.bytes[1], l.bytes[2]]);
                let max = if op.mode == Mode::AbsX {
                    0x1f00
                } else {
                    0x1fff
                };
                if addr > max {
                    return Err(err(
                        "automatic undocumented NOP may read observable I/O or cartridge memory",
                    ));
                }
            }
            if !op.is_official() {
                if l.explicit {
                    result.explicit_undocumented += 1
                } else {
                    result.automatic_undocumented += 1
                }
            }
            result.instructions += 1;
            result.code_bytes += l.bytes.len();
        }
        if result.code_bytes + result.data_bytes != self.prg_used
            || result.chr_bytes != self.chr_used
        {
            return Err(invalid("resource counts disagree with listing"));
        }
        // Whole fill blocks are valid regardless of which bytes have a
        // listing entry. Inspect the cell map bytewise only in mixed blocks.
        for (range, fill) in [
            (16..prg_end, self.prg_fill.unwrap_or(0xff)),
            (prg_end..expected, 0),
        ] {
            let mut at = range.start;
            for chunk in self.rom[range].chunks(64) {
                if chunk != [fill; 64] {
                    for (offset, &byte) in chunk.iter().enumerate() {
                        let i = at + offset;
                        if byte != fill && map.cells[i] == Cell::Fill {
                            return Err(invalid(format!(
                                "non-fill ROM byte outside the listing at file offset {i}"
                            )));
                        }
                    }
                }
                at += chunk.len();
            }
        }
        // All tagged line offsets have passed the ordinary listing bounds,
        // overlap and byte checks above. Exclude later instructions in each
        // verified setup sequence from ordinary control-transfer targets.
        for at in generated.interior {
            map.cells[at] = Cell::GeneratedStep;
        }
        map.generated(self, &generated.calls)?;
        result.vectors = map.check(self, fragment, gates)?;
        map.check_selected(self, cfg, fragment, gates, symbols, &starts)?;
        Ok(result)
    }

    pub fn compatibility_report(&self, cfg: &Config) -> Compatibility {
        let mut uses = BTreeMap::new();
        let mut sensitive = 0;
        let mut jam = 0;
        for l in self
            .listing
            .iter()
            .filter(|l| l.code && !l.bytes.is_empty())
        {
            let op = opcode(l.bytes[0]);
            let item = uses.entry(op.byte).or_insert_with(|| EncodingCount {
                byte: op.byte,
                mnemonic: op.mnemonic.into(),
                mode: op.mode,
                stability: op.stability,
                explicit: 0,
                automatic: 0,
            });
            if l.explicit {
                item.explicit += 1
            } else {
                item.automatic += 1
            }
            match op.stability {
                Stability::Sensitive => sensitive += 1,
                Stability::Jam => jam += 1,
                _ => {}
            }
        }
        Compatibility {
            policy: cfg.policy,
            cpu: match cfg.region.as_str() {
                "pal" => "RP2A07",
                "dendy" => "Dendy-compatible profile",
                _ => "RP2A03",
            }
            .into(),
            mapper: cfg.mapper,
            region: cfg.region.clone(),
            encodings: uses.into_values().collect(),
            sensitive,
            jam,
            warnings: self.warnings.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cell {
    Fill,
    Data,
    Code,
    GeneratedStep,
    Operand,
}

/// Can this write replace the bank at the *current* slot? None means it
/// cannot. A mask limits replacements to physically possible banks. Calls
/// come only after instruction lengths and bank ranges have been checked.
pub(crate) fn remap(mapper: u16, last: usize, line: &Line) -> Option<u64> {
    remap_indexed(mapper, last, line, None)
}

pub(crate) fn remap_indexed(
    mapper: u16,
    last: usize,
    line: &Line,
    index: Option<u8>,
) -> Option<u64> {
    remap_range(mapper, last, line, index.unwrap_or(0), index.unwrap_or(255))
}

pub(crate) fn remap_range(mapper: u16, last: usize, line: &Line, min: u8, max: u8) -> Option<u64> {
    let end = match mapper {
        // A single-bank AxROM can still select its nametable, but all
        // possible PRG bank values alias that one physical ROM.
        1 | 7 if last != 0 => 0xffff,
        2 if line.addr < 0xc000 => 0xffff,
        4 | 12 if line.addr < 0xe000 => 0x9fff,
        5 => 0x5117,
        21 if line.addr < 0xe000 => 0xafff,
        _ => return None,
    };
    let op = opcode(line.bytes[0]);
    if !matches!(access(op.byte), Access::Write | Access::ReadModifyWrite) {
        return None;
    }
    match op.mode {
        Mode::IndX | Mode::IndY => Some(u64::MAX),
        Mode::AbsX | Mode::AbsY if op.stability == Stability::Sensitive => Some(u64::MAX),
        Mode::Abs | Mode::AbsX | Mode::AbsY => {
            let operand = u16::from_le_bytes([line.bytes[1], line.bytes[2]]);
            let (base, limit) = if op.mode == Mode::Abs {
                (operand, operand)
            } else {
                // A wrap can reach only zero page, never a mapper register.
                (
                    operand.checked_add(min.into())?,
                    operand.saturating_add(max.into()),
                )
            };
            if mapper == 21 {
                // Only A2 distinguishes a mode write from a mirroring
                // write inside $9xxx. A1 and all other low bits alias.
                let start = base.max(0x9000);
                let first_mode = if start & 4 == 0 {
                    (start & !3) | 4
                } else {
                    start
                };
                let mode = first_mode <= limit.min(0x9fff);
                let changes = match line.addr {
                    ..=0x9fff => mode || base <= 0x8fff && limit >= 0x8000,
                    0xa000..=0xbfff => base <= 0xafff && limit >= 0xa000,
                    _ => mode,
                };
                return changes.then_some(u64::MAX);
            }
            if mapper == 5 {
                // Mode 3 has one 8 KiB page register per CPU window. A
                // budget need not assume that the stored value is safe.
                let page = 0x5114 + (line.addr.saturating_sub(0x8000) >> 13);
                return ((base..=limit).contains(&0x5100) || (base..=limit).contains(&page))
                    .then_some(u64::MAX);
            }
            if limit < 0x8000 || base > end {
                return None;
            }
            // Only one reachable address, an MMC3 bank-select register.
            // Changing mode swaps R6 and the second-last bank. R7 stays
            // in the $A000 slot. A previously selected R6 is unconstrained
            // when execution starts in the second-last bank.
            if matches!(mapper, 4 | 12)
                && base.max(0x8000) == limit.min(end)
                && limit.min(end) & 1 == 0
            {
                if (0xa000..0xc000).contains(&line.addr) {
                    return None;
                }
                if line.bank != last - 1 {
                    return Some((1 << line.bank) | (1 << (last - 1)));
                }
            }
            Some(u64::MAX)
        }
        _ => None,
    }
}

/// One bit per physical bank (MMC3 and MMC5 support up to 64 here).
/// A transfer inside the source CPU window keeps that bank. Outside it we
/// know the permanent slots and the mappings declared for switchable slots.
struct ExecutableMap {
    mapper: u16,
    has_prg_ram: bool,
    unit: usize,
    slot_shift: u32,
    last: usize,
    slots: [u64; 4],
    cells: Vec<Cell>,
}

impl ExecutableMap {
    /// Ordinary indirect mappings may be unknown, but a generated bank
    /// selector identifies an exact physical destination. Recheck short
    /// calls against decoded instructions after all bytes are classified.
    fn generated(&self, image: &Image, calls: &[memory::GeneratedCall]) -> Result<(), Error> {
        if calls.is_empty() {
            return Ok(());
        }
        let mut required: std::collections::BTreeSet<_> =
            calls.iter().map(|call| (call.bank, call.addr)).collect();
        for row in &image.listing {
            if row.code {
                required.remove(&(row.bank, row.addr));
                if required.is_empty() {
                    break;
                }
            }
        }
        if let Some(&(bank, address)) = required.first() {
            return Err(invalid(format!(
                "bank call selects {bank} at ${address:04X} without an instruction start"
            )));
        }
        let mut visited = vec![];
        let mut pending = vec![];
        for call in calls.iter().filter(|c| c.short) {
            if visited.is_empty() {
                visited.resize(16 + (self.last + 1) * self.unit, 0u8);
            }
            let start = 16 + call.bank * self.unit;
            let window = usize::from(call.addr) / self.unit;
            let bit = 1u8 << (window % 2);
            // Follow *both* edges at every branch independently of any
            // counter proof. Visit each physical byte once per CPU window.
            pending.push(usize::from(call.addr));
            while let Some(pc) = pending.pop() {
                let cursor = start + pc % self.unit;
                if pc / self.unit != window || self.cells[cursor] != Cell::Code {
                    return Err(invalid("short MMC3 call crosses a bank or reaches data"));
                }
                if visited[cursor] & bit != 0 {
                    continue;
                }
                visited[cursor] |= bit;
                let byte = image.rom[cursor];
                if byte == 0x60 {
                    continue;
                }
                let op = opcode(byte);
                let next = pc + usize::from(op.len);
                let word = || u16::from_le_bytes([image.rom[cursor + 1], image.rom[cursor + 2]]);
                if byte == 0x4c {
                    pending.push(usize::from(word()));
                    continue;
                }
                if op.mode == Mode::Rel {
                    pending.push(next.wrapping_add_signed(image.rom[cursor + 1] as i8 as isize));
                } else if !farcall::preserving_instruction(byte)
                    && !(op.len == 3 && farcall::ordinary_ram_store(byte, word()))
                {
                    return Err(invalid(
                        "short MMC3 call requires a selector-preserving leaf",
                    ));
                }
                pending.push(next);
            }
        }
        Ok(())
    }
    fn new(cfg: &Config, mapper: &Mapper, expected: usize) -> Self {
        let unit = mapper.prg_bank_kib.min(cfg.prg_kib) * 1024;
        debug_assert!(unit.is_power_of_two());
        Self {
            mapper: mapper.id,
            has_prg_ram: cfg.has_prg_ram(),
            unit,
            slot_shift: unit.trailing_zeros(),
            last: cfg.prg_kib * 1024 / unit - 1,
            slots: [0; 4],
            cells: vec![Cell::Fill; expected],
        }
    }
    fn slot(&self, addr: u16) -> usize {
        (addr as usize - 0x8000) >> self.slot_shift
    }
    fn note_slot(&mut self, line: &Line) {
        let slot = self.slot(line.addr);
        self.slots[slot] |= 1 << line.bank;
    }
    fn possible(&self, from: Option<(usize, u16)>, to: u16) -> u64 {
        if let Some((bank, addr)) = from
            && self.slot(addr) == self.slot(to)
        {
            return 1 << bank;
        }
        match self.mapper {
            0 | 3 => 1,
            2 if to >= 0xc000 => 1 << self.last,
            4 | 5 | 12 | 21 if to >= 0xe000 => 1 << self.last,
            5 | 21 if to >= 0xc000 => 1 << (self.last - 1),
            _ => self.slots[self.slot(to)],
        }
    }

    fn check_target(
        &self,
        from: Option<(usize, u16)>,
        to: u16,
        allow_gap: bool,
        remap: Option<u64>,
        sequential: bool,
    ) -> Result<(), String> {
        // RAM code can be installed dynamically. The PPU, controller,
        // APU and expansion ports are not executable RAM on these boards.
        // Fragment assembly still supports arbitrary numeric operands.
        if to < 0x8000 {
            if allow_gap || to < 0x2000 || (to >= 0x6000 && self.has_prg_ram) {
                return Ok(());
            }
            return Err(format!(
                "address ${to:04X} is I/O or lacks declared executable RAM"
            ));
        }
        let mut bits = if let Some(mask) = remap
            && from.is_some_and(|(_, addr)| self.slot(addr) == self.slot(to))
        {
            self.possible(None, to) & mask
        } else {
            self.possible(from, to)
        };
        let mut kind = None;
        while bits != 0 {
            let bank = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            match self.cells[16 + self.unit * bank + (to as usize & (self.unit - 1))] {
                Cell::Code => return Ok(()),
                Cell::GeneratedStep
                    if sequential
                        && from
                            .is_some_and(|(b, pc)| b == bank && self.slot(pc) == self.slot(to)) =>
                {
                    return Ok(());
                }
                Cell::GeneratedStep => kind = Some("the middle of a mapper setup sequence"),
                Cell::Fill => (),
                Cell::Data => kind = Some("data"),
                Cell::Operand => kind = Some("an instruction operand"),
            }
        }
        if allow_gap && kind.is_none() {
            return Ok(());
        }
        let kind = kind.unwrap_or("unwritten PRG");
        Err(format!(
            "address ${to:04X} targets {kind}, expected an instruction start"
        ))
    }

    fn indirect_target(&self, image: &Image, line: &Line, ptr: u16, fragment: bool) -> Option<u16> {
        // Only dereference immutable PRG in a physically known mapping.
        // Indirect jumps through RAM and switched-away slots remain dynamic.
        if ptr < 0x8000
            || !(matches!(self.mapper, 0 | 3 | 7)
                || self.slot(line.addr) == self.slot(ptr)
                || matches!(self.mapper, 2 | 21) && ptr >= 0xc000
                || matches!(self.mapper, 4 | 5 | 12) && ptr >= 0xe000)
        {
            return None;
        }
        let banks = self.possible(Some((line.bank, line.addr)), ptr);
        if banks.count_ones() != 1 {
            return None;
        }
        let bank_offset = 16 + banks.trailing_zeros() as usize * self.unit;
        let read = |addr: u16| {
            let at = bank_offset + addr as usize % self.unit;
            (!fragment || self.cells[at] != Cell::Fill).then_some(image.rom[at])
        };
        let hi = (ptr & 0xff00) | u16::from((ptr as u8).wrapping_add(1));
        Some(u16::from_le_bytes([read(ptr)?, read(hi)?]))
    }

    fn check(
        &self,
        image: &Image,
        fragment: bool,
        gates: &BTreeMap<usize, u64>,
    ) -> Result<[u16; 3], Error> {
        // The linker can also see raw vector bytes and statically resolved
        // indirect pointers, including the 6502 JMP ($xxff) page wrap.
        let guarded = |bank: usize, from: u16, to: u16| {
            gates
                .get(&usize::from(to))
                .is_some_and(|mask| self.slot(from) != self.slot(to) || mask & (1u64 << bank) != 0)
        };
        let mut vectors = [0; 3];
        let first = if matches!(self.mapper, 1 | 7) {
            0
        } else {
            self.last
        };
        for bank in first..=self.last {
            let base = 16 + (bank + 1) * self.unit - 6;
            if self.cells[base..base + 6].iter().any(|&c| c != Cell::Data) {
                return Err(invalid(format!(
                    "bank {bank} requires six vector data bytes"
                )));
            }
            for (i, v) in vectors.iter_mut().enumerate() {
                let a = base + 2 * i;
                *v = u16::from_le_bytes([image.rom[a], image.rom[a + 1]]);
                if guarded(bank, 0xfffa, *v) {
                    return Err(invalid(
                        "interrupt vectors cannot enter packed switchable routines",
                    ));
                }
                let reset_min = match self.mapper {
                    1 | 2 => 0xc000,
                    4 | 5 | 12 | 21 => 0xe000,
                    _ => 0x8000,
                };
                if self.mapper == 21 && *v < 0xc000 {
                    return Err(invalid(
                        "VRC4a vectors must enter resident PRG at $C000 or $E000",
                    ));
                }
                if self.mapper == 5 && *v < reset_min {
                    return Err(invalid(
                        "MMC5 vectors must all enter the final $E000 boot bank",
                    ));
                }
                if i == 1 && *v < reset_min {
                    return Err(invalid(format!(
                        "bank {bank} reset vector must enter the boot window at ${reset_min:04X} or above"
                    )));
                }
                self.check_target(Some((bank, 0xfffa)), *v, false, None, false)
                    .map_err(|msg| {
                        invalid(format!(
                            "bank {bank} {} vector {msg}",
                            ["NMI", "reset", "IRQ"][i]
                        ))
                    })?;
            }
        }
        // Callers also assemble fragments for disassembly, optimization and
        // CPU tests. Without either reset or a supplied vector table their
        // final fallthrough can be outside the fragment. Even these fragments
        // cannot enter an explicitly declared data or operand byte.
        for l in image.listing.iter().filter(|l| l.code) {
            let op = opcode(l.bytes[0]);
            let edge = |to: u16, desc: &str, switched: Option<u64>, sequential: bool| {
                let from = Some((l.bank, l.addr));
                self.check_target(from, to, fragment, switched, sequential)
                    .map_err(|msg| Error {
                        code: "E3111".into(),
                        file: l.file.clone(),
                        line: l.line,
                        column: 1,
                        message: format!(
                            "{} {desc} from bank {} ${:04X} {msg}",
                            op.mnemonic, l.bank, l.addr
                        ),
                    })
            };
            let next = l.addr.wrapping_add(u16::from(op.len));
            if op.mode == Mode::Rel {
                edge(
                    next.wrapping_add_signed(l.bytes[1] as i8 as i16),
                    "branch",
                    None,
                    false,
                )?;
            }
            if matches!(op.byte, 0x20 | 0x4c) {
                edge(
                    u16::from_le_bytes([l.bytes[1], l.bytes[2]]),
                    "destination",
                    None,
                    false,
                )?;
            }
            if op.byte == 0x6c
                && let Some(to) = self.indirect_target(
                    image,
                    l,
                    u16::from_le_bytes([l.bytes[1], l.bytes[2]]),
                    fragment,
                )
            {
                if guarded(l.bank, l.addr, to) {
                    return Err(Error {
                        code: "E3111".into(),
                        file: l.file.clone(),
                        line: l.line,
                        column: 1,
                        message:
                            "indirect JMP through ROM enters packed switchable code. Use .farcall"
                                .into(),
                    });
                }
                edge(to, "ROM pointer", None, false)?;
            }
            if op.mnemonic == "BRK" {
                // BRK pushes PC+2. The signature is data, but a normal RTI
                // can resume execution immediately after that single byte.
                edge(l.addr.wrapping_add(2), "RTI continuation", None, false)?;
            }
            if !matches!(op.mnemonic, "JAM" | "BRK" | "RTS" | "RTI" | "JMP") {
                let switched = remap(self.mapper, self.last, l);
                edge(next, "fallthrough", switched, true)?;
            }
        }
        Ok(vectors)
    }
}
