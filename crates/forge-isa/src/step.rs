//! Standalone, instruction-level reference executor for compiler verification.
//! All reads and writes go through Bus, including discarded accesses. This is
//! intentionally separate from the frame emulator. No DMA or async interrupt
//! sampling occurs within a step. Callers needing those must use the emulator.
use super::{Access, Mode::*, Opcode, opcode};
use serde::{Deserialize, Serialize};

pub trait Bus {
    fn read(&mut self, addr: u16) -> u8;
    fn write(&mut self, addr: u16, value: u8);
}

impl Bus for [u8; 65536] {
    fn read(&mut self, addr: u16) -> u8 {
        self[addr as usize]
    }
    fn write(&mut self, addr: u16, value: u8) {
        self[addr as usize] = value;
    }
}

const C: u8 = 1;
const Z: u8 = 2;
const I: u8 = 4;
const D: u8 = 8;
const B: u8 = 16;
const U: u8 = 32;
const V: u8 = 64;
const N: u8 = 128;

/// A convention for comparing unstable immediate opcodes against a known
/// reference implementation. Neither mask implies a guarantee on silicon.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MaskProfile {
    #[default]
    ReferenceEE,
    AllOnes,
    Custom(u8),
}
impl MaskProfile {
    fn mask(self) -> u8 {
        match self {
            Self::ReferenceEE => 0xee,
            Self::AllOnes => 0xff,
            Self::Custom(n) => n,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Halt {
    pub byte: u8,
    pub phase: u8,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cpu {
    pub pc: u16,
    pub s: u8,
    pub a: u8,
    pub x: u8,
    pub y: u8,
    pub p: u8,
    pub halt: Option<Halt>,
}

impl Default for Cpu {
    fn default() -> Self {
        Self {
            pc: 0,
            s: 0xfd,
            a: 0,
            x: 0,
            y: 0,
            p: U | I,
            halt: None,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Step {
    pub byte: u8,
    pub cycles: u8,
    pub branch_taken: bool,
    pub page_crossed: bool,
}

impl Cpu {
    fn fetch(&mut self, bus: &mut impl Bus) -> u8 {
        let byte = bus.read(self.pc);
        self.pc = self.pc.wrapping_add(1);
        byte
    }
    fn fetch_word(&mut self, bus: &mut impl Bus) -> u16 {
        u16::from_le_bytes([self.fetch(bus), self.fetch(bus)])
    }
    fn stack_addr(&self) -> u16 {
        0x100 | self.s as u16
    }
    fn push(&mut self, bus: &mut impl Bus, n: u8) {
        bus.write(self.stack_addr(), n);
        self.s = self.s.wrapping_sub(1);
    }
    fn pop(&mut self, bus: &mut impl Bus) -> u8 {
        self.s = self.s.wrapping_add(1);
        bus.read(self.stack_addr())
    }
    fn push_pc(&mut self, bus: &mut impl Bus) {
        let [lo, hi] = self.pc.to_le_bytes();
        self.push(bus, hi);
        self.push(bus, lo);
    }
    fn flag(&mut self, bit: u8, set: bool) {
        if set { self.p |= bit } else { self.p &= !bit }
    }
    fn nz(&mut self, value: u8) -> u8 {
        self.flag(N, value & N != 0);
        self.flag(Z, value == 0);
        value
    }
    fn add(&mut self, operand: u8) {
        let s = self.a as u16 + operand as u16 + (self.p & C) as u16;
        self.flag(C, s > 255);
        self.flag(V, (!(self.a ^ operand) & (self.a ^ (s as u8)) & N) != 0);
        self.a = self.nz(s as u8);
    }
    fn cmp(&mut self, a: u8, m: u8) {
        self.flag(C, a >= m);
        self.nz(a.wrapping_sub(m));
    }
    fn shift(&mut self, m: u8, left: bool, rotate: bool) -> u8 {
        let carry = if rotate { self.p & C } else { 0 };
        if left {
            self.flag(C, m & N != 0);
            self.nz((m << 1) | carry)
        } else {
            self.flag(C, m & 1 != 0);
            self.nz((m >> 1) | (carry << 7))
        }
    }
    fn modify(&mut self, op: Opcode, m: u8) -> u8 {
        match op.mnemonic {
            "ASL" | "SLO" => self.shift(m, true, false),
            "LSR" | "SRE" => self.shift(m, false, false),
            "ROL" | "RLA" => self.shift(m, true, true),
            "ROR" | "RRA" => self.shift(m, false, true),
            "INC" | "ISC" => self.nz(m.wrapping_add(1)),
            "DEC" | "DCP" => self.nz(m.wrapping_sub(1)),
            _ => unreachable!("invalid read-modify-write operation"),
        }
    }
    fn read_operand(&mut self, op: Opcode, m: u8, profile: MaskProfile) {
        match op.mnemonic {
            "ADC" | "RRA" => self.add(m),
            "SBC" | "ISC" => self.add(!m),
            "CMP" | "DCP" => self.cmp(self.a, m),
            "CPX" => self.cmp(self.x, m),
            "CPY" => self.cmp(self.y, m),
            "BIT" => {
                self.flag(Z, self.a & m == 0);
                self.p = (self.p & !(N | V)) | (m & (N | V));
            }
            "AND" | "RLA" => self.a = self.nz(self.a & m),
            "ORA" | "SLO" => self.a = self.nz(self.a | m),
            "EOR" | "SRE" => self.a = self.nz(self.a ^ m),
            "LDA" => self.a = self.nz(m),
            "LDX" => self.x = self.nz(m),
            "LDY" => self.y = self.nz(m),
            "LAX" => {
                self.a = self.nz(if op.mode == Imm {
                    (self.a | profile.mask()) & m
                } else {
                    m
                });
                self.x = self.a
            }
            "LAS" => {
                self.s &= m;
                self.a = self.nz(self.s);
                self.x = self.s
            }
            "ANC" => {
                self.a = self.nz(self.a & m);
                self.flag(C, self.a & N != 0)
            }
            "ALR" => self.a = self.shift(self.a & m, false, false),
            "ARR" => {
                self.a = self.shift(self.a & m, false, true);
                self.flag(C, self.a & 64 != 0);
                self.flag(V, (self.a ^ (self.a << 1)) & 64 != 0);
            }
            "AXS" => {
                self.x &= self.a;
                self.cmp(self.x, m);
                self.x = self.x.wrapping_sub(m)
            }
            "XAA" => self.a = self.nz((self.a | profile.mask()) & self.x & m),
            "ASL" | "ROL" | "LSR" | "ROR" | "INC" | "DEC" | "NOP" => {}
            _ => unreachable!("invalid read operation"),
        }
    }
    fn implied(&mut self, op: Opcode) {
        match op.mnemonic {
            "CLC" => self.p &= !C,
            "SEC" => self.p |= C,
            "CLI" => self.p &= !I,
            "SEI" => self.p |= I,
            "CLD" => self.p &= !D,
            "SED" => self.p |= D,
            "CLV" => self.p &= !V,
            "DEX" => self.x = self.nz(self.x.wrapping_sub(1)),
            "DEY" => self.y = self.nz(self.y.wrapping_sub(1)),
            "INX" => self.x = self.nz(self.x.wrapping_add(1)),
            "INY" => self.y = self.nz(self.y.wrapping_add(1)),
            "TAX" => self.x = self.nz(self.a),
            "TAY" => self.y = self.nz(self.a),
            "TXA" => self.a = self.nz(self.x),
            "TYA" => self.a = self.nz(self.y),
            "TXS" => self.s = self.x,
            "TSX" => self.x = self.nz(self.s),
            "NOP" => {}
            "JAM" => {
                self.halt = Some(Halt {
                    byte: op.byte,
                    phase: 0,
                })
            }
            _ => unreachable!("invalid implied operation"),
        }
    }

    fn branch(&mut self, bus: &mut impl Bus, step: &mut Step) {
        let offset = self.fetch(bus) as i8 as i16;
        let flag = [N, V, C, Z][(step.byte >> 6) as usize];
        if (self.p & flag != 0) == (step.byte & 32 != 0) {
            step.branch_taken = true;
            step.cycles += 1;
            bus.read(self.pc);
            let dest = self.pc.wrapping_add_signed(offset);
            if self.pc & 0xff00 != dest & 0xff00 {
                step.page_crossed = true;
                step.cycles += 1;
                bus.read((self.pc & 0xff00) | (dest & 0xff));
            }
            self.pc = dest;
        }
    }
    fn memory(&mut self, bus: &mut impl Bus, op: Opcode, step: &mut Step, profile: MaskProfile) {
        let class = op.access();
        let index = match op.mode.index() {
            Some('X') => self.x,
            Some('Y') => self.y,
            _ => 0,
        };
        let base = match op.mode {
            Zp => self.fetch(bus) as u16,
            ZpX | ZpY => {
                let base = self.fetch(bus);
                bus.read(base as u16);
                base.wrapping_add(index) as u16
            }
            Abs | AbsX | AbsY => self.fetch_word(bus),
            IndX | IndY => {
                let mut ptr = self.fetch(bus);
                if op.mode == IndX {
                    bus.read(ptr as u16);
                    ptr = ptr.wrapping_add(index)
                }
                u16::from_le_bytes([bus.read(ptr as u16), bus.read(ptr.wrapping_add(1) as u16)])
            }
            _ => unreachable!("invalid data addressing mode"),
        };
        let mut addr = base;
        if matches!(op.mode, IndY | AbsX | AbsY) {
            addr = base.wrapping_add(index as u16);
            step.page_crossed = (base ^ addr) & 0xff00 != 0;
            if step.page_crossed || class != Access::Read {
                bus.read((base & 0xff00) | (addr & 255));
                if op.page_cross {
                    step.cycles += 1
                }
            }
        }
        match class {
            Access::Read => self.read_operand(op, bus.read(addr), profile),
            Access::ReadModifyWrite => {
                let m = bus.read(addr);
                bus.write(addr, m);
                let result = self.modify(op, m);
                bus.write(addr, result);
                self.read_operand(op, result, profile);
            }
            Access::Write => {
                let m = match op.mnemonic {
                    "STA" => self.a,
                    "STX" => self.x,
                    "STY" => self.y,
                    "SAX" => self.a & self.x,
                    "SHX" | "SHY" | "TAS" | "AHX" => {
                        // NMOS reference profile without RDY stalls. A carried
                        // high byte can be replaced by the masked write data.
                        let input = match op.mnemonic {
                            "SHX" => self.x,
                            "SHY" => self.y,
                            "TAS" => {
                                self.s = self.a & self.x;
                                self.s
                            }
                            _ => self.a & self.x,
                        };
                        let value = input & ((base >> 8) as u8).wrapping_add(1);
                        if step.page_crossed {
                            addr = (value as u16) << 8 | (addr & 255)
                        }
                        value
                    }
                    _ => unreachable!("invalid store"),
                };
                bus.write(addr, m);
            }
            _ => unreachable!("invalid memory operation"),
        }
    }

    pub fn step(&mut self, bus: &mut impl Bus) -> Step {
        self.step_with_profile(bus, MaskProfile::default())
    }

    /// Advance one instruction, or one read cycle if the CPU is halted.
    pub fn step_with_profile(&mut self, bus: &mut impl Bus, profile: MaskProfile) -> Step {
        if let Some(halt) = self.halt.as_mut() {
            bus.read(if matches!(halt.phase, 1 | 2) {
                0xfffe
            } else {
                0xffff
            });
            // Halt can come from a deserialized CPU snapshot. Clamp arbitrary
            // phase bytes to the terminal bus phase without host overflow.
            halt.phase = halt.phase.saturating_add(1).min(3);
            return Step {
                byte: halt.byte,
                cycles: 1,
                branch_taken: false,
                page_crossed: false,
            };
        }
        let byte = self.fetch(bus);
        let op = *opcode(byte);
        let mut step = Step {
            byte,
            cycles: op.cycles,
            branch_taken: false,
            page_crossed: false,
        };
        match byte {
            0x00 => {
                self.fetch(bus);
                self.push_pc(bus);
                self.push(bus, self.p | B | U);
                self.p |= I;
                self.pc = u16::from_le_bytes([bus.read(0xfffe), bus.read(0xffff)]);
            }
            0x20 => {
                let lo = self.fetch(bus);
                bus.read(self.stack_addr());
                self.push_pc(bus);
                self.pc = u16::from_le_bytes([lo, self.fetch(bus)]);
            }
            0x40 | 0x60 => {
                bus.read(self.pc);
                bus.read(self.stack_addr());
                if byte == 0x40 {
                    self.p = (self.pop(bus) & !B) | U
                }
                self.pc = u16::from_le_bytes([self.pop(bus), self.pop(bus)]);
                if byte == 0x60 {
                    self.fetch(bus);
                }
            }
            0x08 | 0x48 => {
                bus.read(self.pc);
                self.push(bus, if byte == 0x08 { self.p | B | U } else { self.a })
            }
            0x28 | 0x68 => {
                bus.read(self.pc);
                bus.read(self.stack_addr());
                let n = self.pop(bus);
                if byte == 0x28 {
                    self.p = (n & !B) | U
                } else {
                    self.a = self.nz(n)
                }
            }
            0x4c => self.pc = self.fetch_word(bus),
            0x6c => {
                let ptr = self.fetch_word(bus);
                self.pc = u16::from_le_bytes([
                    bus.read(ptr),
                    bus.read((ptr & 0xff00) | (ptr.wrapping_add(1) & 255)),
                ]);
            }
            _ => match op.mode {
                Rel => self.branch(bus, &mut step),
                Imp => {
                    bus.read(self.pc);
                    self.implied(op)
                }
                Acc => {
                    bus.read(self.pc);
                    self.a = self.modify(op, self.a)
                }
                Imm => {
                    let m = self.fetch(bus);
                    self.read_operand(op, m, profile)
                }
                _ => self.memory(bus, op, &mut step, profile),
            },
        }
        step
    }
}
