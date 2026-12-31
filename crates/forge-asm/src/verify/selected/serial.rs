//! Serial PRG selector on standard MMC1 boards through 256 KiB.
//! The shift position is unknown until a bit-7 reset has been observed.
//! The fifth address chooses the register for all five data bits.
use super::KnownBits;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) struct Serial {
    next: Option<u8>,
    data: u8,
    known: u8,
    mode: Option<u8>,
    prg: KnownBits,
}

impl Serial {
    fn clear(&mut self, next: Option<u8>) {
        self.next = next;
        self.data = 0;
        self.known = 0;
    }

    fn reset(&mut self) {
        self.clear(Some(0));
        self.mode = Some(3);
        // A reset preserves the PRG register, including its low bank bits.
    }

    pub(super) fn join(&mut self, other: Self) {
        if self.next != other.next {
            self.clear(None);
        } else {
            self.known &= other.known & !(self.data ^ other.data);
            self.data &= self.known;
        }
        if self.mode != other.mode {
            self.mode = None;
        }
        self.prg.join(other.prg);
    }

    pub(super) fn window(&self, last: usize, addr: u16) -> Option<usize> {
        let upper = addr >= 0xc000;
        let mask = last as u8;
        match self.mode? {
            3 if upper => Some(last),
            2 if !upper => Some(0),
            2 | 3 => self.prg.masked(mask).map(usize::from),
            // 32 KiB modes both ignore PRG bit zero.
            _ => Some(usize::from(self.prg.masked(mask & !1)?) | usize::from(upper)),
        }
    }

    pub(super) fn write(&mut self, port: u16, value: KnownBits) {
        match value.masked(0x80) {
            Some(0x80) => {
                self.reset();
                return;
            }
            None => {
                *self = Self::default();
                return;
            }
            _ => (),
        }
        let Some(next) = self.next else {
            // A write may complete a preexisting transfer from unknown code.
            match port {
                0x8000..=0x9fff => self.mode = None,
                0xe000..=0xffff => self.prg = KnownBits::default(),
                _ => (),
            }
            return;
        };
        if let Some(bit) = value.masked(1) {
            self.data |= bit << next;
            self.known |= 1 << next;
        }
        if next != 4 {
            self.next = Some(next + 1);
            return;
        }
        let mut word = KnownBits::exact(self.data);
        word.join(KnownBits::exact(self.data | !self.known));
        match port {
            0x8000..=0x9fff => {
                self.mode = if word.masked(8) == Some(0) {
                    Some(0)
                } else {
                    word.masked(12).map(|bits| bits >> 2)
                };
            }
            0xe000..=0xffff => self.prg = word,
            // CHR registers do not select PRG A18 on these configurations.
            _ => (),
        }
        self.clear(Some(0));
    }

    /// CPU read-modify-write bus cycles are adjacent. The second write
    /// cannot supply another data bit, but its D7 reset is still honored.
    pub(super) fn consecutive(&mut self, value: KnownBits) {
        match value.masked(0x80) {
            Some(0x80) => self.reset(),
            Some(_) => (),
            None => {
                let mut reset = *self;
                reset.reset();
                self.join(reset);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(state: &mut Serial, port: u16, value: u8) {
        for shift in 0..5 {
            let addr = if shift == 4 { port } else { 0xc000 + shift };
            state.write(addr, KnownBits::exact(value >> shift));
        }
    }

    #[test]
    fn every_five_bit_control_and_prg_word_on_all_standard_sizes() {
        for count in [2, 4, 8, 16] {
            let last = count - 1;
            for ctrl in 0..32 {
                for data in 0..32 {
                    let mut state = Serial::default();
                    state.write(0xf000, KnownBits::exact(0xff));
                    send(&mut state, 0xe123, data);
                    send(&mut state, 0x9abc, ctrl);
                    let i = usize::from(data) % count;
                    let pair = 2 * (i / 2);
                    let (low, high) = match (ctrl / 4) % 4 {
                        0 | 1 => (pair, pair + 1),
                        2 => (0, i),
                        _ => (i, last),
                    };
                    // A CHR command must leave the active PRG pair alone.
                    send(&mut state, 0xa987, 31);
                    for (addr, bank) in
                        [(0x8000, low), (0xbfff, low), (0xc000, high), (0xffff, high)]
                    {
                        assert_eq!(state.window(last, addr), Some(bank));
                    }
                    state.write(0x8000, KnownBits::exact(0x80));
                    assert_eq!(state.window(last, 0x8000), Some(i));
                    assert_eq!(state.window(last, 0xc000), Some(last));
                }
            }
        }
    }

    #[test]
    fn divergent_serial_histories_keep_only_common_decoded_bits() {
        let start = |v| {
            let mut state = Serial::default();
            state.write(0x8000, KnownBits::exact(0x80));
            for bit in 0..4 {
                state.write(0x8000, KnownBits::exact(v >> bit));
            }
            state
        };
        let mut state = start(1u8);
        state.join(start(9));
        state.write(0xe000, KnownBits::exact(0));
        assert_eq!(state.window(7, 0x8000), Some(1));
        assert_eq!(state.window(15, 0x8000), None);
        state.join(start(1));
        send(&mut state, 0xe000, 2);
        assert_eq!(state.window(7, 0x8000), None);
        state.write(0xc000, KnownBits::exact(0x80));
        send(&mut state, 0xe000, 3);
        assert_eq!(state.window(7, 0x8000), Some(3));
    }
}
