//! Optional instruction-local observations. No memory read is invented
//! to provide a value to the recorder.
use crate::bus::Bus;

/// CPU bus cycle classification, including stall cycles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferKind {
    /// Instruction fetch.
    Opcode,
    /// Operand byte in the instruction stream.
    Operand,
    /// Regular data read.
    Read,
    /// Regular data write, including a DMA request.
    Write,
    /// An interrupt vector byte.
    Vector,
    /// Discarded read.
    DummyRead,
    /// The original byte written back before an RMW result.
    DummyWrite,
    /// CPU read that accepts the DMA halt.
    DmaHalt,
    /// Dummy read or alignment cycle in DMA.
    DmaDummy,
    /// Continued assertion of a controller read without another shift.
    DmaHold,
    /// OAM source read.
    OamRead,
    /// OAM destination write.
    OamWrite,
    /// Sample fetch.
    DmcRead,
}

/// The CPU's held address also selected an internal register on a
/// cartridge sample read. There is still only one bus cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct DmcOverlap {
    /// Internal register selected by the stalled CPU and DMA address.
    pub register: u16,
    /// Whether a distinct internal read occurred. A held controller
    /// output remains asserted without advancing its serial position.
    pub register_read: bool,
    /// Actual byte latched by the DMC after the two sources interact.
    pub sample: u8,
}

/// One sampled cycle of the CPU address and data buses.
#[derive(Clone, Copy, Debug)]
pub struct Transfer {
    /// CPU time modulo 2^32 at the transfer.
    pub cycle: u32,
    /// CPU address before mirror decoding.
    pub addr: u16,
    /// CPU-side byte, before writes reach the device.
    pub value: u8,
    /// What generated the access.
    pub kind: TransferKind,
    /// Concurrent APU or controller decode during a DMC fetch.
    pub dmc_overlap: Option<DmcOverlap>,
    /// Byte driven by PRG ROM alongside a mapper write, when connected.
    pub prg_drive: Option<u8>,
}

/// Scratch space for a single instruction and any concurrent DMA. The
/// host consumes and clears it at instruction boundaries.
#[derive(Default, Clone, Debug)]
pub struct TransferLog {
    /// Events in bus order.
    pub rows: Vec<Transfer>,
    /// Number beyond the per-instruction safety limit.
    pub lost: u32,
}

impl Bus {
    #[inline(always)]
    pub(super) fn record_transfer(&mut self, addr: u16, value: u8, kind: TransferKind) {
        if let Some(log) = &mut self.transfers {
            log.push(self.cpu.cycle, addr, value, kind, None, None);
        }
    }

    #[inline(always)]
    pub(super) fn record_write(
        &mut self,
        addr: u16,
        value: u8,
        kind: TransferKind,
        drive: Option<u8>,
    ) {
        if let Some(log) = &mut self.transfers {
            log.push(self.cpu.cycle, addr, value, kind, None, drive);
        }
    }

    pub(super) fn record_dmc(&mut self, addr: u16, external: u8, overlap: Option<DmcOverlap>) {
        if let Some(log) = &mut self.transfers {
            log.push(
                self.cpu.cycle,
                addr,
                external,
                TransferKind::DmcRead,
                overlap,
                None,
            );
        }
    }
}

impl TransferLog {
    #[cold]
    #[inline(never)]
    fn push(
        &mut self,
        cycle: u32,
        addr: u16,
        value: u8,
        kind: TransferKind,
        dmc_overlap: Option<DmcOverlap>,
        prg_drive: Option<u8>,
    ) {
        if self.rows.len() < 2048 {
            self.rows.push(Transfer {
                cycle,
                addr,
                value,
                kind,
                dmc_overlap,
                prg_drive,
            });
        } else {
            self.lost = self.lost.saturating_add(1);
        }
    }
}
