//! Upper bounds from the first cycle through specific events. The path
//! finishing last need not be the path writing video last.
use forge_asm::{Access, Mode, Opcode};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Window {
    pub cycles: u64,
    pub ppu: Option<u64>,
    pub oam: Option<u64>,
}

impl Window {
    pub fn delay(cycles: u64) -> Self {
        Self {
            cycles,
            ..Self::default()
        }
    }

    pub fn instruction(op: &Opcode, pc: u16, operand: u16, index: Option<u8>) -> Self {
        let timing = op.timing(pc, operand, index);
        let cycles = u64::from(timing.worst_case());
        if timing.may_oam_dma {
            // Includes indirect stores and profile-dependent store-high
            // encodings. Charge a possible transfer to both deadlines.
            return Self {
                cycles,
                ppu: Some(cycles),
                oam: Some(cycles),
            };
        }
        if !matches!(op.access(), Access::Write | Access::ReadModifyWrite) {
            return Self::delay(cycles);
        }
        let (lo, hi) = match op.mode {
            Mode::Abs => (operand, operand),
            Mode::AbsX | Mode::AbsY => match index {
                Some(x) => {
                    let addr = operand.wrapping_add(u16::from(x));
                    (addr, addr)
                }
                // An index crossing $ffff can only wrap into zero page.
                None => (operand, operand.saturating_add(255)),
            },
            _ => return Self::delay(cycles),
        };
        let lo = lo.max(0x2000);
        let hi = hi.min(0x3fff);
        if lo > hi {
            return Self::delay(cycles);
        }
        // Both OAMADDR and OAMDATA are mirrored every eight bytes.
        let sprite = [3u16, 4]
            .into_iter()
            .any(|r| (r.wrapping_sub(lo) & 7) <= hi - lo);
        Self {
            cycles,
            ppu: Some(cycles),
            oam: sprite.then_some(cycles),
        }
    }

    /// Sequential composition. Each timestamp is at most its total, so
    /// the checked sum also bounds both shifted timestamps.
    pub fn then(self, after: Self) -> Option<Self> {
        Some(Self {
            cycles: self.cycles.checked_add(after.cycles)?,
            ppu: after.ppu.map(|v| self.cycles + v).or(self.ppu),
            oam: after.oam.map(|v| self.cycles + v).or(self.oam),
        })
    }

    pub fn either(self, other: Self) -> Self {
        Self {
            cycles: self.cycles.max(other.cycles),
            ppu: self.ppu.max(other.ppu),
            oam: self.oam.max(other.oam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_asm::opcode;

    #[test]
    fn every_direct_address_and_indexed_port_boundary() {
        let direct = |addr: u16| {
            let dma = addr == 0x4014;
            let video = (0x2000..=0x3fff).contains(&addr);
            (video || dma, dma || video && matches!(addr & 7, 3 | 4))
        };
        for addr in 0..=u16::MAX {
            let expected = direct(addr);
            for byte in [0x8d, 0xee] {
                let w = Window::instruction(opcode(byte), 0x8000, addr, None);
                assert_eq!((w.ppu.is_some(), w.oam.is_some()), expected);
                assert_eq!(w.cycles > 500, addr == 0x4014);
            }
            let read = Window::instruction(opcode(0xad), 0x8000, addr, None);
            assert_eq!((read.ppu, read.oam), (None, None));
        }
        for addr in (0x1ef0..=0x2010)
            .chain(0x3ef0..=0x4020)
            .chain(0xff00u16..=0xffff)
        {
            let mut some = (false, false);
            for index in 0..=u8::MAX {
                let hit = direct(addr.wrapping_add(u16::from(index)));
                some.0 |= hit.0;
                some.1 |= hit.1;
                let w = Window::instruction(opcode(0x9d), 0x80ff, addr, Some(index));
                assert_eq!((w.ppu.is_some(), w.oam.is_some()), hit);
            }
            let all = Window::instruction(opcode(0x99), 0x80ff, addr, None);
            assert_eq!((all.ppu.is_some(), all.oam.is_some()), some);
        }
        for byte in [0x81, 0x91, 0x9e, 0x9f] {
            let w = Window::instruction(opcode(byte), 0, 0, None);
            assert!(w.cycles > 500 && w.oam == Some(w.cycles) && w.ppu == w.oam);
        }
    }

    #[test]
    fn a_longer_path_may_write_earlier_or_skip_a_port() {
        let dma = Window::instruction(opcode(0x8d), 0, 0x4014, None);
        let control = Window::instruction(opcode(0x8d), 0, 0x2000, None);
        let a = dma.then(Window::delay(900)).unwrap();
        let b = Window::delay(600).then(control).unwrap();
        let c = Window::delay(7).then(a.either(b)).unwrap();
        assert_eq!((c.cycles, c.oam, c.ppu), (1425, Some(525), Some(611)));
        assert!(Window::delay(u64::MAX).then(c).is_none());
    }
}
