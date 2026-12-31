//! Physical PRG branch counts for compiler feedback. No interrupt or DMA
//! duration is inferred from the time spent in a conditional instruction.
use crate::Machine;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use tetanes_core::{cpu::instr::AddrMode, memory::Src};

const MAX_SITES: usize = 65_536;

#[derive(Serialize)]
struct Branch {
    offset: usize,
    file_offset: usize,
    pc: u16,
    address: u16,
    opcode: u8,
    taken: u64,
    not_taken: u64,
}

#[derive(Default, Serialize)]
struct Omitted {
    interrupt: u64,
    non_prg: u64,
    mapping: u64,
    alias: u64,
    next_pc: u64,
}

// The four flag pairs are BPL/BMI, BVC/BVS, BCC/BCS, BNE/BEQ. Flag
// evaluation also resolves displacement zero, where even a taken branch
// ends at the same PC as fallthrough. Timing alone would be ambiguous.
fn direction(opcode: u8, p: u8) -> bool {
    let flag = [0x80, 0x40, 0x01, 0x02][usize::from(opcode >> 6)];
    (p & flag != 0) == (opcode & 0x20 != 0)
}

impl Machine {
    /// Count every executed relative branch, retaining only observations
    /// attributable to an unambiguous physical PRG location. Offsets start
    /// at the first PRG byte. Each interval ends on a post-render boundary
    /// and uses the same held-button replay convention as profile_replay.
    /// Continues from the current CPU state without resetting the machine.
    pub fn branch_profile(&mut self, frames: u32, inputs: &[[u8; 2]]) -> Result<Value, String> {
        if !(1..=36_000).contains(&frames) {
            return Err("branch profiling requires 1..36000 frames".into());
        }
        let first = self.cpu();
        let instructions = self.instructions;
        // A tombstone permanently excludes a site reached through multiple
        // CPU addresses. This prevents publishing one arbitrary mirror PC.
        let mut sites: HashMap<usize, Option<Branch>> = HashMap::new();
        let mut observed = 0_u64;
        let mut skipped = Omitted::default();
        for i in 0..frames {
            if let Some(&[one, two]) = inputs.get(i as usize) {
                self.pad(0, one);
                self.pad(1, two);
            }
            let frame = self.frame;
            let start = self.cycles;
            while self.frame == frame {
                if self.cycles - start > 100_000 {
                    return Err("branch profile exceeded 100000 cycles in one frame".into());
                }
                let cpu = &self.deck.bus().cpu;
                let (pc, p) = (cpu.pc, cpu.status.bits());
                let opcode = self.peek(pc);
                let relative = opcode & 0x1f == 0x10;
                let next = pc.wrapping_add(1);
                let offsets = relative.then(|| (self.prg_offset(pc), self.prg_offset(next)));
                self.step()?;
                let cpu = &self.deck.bus().cpu;
                if cpu.addr_mode != AddrMode::REL {
                    continue;
                }
                observed += 1;
                if self.deck.interrupt_taken().is_some() {
                    skipped.interrupt += 1;
                    continue;
                }
                let Some((source, operand)) = offsets else {
                    skipped.mapping += 1;
                    continue;
                };
                let Some(offset) = source else {
                    skipped.non_prg += 1;
                    continue;
                };
                let prg = self.deck.bus().memory.region_ref(Src::PrgRom);
                if operand != Some(offset + 1)
                    || self.prg_offset(pc) != source
                    || self.prg_offset(next) != operand
                    || prg.get(offset) != Some(&opcode)
                    || prg.get(offset + 1) != Some(&(cpu.operand as u8))
                {
                    skipped.mapping += 1;
                    continue;
                }
                let fallthrough = pc.wrapping_add(2);
                let address = fallthrough.wrapping_add_signed(i16::from(cpu.operand as i8));
                let taken = direction(opcode, p);
                if cpu.pc != if taken { address } else { fallthrough } {
                    skipped.next_pc += 1;
                    continue;
                }
                if sites.len() >= MAX_SITES && !sites.contains_key(&offset) {
                    return Err("branch profile exceeds 65536 distinct PRG locations".into());
                }
                let entry = sites.entry(offset).or_insert_with(|| {
                    Some(Branch {
                        offset,
                        file_offset: offset + 16,
                        pc,
                        address,
                        opcode,
                        taken: 0,
                        not_taken: 0,
                    })
                });
                let Some(row) = entry else {
                    skipped.alias += 1;
                    continue;
                };
                if row.pc != pc || row.address != address || row.opcode != opcode {
                    skipped.alias += 1 + row.taken + row.not_taken;
                    *entry = None;
                } else if taken {
                    row.taken += 1;
                } else {
                    row.not_taken += 1;
                }
            }
        }
        let mut branches: Vec<_> = sites.into_values().flatten().collect();
        branches.sort_unstable_by_key(|branch| branch.offset);
        let omitted =
            skipped.interrupt + skipped.non_prg + skipped.mapping + skipped.alias + skipped.next_pc;
        Ok(json!({
            "schema":"forge.branches.v1",
            "rom_crc32":format!("{:08x}", self.rom_crc),
            "region":format!("{:?}", self.deck.region()).to_lowercase(),
            "frames":frames,
            "start_frame":first.frame,
            "start_cycle":first.cycles,
            "total_cycles":self.cycles - first.cycles,
            "instructions":self.instructions - instructions,
            "observed":observed,
            "omitted":omitted,
            "omitted_by_reason":skipped,
            "branches":branches,
        }))
    }
}
