//! Linked instruction timing. No memory dereferencing or speculative reads.
use super::{Access, Mode::*, Opcode, Stability};
use serde::Serialize;

/// CPU instruction cycles, before DMA and asynchronous interrupts. A JAM
/// records entry time only and has no finite completion time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Timing {
    pub min: u8,
    pub max: u8,
    /// A write can start OAM DMA. Indirect pointers have unknown contents.
    pub may_oam_dma: bool,
}
impl Timing {
    /// Upper bound through the following OAM transfer if any, charging the
    /// longer of the two alignment phases. Excludes DMC and interruptions.
    pub const fn worst_case(self) -> u16 {
        self.max as u16 + if self.may_oam_dma { 514 } else { 0 }
    }
}

impl Opcode {
    /// Refine the timing envelope of this encoding at its final address.
    /// Supply the raw little-endian operand (encoded offset in the low
    /// byte for a relative branch) and the applicable X or Y value when
    /// known. The index refers to the register *before* the instruction.
    pub fn timing(self, pc: u16, operand: u16, index: Option<u8>) -> Timing {
        let mut min = self.cycles;
        let mut max = self.cycles;
        if self.page_cross {
            match self.mode {
                Rel => {
                    let next = pc.wrapping_add(2);
                    let taken = next.wrapping_add_signed(operand as i8 as i16);
                    max += 1 + u8::from(next >> 8 != taken >> 8);
                }
                AbsX | AbsY => {
                    let low = operand as u8;
                    if low.checked_add(index.unwrap_or(255)).is_none() {
                        max += 1;
                        min += u8::from(index.is_some());
                    }
                }
                IndY => max += u8::from(index != Some(0)),
                _ => {}
            }
        }
        let may_oam_dma = matches!(self.access(), Access::Write | Access::ReadModifyWrite)
            && match self.mode {
                Abs => operand == 0x4014,
                // Store-high opcodes can corrupt the high address byte.
                // Avoid assuming a particular mask or silicon profile.
                AbsX | AbsY if self.stability == Stability::Sensitive => true,
                AbsX | AbsY => match index {
                    Some(i) => operand.wrapping_add(i.into()) == 0x4014,
                    None => 0x4014u16.wrapping_sub(operand) < 256,
                },
                IndX | IndY => true,
                _ => false,
            };
        Timing {
            min,
            max,
            may_oam_dma,
        }
    }
}
