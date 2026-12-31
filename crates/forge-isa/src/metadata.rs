use super::{Mode::*, Opcode, Stability};
use serde::Serialize;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    None,
    Read,
    Write,
    ReadModifyWrite,
    Control,
    Stack,
    Halt,
}

#[derive(Debug, Serialize)]
pub struct HaltReads {
    /// Subsequent reads following the nominal two-cycle entry.
    pub initial: [u16; 3],
    /// Repeated until reset in the NES v1 reference profile.
    pub repeat: u16,
}

#[derive(Debug, Serialize)]
pub struct Details {
    #[serde(flatten)]
    pub op: Opcode,
    pub aliases: &'static [&'static str],
    pub cpu: [&'static str; 2],
    pub branch_taken_penalty: u8,
    pub page_cross_penalty: u8,
    pub registers_read: String,
    pub registers_written: &'static str,
    pub flags_read: &'static str,
    pub flags_written: &'static str,
    pub access: Access,
    pub bus: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub halt_reads: Option<HaltReads>,
    pub wrapping: &'static str,
    pub semantics: &'static str,
    pub sensitivity: &'static str,
    pub automatic: &'static str,
    pub evidence: &'static str,
    pub verification: &'static str,
    pub references: [&'static str; 4],
}

impl Opcode {
    pub fn access(self) -> Access {
        match self.mnemonic {
            "JAM" => Access::Halt,
            "JSR" | "BRK" | "RTI" | "RTS" | "JMP" => Access::Control,
            "PHA" | "PLA" | "PHP" | "PLP" => Access::Stack,
            _ if self.mode == Rel => Access::Control,
            _ if matches!(self.mode, Imp | Acc | Imm) => Access::None,
            "STA" | "STX" | "STY" | "SAX" | "TAS" | "SHX" | "SHY" | "AHX" => Access::Write,
            "ASL" | "LSR" | "ROL" | "ROR" | "INC" | "DEC" | "DCP" | "ISC" | "SLO" | "SRE"
            | "RLA" | "RRA" => Access::ReadModifyWrite,
            _ => Access::Read,
        }
    }

    /// Nominal bus schedule before DMA or asynchronous interrupts. A suffix
    /// after '?' is a condition, DR is a discarded read and DW an old-value
    /// write. Both discarded events are real, externally visible bus accesses.
    pub fn bus(self) -> Vec<&'static str> {
        let mut b = vec!["R:PC"];
        match self.mnemonic {
            "JAM" => b.extend(["DR:PC+1", "halt:until_reset"]),
            "RTS" => b.extend(["DR:PC+1", "DR:stack", "R:pop_lo", "R:pop_hi", "DR:return"]),
            "RTI" => b.extend(["DR:PC+1", "DR:stack", "R:pop_p", "R:pop_lo", "R:pop_hi"]),
            "BRK" => b.extend([
                "DR:PC+1",
                "W:push_pch",
                "W:push_pcl",
                "W:push_p",
                "R:FFFE",
                "R:FFFF",
            ]),
            "JSR" => b.extend(["R:PC+1", "DR:stack", "W:push_pch", "W:push_pcl", "R:PC+2"]),
            "PHP" | "PHA" => b.extend(["DR:PC+1", "W:push"]),
            "PLP" | "PLA" => b.extend(["DR:PC+1", "DR:stack", "R:pop"]),
            _ => match self.mode {
                Imp | Acc => b.push("DR:PC+1"),
                Rel => b.extend(["R:PC+1", "DR:PC+2?taken", "DR:uncorrected?taken_cross"]),
                Imm => b.push("R:PC+1"),
                Ind => b.extend(["R:PC+1", "R:PC+2", "R:pointer", "R:pointer_wrap+1"]),
                _ => {
                    b.push("R:PC+1");
                    if self.len == 3 {
                        b.push("R:PC+2")
                    }
                    if matches!(self.mode, ZpX | ZpY | IndX) {
                        b.push("DR:zp_base")
                    }
                    if matches!(self.mode, IndX | IndY) {
                        b.extend(["R:zp_pointer", "R:zp_pointer_wrap+1"])
                    }
                    if matches!(self.mode, AbsX | AbsY | IndY) {
                        b.push(if self.page_cross {
                            "DR:uncorrected?cross"
                        } else {
                            "DR:uncorrected"
                        });
                    }
                    match self.access() {
                        Access::Read => b.push(if self.mnemonic == "NOP" {
                            "DR:EA"
                        } else {
                            "R:EA"
                        }),
                        Access::Write => b.push(if self.stability == Stability::Sensitive {
                            "W:profile_address"
                        } else {
                            "W:EA"
                        }),
                        Access::ReadModifyWrite => b.extend(["R:EA", "DW:EA", "W:EA"]),
                        _ => {}
                    }
                }
            },
        }
        b
    }

    fn effects(
        self,
    ) -> (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    ) {
        // S denotes the stack pointer. P and PC are represented by the flag
        // sets and the control effect, respectively. Fetches use PC implicitly.
        match self.mnemonic {
            "JAM" => ("", "", "", "", "stop until reset"),
            "BRK" => (
                "S",
                "S",
                "NVDIZC",
                "I",
                "push PC+2 and status with B set, set I, jump via $FFFE",
            ),
            "PHP" => ("S", "S", "NVDIZC", "", "push status with B set"),
            "PLP" => (
                "S",
                "S",
                "",
                "NVDIZC",
                "pull status excluding B and unused bit",
            ),
            "PHA" => ("AS", "S", "", "", "push A"),
            "PLA" => ("S", "AS", "", "NZ", "A = pop()"),
            "JSR" => ("S", "S", "", "", "push PC+2, jump to operand"),
            "RTS" => ("S", "S", "", "", "PC = pop16() + 1"),
            "RTI" => ("S", "S", "", "NVDIZC", "pull status then PC"),
            "JMP" => ("", "", "", "", "PC = target"),
            "BNE" => ("", "", "Z", "", "branch if Z=0"),
            "BEQ" => ("", "", "Z", "", "branch if Z=1"),
            "BVS" => ("", "", "V", "", "branch if V=1"),
            "BVC" => ("", "", "V", "", "branch if V=0"),
            "BCS" => ("", "", "C", "", "branch if C=1"),
            "BCC" => ("", "", "C", "", "branch if C=0"),
            "BMI" => ("", "", "N", "", "branch if N=1"),
            "BPL" => ("", "", "N", "", "branch if N=0"),
            "SEI" => ("", "", "", "I", "I = 1"),
            "CLI" => ("", "", "", "I", "I = 0"),
            "CLV" => ("", "", "", "V", "V = 0"),
            "SED" => ("", "", "", "D", "D = 1, decimal ALU remains disabled"),
            "CLD" => ("", "", "", "D", "D = 0"),
            "SEC" => ("", "", "", "C", "C = 1"),
            "CLC" => ("", "", "", "C", "C = 0"),
            "BIT" => ("A", "", "", "NZV", "Z = !(A & M), N:V = M[7:6]"),
            "AND" => ("A", "A", "", "NZ", "A &= M"),
            "ORA" => ("A", "A", "", "NZ", "A |= M"),
            "EOR" => ("A", "A", "", "NZ", "A ^= M"),
            "ADC" => ("A", "A", "C", "NZCV", "A = A + M + C (binary)"),
            "SBC" => ("A", "A", "C", "NZCV", "A = A + ~M + C (binary)"),
            "CMP" => ("A", "", "", "NZC", "compare A - M, C = A >= M"),
            "CPX" => ("X", "", "", "NZC", "compare X - M, C = X >= M"),
            "CPY" => ("Y", "", "", "NZC", "compare Y - M, C = Y >= M"),
            "ASL" if self.mode == Acc => ("A", "A", "", "NZC", "A <<= 1"),
            "LSR" if self.mode == Acc => ("A", "A", "", "NZC", "A >>= 1"),
            "ROL" if self.mode == Acc => ("A", "A", "C", "NZC", "rotate A left through C"),
            "ROR" if self.mode == Acc => ("A", "A", "C", "NZC", "rotate A right through C"),
            "ASL" => ("", "", "", "NZC", "M <<= 1"),
            "LSR" => ("", "", "", "NZC", "M >>= 1"),
            "ROL" => ("", "", "C", "NZC", "rotate M left through C"),
            "ROR" => ("", "", "C", "NZC", "rotate M right through C"),
            "TAX" => ("A", "X", "", "NZ", "X = A"),
            "TAY" => ("A", "Y", "", "NZ", "Y = A"),
            "TXA" => ("X", "A", "", "NZ", "A = X"),
            "TYA" => ("Y", "A", "", "NZ", "A = Y"),
            "TSX" => ("S", "X", "", "NZ", "X = S"),
            "TXS" => ("X", "S", "", "", "S = X"),
            "INC" => ("", "", "", "NZ", "M += 1"),
            "DEC" => ("", "", "", "NZ", "M -= 1"),
            "INX" => ("X", "X", "", "NZ", "X += 1"),
            "DEX" => ("X", "X", "", "NZ", "X -= 1"),
            "INY" => ("Y", "Y", "", "NZ", "Y += 1"),
            "DEY" => ("Y", "Y", "", "NZ", "Y -= 1"),
            "LDA" => ("", "A", "", "NZ", "A = M"),
            "LDX" => ("", "X", "", "NZ", "X = M"),
            "LDY" => ("", "Y", "", "NZ", "Y = M"),
            "STA" => ("A", "", "", "", "M = A"),
            "STX" => ("X", "", "", "", "M = X"),
            "STY" => ("Y", "", "", "", "M = Y"),
            "NOP" => ("", "", "", "", "discard operand if present"),
            "LAX" if self.mode == Imm => ("A", "AX", "", "NZ", "A = X = (A | profile_mask) & M"),
            "LAX" => ("", "AX", "", "NZ", "A = X = M"),
            "SAX" => ("AX", "", "", "", "M = A & X"),
            "DCP" => ("A", "", "", "NZC", "DEC M then CMP result"),
            "ISC" => ("A", "A", "C", "NZCV", "INC M then SBC result"),
            "SLO" => ("A", "A", "", "NZC", "ASL M then ORA result"),
            "RLA" => ("A", "A", "C", "NZC", "ROL M then AND result"),
            "SRE" => ("A", "A", "", "NZC", "LSR M then EOR result"),
            "RRA" => (
                "A",
                "A",
                "C",
                "NZCV",
                "ROR M then ADC result with rotated-out carry",
            ),
            "ANC" => ("A", "A", "", "NZC", "A &= M, C = N"),
            "ALR" => ("A", "A", "", "NZC", "AND M then LSR A"),
            "ARR" => (
                "A",
                "A",
                "C",
                "NZCV",
                "AND M then ROR A, C = A[6], V = A[6] xor A[5]",
            ),
            "AXS" => ("AX", "X", "", "NZC", "X = (A & X) - M, C is no borrow"),
            "XAA" => ("AX", "A", "", "NZ", "A = (A | profile_mask) & X & M"),
            "AHX" => (
                "AX",
                "",
                "",
                "",
                "store A & X & (base_hi + 1), address profile dependent",
            ),
            "SHY" => (
                "Y",
                "",
                "",
                "",
                "store Y & (base_hi + 1), address profile dependent",
            ),
            "SHX" => (
                "X",
                "",
                "",
                "",
                "store X & (base_hi + 1), address profile dependent",
            ),
            "TAS" => (
                "AX",
                "S",
                "",
                "",
                "S = A & X, store S & (base_hi + 1), profile dependent",
            ),
            "LAS" => ("S", "AXS", "", "NZ", "A = X = S = M & S"),
            _ => unreachable!("unknown opcode database mnemonic"),
        }
    }

    /// A, X, Y and S writes, without allocating a full diagnostic record.
    pub fn registers_written(self) -> &'static str {
        self.effects().1
    }

    pub fn details(self) -> Details {
        let (rr, rw, fr, fw, semantics) = self.effects();
        let mut registers_read = rr.to_string();
        if let Some(reg) = self.mode.index()
            && !registers_read.contains(reg)
        {
            registers_read.push(reg)
        }
        let wrapping = match self.mode {
            ZpX | ZpY => "8-bit zero page",
            IndX | IndY => "8-bit zero page pointer, 16-bit effective address",
            Ind => "JMP pointer high byte wraps within page",
            _ if rr.contains('S') && matches!(self.access(), Access::Stack | Access::Control) => {
                "8-bit stack in page 1"
            }
            _ => "16-bit PC and addresses",
        };
        Details {
            op: self,
            aliases: self.aliases(),
            cpu: ["RP2A03", "RP2A07"],
            branch_taken_penalty: (self.mode == Rel) as u8,
            page_cross_penalty: self.page_cross as u8,
            registers_read,
            registers_written: rw,
            flags_read: fr,
            flags_written: fw,
            access: self.access(),
            bus: self.bus(),
            halt_reads: (self.stability == Stability::Jam).then_some(HaltReads {
                initial: [0xffff, 0xfffe, 0xfffe],
                repeat: 0xffff,
            }),
            wrapping,
            semantics,
            sensitivity: match self.byte {
                0xab | 0x8b => "unknown effective mask, hardware dependent",
                0xbb => "conservative: stack-coupled undocumented read",
                0x93 | 0x9f | 0x9b | 0x9c | 0x9e => {
                    "address and data may depend on page crossing and DMA"
                }
                _ if self.stability == Stability::Jam => "halt requires reset",
                _ => "NMOS binary arithmetic",
            },
            automatic: match self.stability {
                Stability::Official => "all policies, subject to observable effects",
                Stability::Stable => "stable or experimental only, subject to observable effects",
                _ => "never",
            },
            evidence: match self.stability {
                Stability::Official => "documented NMOS encoding",
                Stability::Stable => "modeled NMOS encoding, no silicon certification",
                Stability::Sensitive => "profile dependent, no universal semantics asserted",
                Stability::Jam => "halted bus trace follows SingleStepTests NES v1 profile",
            },
            verification: "10,000 NES v1 traces matched by the reference executor and independent bus schedule check, no hardware certification",
            references: [
                "https://www.masswerk.at/6502/6502_instruction_set.html",
                "https://www.nesdev.org/wiki/CPU",
                "https://www.nesdev.org/wiki/CPU_unofficial_opcodes",
                "https://github.com/SingleStepTests/65x02/tree/2f6980a2d95757486c7bee24355c360e40e2a224/nes6502/v1",
            ],
        }
    }
}
