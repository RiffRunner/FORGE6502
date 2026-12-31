//! A recovered program can claim generated code using untrusted map tags.
//! Re-establish the exact mapper templates and physical targets. A code tag
//! alone is never evidence that the instruction sequence is safe to replay.
use super::*;

pub(crate) struct GeneratedCall {
    pub bank: usize,
    pub addr: u16,
    pub short: bool,
}

#[derive(Default)]
pub(crate) struct GeneratedLayout {
    pub calls: Vec<GeneratedCall>,
    /// Subsequent instruction starts require the preceding setup. Only a
    /// sequential edge from within the template may reach one of them.
    pub interior: Vec<usize>,
}

struct Checked<'a> {
    board: u16,
    last: usize,
    unit: usize,
    prg: &'a [u8],
    bootstrap: [u8; 16],
    conflict: Option<u16>,
    ux_write: Option<u16>,
    // One bit per zero-page byte used as a bank shadow.
    // The independently selected windows cannot share a shadow.
    window_shadows: [[u64; 4]; 2],
    layout: GeneratedLayout,
}

impl Checked<'_> {
    fn boot(&mut self, row: &Line) -> Result<(), Error> {
        let err = || invalid("invalid mapper reset bootstrap or vector layout");
        if !matches!(self.board, 1 | 7)
            || self.last == 0
            || row.bank > self.last
            || row.bank >= self.bootstrap.len()
        {
            return Err(err());
        }
        let vectors = (row.bank + 1) * self.unit - 6;
        let mask = if row.bank == self.last {
            if !row.code
                || row.addr != 0xfff5
                || row.bytes != [0x4c, self.prg[vectors + 2], self.prg[vectors + 3]]
            {
                return Err(err());
            }
            32
        } else {
            let table = [0xf6, 0xff, 0xf0, 0xff, 0xf6, 0xff];
            if self.prg[vectors..vectors + 6] != table {
                return Err(err());
            }
            let select = if self.board == 1 {
                0x80
            } else {
                self.last as u8
            };
            match (row.addr, row.code, row.bytes.as_slice()) {
                (0xfff0, true, [0xa9, n]) if *n == select => 1,
                (0xfff2, true, [0x8d, 0xf5, 0xff]) => 2,
                (0xfff5, false, [0xff]) => 4,
                (0xfff6, true, [0x40]) => 8,
                // The exported memory map gives vectors their own class.
                (0xfffa, false, v) if v == table => 16,
                _ => return Err(err()),
            }
        };
        if self.bootstrap[row.bank] & mask != 0 {
            return Err(err());
        }
        self.bootstrap[row.bank] |= mask;
        if row.addr == 0xfff2 {
            self.layout.interior.push(row.offset);
        }
        Ok(())
    }

    fn selector(&mut self, rows: &[Line], chr_kib: usize) -> Result<(), Error> {
        let err = || invalid("invalid discrete mapper selector or conflict byte");
        let (width, count) = match self.board {
            2 => (3, self.last + 1),
            3 => (2, chr_kib / 8),
            _ => return Err(err()),
        };
        for sequence in rows.chunks(width) {
            let load = &sequence[0];
            let [0xa9, bank] = load.bytes.as_slice() else {
                return Err(err());
            };
            if sequence.len() != width
                || !load.code
                || load.addr < 0x8000
                || load.bank != self.last
                || *bank as usize >= count
                || self.board == 2 && load.addr < 0xc000
            {
                return Err(err());
            }
            let [lo, hi] = load.addr.checked_add(1).ok_or_else(err)?.to_le_bytes();
            for (i, line) in sequence.iter().enumerate().skip(1) {
                let step = i * 2;
                if !line.code
                    || line.bank != load.bank
                    || line.local_policy != load.local_policy
                    || usize::from(line.addr) != usize::from(load.addr) + step
                    || load.offset.checked_add(step) != Some(line.offset)
                    || if i + 1 == width {
                        line.bytes != [0x8d, lo, hi]
                    } else {
                        !matches!(line.bytes.as_slice(), [0x85, _])
                    }
                {
                    return Err(err());
                }
                self.layout.interior.push(line.offset);
            }
        }
        Ok(())
    }

    fn trampoline(&mut self, mut lines: &[Line]) -> Result<(), Error> {
        let err = || invalid("invalid bank-call code, source window or mapper configuration");
        while let Some(row) = lines.first() {
            let fixed = if matches!(self.board, 4 | 12 | 21) {
                0xe000
            } else {
                0xc000
            };
            if row.bank != self.last || row.addr < fixed {
                return Err(err());
            }
            let start = self.last * self.unit + usize::from(row.addr) % self.unit;
            let code = self
                .prg
                .get(start..)
                .filter(|v| v.len() >= 19)
                .ok_or_else(err)?;
            let (bank_at, call_at) = match self.board {
                1 if code.len() >= 51 => (4, 26),
                2 | 21 => (4, 10),
                4 | 12 => (9, 15),
                _ => return Err(err()),
            };
            let addr = u16::from_le_bytes([code[call_at + 1], code[call_at + 2]]);
            let bank = code[bank_at];
            if usize::from(bank) > self.last {
                return Err(err());
            }
            let paired = matches!(self.board, 4 | 12);
            let short = paired && code[18] == 0x68;
            let mode = if paired { code[4] & 0x80 } else { 0 };
            let ux = u16::from_le_bytes([code[8], code[9]]);
            if self.board == 2 && self.ux_write.replace(ux).is_some_and(|prior| prior != ux) {
                return Err(err());
            }
            let expected = farcall::emit(self.board, addr, bank, code[1], mode, ux, short)
                .map_err(|_| err())?;
            if !code.starts_with(&expected) {
                return Err(err());
            }
            if matches!(self.board, 12 | 21) {
                let slot = usize::from(addr >= 0xa000);
                let word = usize::from(code[1] / 64);
                let bit = 1u64 << (code[1] % 64);
                if self.window_shadows[slot ^ 1][word] & bit != 0 {
                    return Err(invalid(
                        ".farcall requires separate zero-page shadows for $8000 and $A000",
                    ));
                }
                self.window_shadows[slot][word] |= bit;
            }
            let mut cursor = 0;
            while cursor < expected.len() {
                let Some((line, remaining)) = lines.split_first() else {
                    return Err(err());
                };
                let next = cursor + usize::from(opcode(expected[cursor]).len);
                if !line.code
                    || line.bank != self.last
                    || usize::from(line.addr) != usize::from(row.addr) + cursor
                    || line.offset != 16 + start + cursor
                    || expected.get(cursor..next) != Some(line.bytes.as_slice())
                {
                    return Err(err());
                }
                if cursor != 0 {
                    self.layout.interior.push(line.offset);
                }
                lines = remaining;
                cursor = next;
            }
            self.layout.calls.push(GeneratedCall {
                bank: bank.into(),
                addr,
                short,
            });
        }
        Ok(())
    }
}

impl Image {
    // Board and header validation must precede allocation and slice checks.
    pub(crate) fn validate_rom_tags(&self, cfg: &Config) -> Result<GeneratedLayout, Error> {
        use SegmentKind::*;
        if self.rom_allocations.is_empty() {
            return Ok(GeneratedLayout::default());
        }
        let mapper = cfg.validate().map_err(|e| invalid(&e))?;
        let unit = mapper.prg_bank_kib.min(cfg.prg_kib) * 1024;
        let prg = self
            .rom
            .get(16..16 + cfg.prg_kib * 1024)
            .ok_or_else(|| invalid("missing PRG geometry"))?;
        let mut state = Checked {
            board: mapper.id,
            last: prg.len() / unit - 1,
            unit,
            prg,
            bootstrap: [0; 16],
            conflict: None,
            ux_write: None,
            window_shadows: [[0; 4]; 2],
            layout: GeneratedLayout::default(),
        };
        let mut end = 0;
        for mark in &self.rom_allocations {
            if mark.first < end || mark.end <= mark.first || mark.end > self.listing.len() {
                return Err(invalid("invalid ROM allocation row span"));
            }
            end = mark.end;
            let rows = &self.listing[mark.first..end];
            if matches!(mark.kind, Reservation | Alignment) {
                if rows.iter().any(|r| r.code) {
                    return Err(invalid("data metadata used for instructions"));
                }
                continue;
            }
            if rows
                .iter()
                .any(|r| r.chr || r.explicit || (mark.kind != Selector && r.local_policy.is_some()))
            {
                return Err(invalid(
                    "generated mapper entries cannot be CHR or carry source opcode overrides",
                ));
            }
            match mark.kind {
                Bootstrap => {
                    for row in rows {
                        state.boot(row)?;
                    }
                }
                Trampoline => state.trampoline(rows)?,
                Selector => state.selector(rows, cfg.chr_kib)?,
                Conflict if state.board == 2 && rows.len() == 1 => {
                    let row = &rows[0];
                    if row.bank != state.last
                        || row.code
                        || row.bytes != [0xff]
                        || !(0xc000..0xfffa).contains(&row.addr)
                        || state.conflict.replace(row.addr).is_some()
                    {
                        return Err(invalid(
                            "expected one conflict-safe $FF byte in the last UxROM bank",
                        ));
                    }
                }
                _ => return Err(invalid("ROM metadata contradicts linked storage")),
            }
        }
        if state.conflict != state.ux_write {
            return Err(invalid("UxROM calls do not target the conflict byte"));
        }
        if matches!(state.board, 1 | 7)
            && state.bootstrap.contains(&32) != state.bootstrap.iter().any(|b| b & 15 == 15)
            || state
                .bootstrap
                .iter()
                .any(|b| !matches!(b, 0 | 15 | 31 | 32))
        {
            return Err(invalid("incomplete mapper bootstrap"));
        }
        Ok(state.layout)
    }
}
