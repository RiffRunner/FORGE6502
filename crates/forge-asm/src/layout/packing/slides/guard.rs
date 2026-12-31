//! Validate the identity of every known control destination across a slide.
//! A stale numerical JSR can still hit a perfectly valid *other* instruction.
use super::*;

#[derive(Clone, Copy)]
struct Step {
    addr: u16,
    bank: usize,
    byte: u8,
    operand: u16,
    alias: u32,
}

impl Step {
    fn max_index(self) -> usize {
        if opcode(self.byte).mode.index().is_some() {
            255
        } else {
            0
        }
    }

    /// A changed data operand must still be a PRG read in the same slot
    /// for every possible index. A trial can move tables but must never
    /// retarget I/O, RAM, an indirect data pointer or a mapper write.
    fn permits_operand(self, next: Self, unit: usize) -> bool {
        if self.operand == next.operand {
            return true;
        }
        match crate::verify::access(self.byte) {
            Access::Write | Access::ReadModifyWrite => false,
            Access::Read => {
                let lo = usize::from(self.operand.min(next.operand));
                let hi = usize::from(self.operand.max(next.operand));
                lo >= 0x8000 && lo / unit == (hi + self.max_index()) / unit
            }
            // Control destinations have separate identity checks.
            // Immediate values can include relocated pointers.
            _ => true,
        }
    }

    fn destination(self) -> Option<u16> {
        if opcode(self.byte).mode == Mode::Rel {
            Some(
                self.addr
                    .wrapping_add(2)
                    .wrapping_add_signed(i16::from(self.operand as i8)),
            )
        } else if matches!(self.byte, 0x20 | 0x4c) {
            Some(self.operand)
        } else {
            None
        }
    }

    fn follow(self) -> Option<u16> {
        let op = opcode(self.byte);
        if matches!(op.mnemonic, "RTS" | "RTI" | "JMP" | "JAM") {
            return None;
        }
        let bytes = if self.byte == 0 { 2 } else { u16::from(op.len) };
        Some(self.addr.wrapping_add(bytes))
    }
}

pub(super) struct Control {
    code: Vec<Step>,
    // One-based ordinal of the last instruction at each bank-relative
    // offset. The same physical bytes can appear in several CPU slots.
    heads: Vec<u32>,
    // Same visibility as the final binary verifier. Bit b denotes a
    // physical bank declared in a slot, plus implicit NROM-128 mirroring.
    windows: [u64; 4],
    // Per-source branch expansion must agree before comparing ordinals.
    wide: Vec<usize>,
    vectors: Vec<u16>,
    // Each statically readable indirect target and its physical pointer bank.
    pointers: Vec<(usize, u16)>,
}

impl Control {
    fn offset(&self, addr: u16) -> usize {
        usize::from(addr) % self.heads.len()
    }

    fn targets(&self, addr: u16) -> impl Iterator<Item = u32> + '_ {
        let banks = addr
            .checked_sub(0x8000)
            .map_or(0, |rel| self.windows[usize::from(rel) / self.heads.len()]);
        let mut head = if banks != 0 {
            self.heads[self.offset(addr)]
        } else {
            0
        };
        std::iter::from_fn(move || {
            while head != 0 {
                let id = head;
                let step = self.code[id as usize - 1];
                head = step.alias;
                if banks & (1u64 << step.bank) != 0 {
                    return Some(id);
                }
            }
            None
        })
    }

    pub(super) fn capture(image: &Image, plan: &Plan, cfg: &Config, m: &Mapper) -> Option<Self> {
        let unit = m.prg_bank_kib.min(cfg.prg_kib) * 1024;
        let banks = cfg.prg_kib * 1024 / unit;
        let mut view = Control {
            code: Vec::new(),
            heads: vec![0; unit],
            windows: if matches!(m.id, 0 | 3) {
                [1; 4]
            } else {
                [0; 4]
            },
            wide: plan
                .places
                .iter()
                .enumerate()
                .filter_map(|(n, p)| p.long.then_some(n))
                .collect(),
            vectors: vec![],
            pointers: vec![],
        };
        let first = if matches!(m.id, 1 | 7) { 0 } else { banks - 1 };
        for bank in first..banks {
            let end = 16 + (bank + 1) * unit;
            for &word in image.rom[end - 6..end].as_chunks::<2>().0 {
                view.vectors.push(u16::from_le_bytes(word));
            }
        }
        for row in image.listing.iter().filter(|r| !r.chr) {
            let slot = usize::from(row.addr.checked_sub(0x8000)?) / unit;
            view.windows[slot] |= 1u64 << row.bank;
            if !row.code {
                continue;
            }
            let at = view.offset(row.addr);
            let operand = u16::from_le_bytes([
                row.bytes.get(1).copied().unwrap_or(0),
                row.bytes.get(2).copied().unwrap_or(0),
            ]);
            let op = Step {
                addr: row.addr,
                bank: row.bank,
                byte: row.bytes[0],
                operand,
                alias: view.heads[at],
            };
            view.code.push(op);
            view.heads[at] = view.code.len() as u32;
            if op.byte == 0x6c && operand >= 0x8000 {
                // The 6502 fetches the high byte on the same 256-byte page.
                // Consider all slots the configured mapper can expose.
                let p = usize::from(operand);
                let next = (p & !255) | ((p + 1) & 255);
                for bank in 0..banks {
                    if !cfg.prg_window(m, bank, p) {
                        continue;
                    }
                    if view.pointers.len() >= 1_000_000 {
                        return None;
                    }
                    let base = 16 + bank * unit;
                    let word = u16::from_le_bytes([
                        image.rom[base + p % unit],
                        image.rom[base + next % unit],
                    ]);
                    view.pointers.push((bank, word));
                }
            }
        }
        Some(view)
    }

    fn same_target(&self, old: u16, next: &Self, new: u16) -> bool {
        let mut a = self.targets(old);
        let mut b = next.targets(new);
        let first = (a.next(), b.next());
        if first.0.is_none() || first.1.is_none() {
            // An unresolved edge may not become resolved by newly moved code.
            return first.0 == first.1 && old == new;
        }
        first.0 == first.1 && a.eq(b)
    }

    pub(super) fn preserves_mirrors(&self, ids: &[usize]) -> bool {
        ids.iter().all(|&id| {
            let op = self.code[id];
            let unit = self.heads.len();
            op.destination().is_some_and(|dest| {
                crate::profile::local_to_prg_window(op.addr, dest, unit)
                    && self.windows[((usize::from(op.addr) - 0x8000) / unit) ^ 1]
                        & (1u64 << op.bank)
                        != 0
            })
        })
    }

    // Called only after successful control comparison. Every ordinal in
    // this list was verified as a relative branch in the nominal ROM.
    pub(super) fn penalties(&self, branches: &[(usize, u64)]) -> u64 {
        let mut cycles = 0;
        for &(id, taken) in branches {
            let branch = self.code[id];
            let next = branch.addr.wrapping_add(2);
            let dest = next.wrapping_add_signed(i16::from(branch.operand as i8));
            if (dest ^ next) & 0xff00 != 0 {
                cycles += taken;
            }
        }
        cycles
    }

    pub(super) fn compare(&self, next: &Self) -> Result<(), String> {
        if self.code.len() != next.code.len() || self.wide != next.wide {
            return Err("a .slide cannot change the instruction count or branch expansions".into());
        }
        let same = |a, b| self.same_target(a, next, b);
        if self.vectors.len() != next.vectors.len()
            || !self
                .vectors
                .iter()
                .zip(&next.vectors)
                .all(|(&a, &b)| same(a, b))
        {
            return Err("a .slide would redirect a hardware vector".into());
        }
        if self.pointers.len() != next.pointers.len()
            || !self
                .pointers
                .iter()
                .zip(&next.pointers)
                .all(|(&(i, a), &(j, b))| i == j && same(a, b))
        {
            return Err("a .slide would redirect an indirect JMP through PRG".into());
        }
        for (&a, &b) in self.code.iter().zip(&next.code) {
            if a.byte != b.byte || a.bank != b.bank {
                return Err(format!(
                    "a .slide would change the opcode or bank at ${:04X}",
                    a.addr
                ));
            }
            if let Some((from, to)) = a.destination().zip(b.destination())
                && !same(from, to)
            {
                return Err(format!(
                    "a .slide would redirect control from ${:04X} to a different instruction at ${to:04X}",
                    a.addr
                ));
            }
            if let Some((from, to)) = a.follow().zip(b.follow())
                && !same(from, to)
            {
                return Err(format!(
                    "a .slide would redirect fallthrough from ${:04X}",
                    a.addr
                ));
            }
            if a.byte == 0x6c && a.operand != b.operand && a.operand.min(b.operand) < 0x8000 {
                return Err("a .slide would change a RAM jump pointer".into());
            }
            if !a.permits_operand(b, self.heads.len()) {
                return Err(format!(
                    "a .slide would redirect a memory access at ${:04X} from ${:04X} to ${:04X}",
                    a.addr, a.operand, b.operand
                ));
            }
        }
        Ok(())
    }
}
