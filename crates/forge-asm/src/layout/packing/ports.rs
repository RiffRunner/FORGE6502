//! Check hardware addresses and statically visible PRG write masks between
//! complete layouts. Packed routines may change branch widths, so this guard
//! compares ordered bus operands independently of instruction ordinals.
use super::*;

#[derive(Default)]
pub(super) struct Ports {
    accesses: Vec<(u32, u8, u16)>,
    mapper_reads: Vec<u8>,
}

impl Ports {
    fn capture(image: &Image, cfg: &Config, m: &Mapper) -> Self {
        let mut guard = Ports::default();
        let mut ports = Vec::new();
        let conflicts = m.possible_bus_conflicts && cfg.submapper != 1;
        let mut ordinal = 0;
        for row in image.listing.iter().filter(|r| r.code) {
            let byte = row.bytes[0];
            let op = opcode(byte);
            let access = crate::verify::access(byte);
            if !matches!(
                access,
                Access::Read | Access::Write | Access::ReadModifyWrite
            ) && op.mode != Mode::Ind
            {
                continue;
            }
            // Identify the data access even when another instruction
            // starts observing the same port. Relaxed branches and JMPs
            // add no data accesses. JMP (abs) reads two pointer bytes
            // on the same page and can read an I/O register directly.
            ordinal += 1;
            let [_, lo, hi] = row.bytes[..] else {
                continue;
            };
            let addr = u16::from_le_bytes([lo, hi]);
            let first = usize::from(addr);
            let last = first + if op.mode.index().is_some() { 255 } else { 0 };
            let io = first < 0x6000 && last >= 0x2000;
            let mapper_write =
                last >= 0x8000 && matches!(access, Access::Write | Access::ReadModifyWrite);
            if io || mapper_write || last > 0xffff {
                guard.accesses.push((ordinal, byte, addr));
            }
            // A read-modify-write or a bus conflict can observe a changed ROM
            // byte even when the write operand is unchanged. Mark static ports
            // once, including indexed reach into the bottom of PRG.
            if mapper_write && (conflicts || access == Access::ReadModifyWrite) {
                ports.resize(0x8000, false);
                ports[first.max(0x8000) - 0x8000..=last.min(0xffff) - 0x8000].fill(true);
            }
        }
        // Include every potential initial mapping and any bank selected
        // by the first of two RMW writes. At most 32 KiB × 64 banks to
        // inspect, independently of the number of instructions.
        let unit = m.prg_bank_kib.min(cfg.prg_kib) * 1024;
        let banks = cfg.prg_kib * 1024 / unit;
        for (offset, active) in ports.into_iter().enumerate() {
            if !active {
                continue;
            }
            let addr = 0x8000 + offset;
            for bank in 0..banks {
                if cfg.prg_window(m, bank, addr) {
                    guard
                        .mapper_reads
                        .push(image.rom[16 + bank * unit + addr % unit]);
                }
            }
        }
        guard
    }
}

impl Packing {
    pub(in crate::layout) fn check_ports(
        &mut self,
        image: &Image,
        cfg: &Config,
        m: &Mapper,
    ) -> Result<(), &'static str> {
        if self.capturing() {
            self.ports = Some(Ports::capture(image, cfg, m));
        } else if let Some(base) = &self.ports {
            let next = Ports::capture(image, cfg, m);
            if base.accesses != next.accesses {
                return Err("placement would redirect a hardware or wrapping memory access");
            }
            if base.mapper_reads != next.mapper_reads {
                return Err("placement would change ROM visible at an RMW or bus-conflict address");
            }
        }
        Ok(())
    }
}
