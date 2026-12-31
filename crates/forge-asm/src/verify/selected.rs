//! Re-decode PRG instructions in physical PC order. The bytes give
//! the mapper writes and the transfer addresses. Optional linker provenance
//! adds an expected physical bank for symbolic references. Nothing here
//! assumes reset-time register values or a particular power-up PRG bank.
use super::*;
mod serial;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct State {
    regs: RegisterFacts,
    banks: Banks,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Banks {
    // Discrete PRG latch or paired low-window registers. All supported profiles
    // expose at most 64 banks. Keep each pending state compact.
    r6: Option<u8>,
    r7: Option<u8>,
    select: KnownBits,
    serial: serial::Serial,
}

impl Banks {
    fn window(&self, map: &ExecutableMap, addr: u16) -> Option<usize> {
        let last = map.last;
        let r6 = self.r6.map(usize::from);
        match (map.mapper, addr) {
            (_, ..=0x7fff) => None,
            (1, _) => self.serial.window(last, addr),
            (7, _) | (2, 0x8000..=0xbfff) | (5 | 21, 0x8000..=0x9fff) => r6,
            (4 | 5 | 12 | 21, 0xa000..=0xbfff) => self.r7.map(usize::from),
            (5 | 21, 0xc000..=0xdfff) => Some(last - 1),
            (4 | 12, 0x8000..=0xdfff) => {
                if r6 == Some(last - 1) {
                    return r6;
                }
                let inverted = self.select.masked(0x40)? != 0;
                if (addr < 0xa000) == inverted {
                    Some(last - 1)
                } else {
                    r6
                }
            }
            _ => Some(last),
        }
    }

    fn write_mmc3(&mut self, port: u16, value: KnownBits, mask: usize) {
        if port >= 0xa000 {
            return;
        }
        if port & 1 == 0 {
            self.select = value;
        } else {
            let bank = value.masked((mask & 63) as u8);
            match self.select.masked(7) {
                Some(6) => self.r6 = bank,
                Some(7) => self.r7 = bank,
                Some(_) => (),
                None => {
                    self.r6 = None;
                    self.r7 = None;
                }
            }
        }
    }

    fn write_discrete(
        value: KnownBits,
        visible: Option<u8>,
        mask: usize,
        wiring: u8,
    ) -> Option<u8> {
        let mask = mask as u8;
        let wanted = value.masked(mask);
        if wanted == Some(0) || wiring == 1 {
            return wanted;
        }
        let latched = value.masked(mask & visible?)?;
        // With unspecified wiring only retain a result that works in
        // both cases. The ROM byte must come from the PREVIOUS mapping.
        (wiring == 2 || Some(latched) == wanted).then_some(latched)
    }
}

impl State {
    fn join(&mut self, other: Self) {
        self.regs.join(other.regs);
        self.banks.serial.join(other.banks.serial);
        self.banks.select.join(other.banks.select);
        if self.banks.r6 != other.banks.r6 {
            self.banks.r6 = None;
        }
        if self.banks.r7 != other.banks.r7 {
            self.banks.r7 = None;
        }
    }

    fn store_value(&self, op: &Opcode) -> KnownBits {
        match op.mnemonic {
            "STA" => self.regs.a,
            "STX" => self.regs.x,
            "STY" => self.regs.y,
            "SAX" => self.regs.a.and(self.regs.x),
            _ => KnownBits::default(),
        }
    }

    fn rmw_value(op: &Opcode, old: u8) -> KnownBits {
        let variable_carry = |value, bit| {
            let mut result = KnownBits::exact(value);
            result.join(KnownBits::exact(value | bit));
            result
        };
        match op.mnemonic {
            "INC" | "ISC" => KnownBits::exact(old.wrapping_add(1)),
            "DEC" | "DCP" => KnownBits::exact(old.wrapping_sub(1)),
            "ASL" | "SLO" => KnownBits::exact(old << 1),
            "LSR" | "SRE" => KnownBits::exact(old >> 1),
            "ROL" | "RLA" => variable_carry(old << 1, 1),
            "ROR" | "RRA" => variable_carry(old >> 1, 0x80),
            _ => KnownBits::default(),
        }
    }
}

/// Keep the earliest branch inline. Short skips need no allocation and
/// instructions before the next target never touch the ordered map.
#[derive(Default)]
struct Forward {
    first: Option<(u16, State)>,
    later: BTreeMap<u16, State>,
}

#[test]
fn pending_edges_match_ordered_reference_with_aliases_and_missing_targets() {
    let mut queue = Forward::default();
    let mut reference = BTreeMap::<u16, State>::new();
    let mut seed = 0x6502_2a03u32;
    for pc in 0xe000u16..0xff00 {
        // Leave holes in the scan and schedule repeated targets in both
        // orders. Reaching an unwritten address matters for fragments.
        if !pc.is_multiple_of(7) {
            reference.retain(|&addr, _| addr >= pc);
            assert_eq!(queue.take(pc), reference.remove(&pc));
        }
        for _ in 0..3 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let dest = pc + 1 + ((seed >> 25) as u16);
            let mut value = State::default();
            value.regs.a = KnownBits::exact((seed >> 8) as u8);
            value.banks.r6 = Some((seed as u8) & 63);
            queue.push(dest, value);
            reference
                .entry(dest)
                .and_modify(|old| old.join(value))
                .or_insert(value);
        }
    }
    for (pc, state) in reference {
        assert_eq!(queue.take(pc), Some(state));
    }
    assert!(queue.first.is_none() && queue.later.is_empty());
}

impl Forward {
    fn push(&mut self, pc: u16, state: State) {
        let Some(first) = &mut self.first else {
            self.first = Some((pc, state));
            return;
        };
        if pc == first.0 {
            first.1.join(state);
        } else if pc < first.0 {
            self.later.insert(first.0, first.1);
            *first = (pc, state);
        } else {
            self.later
                .entry(pc)
                .and_modify(|old| old.join(state))
                .or_insert(state);
        }
    }

    fn take(&mut self, pc: u16) -> Option<State> {
        // Fragment assembly permits a target outside emitted code.
        while let Some((at, state)) = self.first
            && at <= pc
        {
            self.first = self.later.pop_first();
            if at == pc {
                return Some(state);
            }
        }
        None
    }
}

struct Readback<'a> {
    base: usize,
    origin: usize,
    effects: &'static [Effects; 256],
    map: &'a ExecutableMap,
    image: &'a Image,
    wiring: u8,
    fragment: bool,
    resident_entries: Option<Box<[u64; 512]>>,
    gates: &'a BTreeMap<usize, u64>,
    symbols: &'a BTreeMap<usize, usize>,
}

impl Readback<'_> {
    fn in_window(&self, addr: u16) -> bool {
        usize::from(addr).wrapping_sub(self.base) < self.map.unit
    }

    fn active_bank(&self, banks: &Banks, addr: u16) -> Option<usize> {
        if matches!(self.map.mapper, 1 | 5 | 21) && self.in_window(addr) {
            Some(self.origin)
        } else {
            banks.window(self.map, addr)
        }
    }

    fn rom_byte(&self, banks: &Banks, addr: u16) -> Option<u8> {
        let bank = self.active_bank(banks, addr)?;
        let at = 16 + self.map.unit * bank + (usize::from(addr) & (self.map.unit - 1));
        (!self.fragment || self.map.cells[at] != Cell::Fill).then_some(self.image.rom[at])
    }

    fn discrete_bank(&self, state: &State, port: u16, op: &Opcode) -> Option<u8> {
        let mut visible = self.rom_byte(&state.banks, port);
        let value = if self.effects[usize::from(op.byte)].access == Access::ReadModifyWrite {
            // The first write repeats the old ROM value, which therefore
            // latches identically with or without AND-type conflicts. Read
            // the visible mask again after that switch, before write two.
            let old = visible?;
            let switched = Banks {
                r6: Some(old & self.map.last as u8),
                ..Banks::default()
            };
            visible = self.rom_byte(&switched, port);
            State::rmw_value(op, old)
        } else {
            state.store_value(op)
        };
        Banks::write_discrete(value, visible, self.map.last, self.wiring)
    }

    fn write_serial(&self, state: &mut State, port: u16, op: &Opcode) {
        if self.effects[usize::from(op.byte)].access == Access::ReadModifyWrite {
            if let Some(old) = self.rom_byte(&state.banks, port) {
                state.banks.serial.write(port, KnownBits::exact(old));
                state.banks.serial.consecutive(State::rmw_value(op, old));
            } else {
                state.banks.serial = serial::Serial::default();
            }
        } else {
            state.banks.serial.write(port, state.store_value(op));
        }
    }

    /// VRC4a uses CPU A1 and A2 for the two port bits. A0 and A3..A11
    /// are aliases, including the second copy of the mode register. Keep
    /// both upper slots resident. The two PRG latches need no selector.
    fn write_vrc4a(
        &self,
        state: &mut State,
        op: &Opcode,
        arg: u16,
        effective: Option<u16>,
    ) -> Result<(), String> {
        let indexed = matches!(op.mode, Mode::AbsX | Mode::AbsY);
        if op.stability == Stability::Sensitive
            || matches!(op.mode, Mode::IndX | Mode::IndY)
            || effective.is_none() && indexed && (0x5f01..=0xafff).contains(&arg)
        {
            return Err("unresolved write may reach VRC4a PRG controls or absent RAM. Use direct or bounded indexed storage".into());
        }
        if let Some(0x6000..=0x7fff) = effective {
            return Err("the VRC4a profile has no external cartridge RAM".into());
        }
        if self.effects[usize::from(op.byte)].access == Access::ReadModifyWrite
            && (effective.is_some_and(|a| a >= 0x8000)
                || effective.is_none() && indexed && arg >= 0xb000)
        {
            return Err(
                "read-modify-write can write two values to a VRC4a register. Use a single store"
                    .into(),
            );
        }
        let Some(port @ 0x8000..=0xafff) = effective else {
            return Ok(());
        };
        let value = state.store_value(op);
        match port >> 12 {
            8 | 10 => {
                if self.base < 0xc000 {
                    return Err(
                        "write VRC4a PRG latches from resident code at $C000 or $E000".into(),
                    );
                }
                let bank = value.masked(self.map.last as u8);
                if port < 0x9000 {
                    state.banks.r6 = bank;
                } else {
                    state.banks.r7 = bank;
                }
            }
            9 if port & 4 != 0 && value.masked(3) != Some(0) => {
                return Err(format!(
                    "VRC4a mode ${port:04X} requires PRG swap and cartridge RAM disabled. Write zero to $9004"
                ));
            }
            _ => (),
        }
        Ok(())
    }

    /// The ELROM profile fixes both program windows above $BFFF by
    /// convention. Across unknown calls no low-slot bank is presumed.
    /// An unconstrained write must never bypass a resident-bank check.
    fn write_mmc5(
        &self,
        state: &mut State,
        op: &Opcode,
        arg: u16,
        effective: Option<u16>,
    ) -> Result<(), String> {
        if op.stability == Stability::Sensitive
            || matches!(op.mode, Mode::IndX | Mode::IndY)
            || effective.is_none()
                && matches!(op.mode, Mode::AbsX | Mode::AbsY)
                && ((0x5001..=0x5117).contains(&arg) || (0x5f01..=0x7fff).contains(&arg))
        {
            return Err("unresolved write can reach an MMC5 control register or absent cartridge RAM. Use direct or bounded indexed storage".into());
        }
        let Some(port) = effective else { return Ok(()) };
        if (0x6000..0x8000).contains(&port) {
            return Err("no external cartridge RAM on the MMC5 ELROM profile".into());
        }
        if !matches!(port, 0x5100 | 0x5101 | 0x5114..=0x5117) {
            return Ok(());
        }
        if self.base != 0xe000 || self.effects[usize::from(op.byte)].access != Access::Write {
            return Err(
                "use a single store in the final $E000 bank for MMC5 mode and PRG registers".into(),
            );
        }
        let value = state.store_value(op);
        let last = self.map.last as u8;
        match port {
            0x5100 | 0x5101 if value.masked(3) != Some(3) => {
                return Err(format!("MMC5 requires mode 3 at ${port:04X}"));
            }
            0x5114 | 0x5115 => {
                if value.masked(0x80) != Some(0x80) {
                    return Err(format!(
                        "MMC5 ROM selection at ${port:04X} requires bit 7 set"
                    ));
                }
                let slot = if port == 0x5114 {
                    &mut state.banks.r6
                } else {
                    &mut state.banks.r7
                };
                *slot = value.masked(last);
            }
            0x5116 if value.masked(0x80 | last) != Some(0x80 | (last - 1)) => {
                return Err(format!(
                    "MMC5 ${port:04X} must select penultimate ROM page ${:02X}",
                    0x80 | (last - 1)
                ));
            }
            0x5117 if value.masked(last) != Some(last) => {
                return Err("MMC5 $5117 must keep the final ROM page resident. Use $FF".into());
            }
            _ => (),
        }
        Ok(())
    }

    fn fetch(&self, selected: Option<usize>, next: u16) -> Result<bool, String> {
        let Some(bank) = selected else {
            return Ok(false);
        };
        let stayed = bank == self.origin && self.in_window(next);
        self.map
            .check_target(Some((bank, next)), next, self.fragment, None, stayed)
            .map_err(|e| format!("selected bank {bank} at {e}"))?;
        // The next source-bank row cannot inherit state through a switch.
        Ok(stayed)
    }

    fn transfer(&self, state: &State, dest: u16, indirect: bool) -> Result<(), String> {
        // Ordinary direct edges to the executing window or to RAM have
        // already been checked under this exact physical mapping.
        if !indirect && (dest < 0x8000 || self.in_window(dest)) {
            return Ok(());
        }
        let bank = self.active_bank(&state.banks, dest);
        if indirect
            && self
                .gates
                .get(&usize::from(dest))
                .is_some_and(|mask| bank.is_none_or(|b| mask & (1u64 << b) != 0))
        {
            return Err("indirect JMP enters packed switchable code. Use .farcall".into());
        }
        // Pin the candidate mask to this exact physical slot. Ordinary
        // control checks can only ask whether *some* bank could work.
        if let Some(bank) = bank {
            self.map
                .check_target(Some((bank, dest)), dest, self.fragment, None, false)
                .map_err(|e| format!("selected bank {bank} at {e}"))
        } else if indirect {
            self.map
                .check_target(None, dest, self.fragment, None, false)
        } else {
            Ok(())
        }
    }

    // Return whether execution may fall through. Queue only forward
    // intra-window edges so verification visits every instruction once.
    fn step(
        &self,
        state: &mut State,
        pc: u16,
        bytes: &[u8],
        pending: &mut Forward,
    ) -> Result<bool, String> {
        if self.map.mapper == 7 {
            state.banks.r6 = Some(self.origin as u8);
        }
        let op = opcode(bytes[0]);
        let effects = &self.effects[usize::from(bytes[0])];
        let lo = bytes.get(1).copied().unwrap_or(0);
        let arg = u16::from_le_bytes([lo, bytes.get(2).copied().unwrap_or(0)]);
        let effective = match op.mode {
            Mode::Abs | Mode::Ind => Some(arg),
            Mode::AbsX => state
                .regs
                .x
                .masked(0xff)
                .map(|x| arg.wrapping_add(x.into())),
            Mode::AbsY => state
                .regs
                .y
                .masked(0xff)
                .map(|y| arg.wrapping_add(y.into())),
            Mode::Rel => Some(pc.wrapping_add(2).wrapping_add_signed(lo as i8 as i16)),
            _ => None,
        };
        // A nonconstant index cannot change the mapped bank when its
        // entire 256-byte range stays in the same physical window.
        let symbolic = effective.or_else(|| {
            (matches!(op.mode, Mode::AbsX | Mode::AbsY)
                && (usize::from(arg) & (self.map.unit - 1)) <= self.map.unit - 256)
                .then_some(arg)
        });
        if let Some(address) = symbolic
            && let Some(selected) = self.active_bank(&state.banks, address)
            && let Some(&intended) = self
                .symbols
                .get(&(16 + self.origin * self.map.unit + usize::from(pc) - self.base))
            && selected != intended
        {
            return Err(format!(
                "selected bank {selected} at ${address:04X}, symbolic operand requires bank {intended}"
            ));
        }
        match effects.access {
            Access::Control | Access::Halt => {
                if op.mode == Mode::Rel || matches!(op.byte, 0x20 | 0x4c) {
                    if let Some(dest) = effective {
                        self.transfer(state, dest, false)?;
                        if op.byte != 0x20 && dest > pc && self.in_window(dest) {
                            pending.push(dest, *state);
                            // Includes the +3 skip over a relaxed branch's
                            // JMP. Its not-taken path keeps the mapping.
                            return Ok(op.mode == Mode::Rel);
                        }
                    }
                } else if op.mode == Mode::Ind {
                    // NMOS indirect JMP obtains the high byte in the same
                    // page, even for a pointer ending in $FF.
                    let high = (arg & 0xff00) | u16::from(lo.wrapping_add(1));
                    if let (Some(a), Some(b)) = (
                        self.rom_byte(&state.banks, arg),
                        self.rom_byte(&state.banks, high),
                    ) {
                        self.transfer(state, u16::from_le_bytes([a, b]), true)?;
                    }
                }
                // A returned callee or another trip through a backward
                // branch may change both registers and mapper state.
                *state = State::default();
                return Ok(op.byte == 0x20 || op.mode == Mode::Rel);
            }
            Access::Write | Access::ReadModifyWrite => {
                if self.map.mapper == 5 {
                    self.write_mmc5(state, op, arg, effective)?;
                } else if self.map.mapper == 21 {
                    self.write_vrc4a(state, op, arg, effective)?;
                } else if op.stability == Stability::Sensitive
                    || matches!(op.mode, Mode::IndX | Mode::IndY)
                    || effective.is_none()
                        && matches!(op.mode, Mode::AbsX | Mode::AbsY)
                        && arg >= 0x7f01
                {
                    state.banks = Banks::default();
                    if matches!(self.map.mapper, 1 | 7) {
                        return Ok(false);
                    }
                } else if let Some(port @ 0x8000..=0xffff) = effective {
                    let next = pc.wrapping_add(u16::from(op.len));
                    if matches!(self.map.mapper, 4 | 12) {
                        let value = state.store_value(op);
                        state.banks.write_mmc3(port, value, self.map.last);
                    } else if self.map.mapper == 1 {
                        self.write_serial(state, port, op);
                        // Use the post-write mapping, even if this slot
                        // supplied the instruction just decoded.
                        if !self.fetch(state.banks.window(self.map, next), next)? {
                            return Ok(false);
                        }
                    } else {
                        let selected = self.discrete_bank(state, port, op);
                        if self.map.mapper == 7 && !self.fetch(selected.map(usize::from), next)? {
                            return Ok(false);
                        }
                        state.banks.r6 = selected;
                    }
                }
            }
            _ => (),
        }
        if !effects.writes.is_empty() {
            state.regs.apply_writes(*op, lo, effects.writes);
        }
        Ok(true)
    }
}

impl ExecutableMap {
    /// A mode-store proof cannot use facts from an adjacent instruction
    /// when another entry bypasses it. The main scan already joins forward
    /// local branches. Start the other known entry points with unknown
    /// facts, conservatively sharing those entry bits between CPU aliases.
    fn resident_entries(&self, image: &Image) -> Box<[u64; 512]> {
        let mut bits = Box::new([0u64; 512]);
        let mut forget = |addr: u16| {
            if addr >= 0x8000 {
                let i = usize::from(addr) - 0x8000;
                bits[i / 64] |= 1 << (i % 64);
            }
        };
        let end = 16 + (self.last + 1) * self.unit;
        for &pair in image.rom[end - 6..end].as_chunks::<2>().0 {
            forget(u16::from_le_bytes(pair));
        }
        for line in image.listing.iter().filter(|l| l.code) {
            let pc = line.addr;
            let op = opcode(line.bytes[0]);
            let target = match op.byte {
                0x20 | 0x4c => u16::from_le_bytes([line.bytes[1], line.bytes[2]]),
                0x6c => {
                    // A selected low-ROM pointer can be read in several
                    // physical banks. Include each possible destination.
                    // RAM pointers are outside this local static analysis.
                    let ptr = u16::from_le_bytes([line.bytes[1], line.bytes[2]]);
                    let banks = match ptr {
                        ..=0x7fff => continue,
                        0x8000..=0xbfff => 0..=self.last,
                        0xc000..=0xdfff => self.last - 1..=self.last - 1,
                        _ => self.last..=self.last,
                    };
                    let lo = usize::from(ptr) & (self.unit - 1);
                    let hi = (lo & !255) | ((lo + 1) & 255);
                    for bank in banks {
                        let data = 16 + bank * self.unit;
                        forget(u16::from_le_bytes([
                            image.rom[data + lo],
                            image.rom[data + hi],
                        ]));
                    }
                    continue;
                }
                _ if op.mode == Mode::Rel => pc
                    .wrapping_add(2)
                    .wrapping_add_signed(line.bytes[1] as i8 as i16),
                _ => continue,
            };
            if op.byte == 0x20 || target <= pc || self.slot(pc) != self.slot(target) {
                forget(target);
            }
        }
        bits
    }

    pub(super) fn check_selected(
        &self,
        image: &Image,
        cfg: &Config,
        fragment: bool,
        gates: &BTreeMap<usize, u64>,
        symbols: &BTreeMap<usize, usize>,
        starts: &[u64; 256],
    ) -> Result<(), Error> {
        if !(matches!(self.mapper, 1 | 2 | 4 | 5 | 12 | 21) || self.mapper == 7 && self.last > 0) {
            return Ok(());
        }
        let mut check = Readback {
            base: 65536 - self.unit,
            origin: self.last,
            effects: &EFFECTS,
            map: self,
            image,
            wiring: cfg.submapper,
            fragment,
            resident_entries: matches!(self.mapper, 5 | 21).then(|| self.resident_entries(image)),
            gates,
            symbols,
        };
        if matches!(self.mapper, 1 | 5 | 21) {
            // Keep aliases distinct by physical bank and CPU window.
            // MMC1 has two windows. ELROM and VRC4a have two low
            // windows and two resident ones in the supported profiles.
            let slots = 0x8000 / self.unit;
            let words = self.unit / 64;
            let mut windows = vec![0u64; words * slots * (self.last + 1)];
            for row in image.listing.iter().filter(|row| row.code) {
                let offset = usize::from(row.addr) & (self.unit - 1);
                let index = (slots * row.bank + self.slot(row.addr)) * words;
                windows[index + offset / 64] |= 1 << (offset % 64);
            }
            for (index, bits) in windows.chunks_exact(words).enumerate() {
                check.origin = index / slots;
                check.base = 0x8000 + index % slots * self.unit;
                check.scan(bits)?;
            }
            return Ok(());
        }
        if self.mapper != 7 {
            // The fixed slot is 16 KiB on UxROM and 8 KiB on MMC3. The
            // same physical bank can have aliases in other CPU slots.
            return check.scan(&starts[..self.unit / 64]);
        }
        // Each physical 32 KiB AxROM bank has exactly one CPU window.
        for bank in 0..=self.last {
            check.origin = bank;
            let mut bits = [0u64; 512];
            let begin = 16 + bank * self.unit;
            for (at, cell) in self.cells[begin..begin + self.unit].iter().enumerate() {
                if matches!(cell, Cell::Code | Cell::GeneratedStep) {
                    bits[at / 64] |= 1 << (at % 64);
                }
            }
            check.scan(&bits)?;
        }
        Ok(())
    }
}

impl Readback<'_> {
    fn scan(&self, starts: &[u64]) -> Result<(), Error> {
        // Source order and the displayed mnemonic do not determine execution.
        let base = self.base;
        let mut state = State::default();
        let mut next = None;
        let mut pending = Forward::default();
        let fixed = 16 + self.origin * self.map.unit;
        let image = self.image;
        for (word, mut bits) in starts.iter().copied().enumerate() {
            while bits != 0 {
                let offset = word * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let pc = (base + offset) as u16;
                let arriving = pending.take(pc);
                let slot = usize::from(pc) - 0x8000;
                if self
                    .resident_entries
                    .as_ref()
                    .is_some_and(|bits| bits[slot / 64] & (1 << (slot % 64)) != 0)
                {
                    state = State::default();
                } else if next != Some(offset) {
                    state = arriving.unwrap_or_default();
                } else if let Some(branch) = arriving {
                    state.join(branch);
                }
                let byte = image.rom[fixed + offset];
                let end = offset + usize::from(opcode(byte).len);
                let bytes = &image.rom[fixed + offset..fixed + end];
                match self.step(&mut state, pc, bytes, &mut pending) {
                    Ok(fallthrough) => next = fallthrough.then_some(end),
                    Err(msg) => {
                        let Some(line) = image.listing.iter().find(|r| r.offset == fixed + offset)
                        else {
                            return Err(invalid("missing mapped PRG source row"));
                        };
                        return Err(Error {
                            code: "E3111".into(),
                            file: line.file.clone(),
                            line: line.line,
                            column: 1,
                            message: format!("{} at ${pc:04X}: {msg}", opcode(byte).mnemonic),
                        });
                    }
                }
            }
        }
        Ok(())
    }
}
