//! Ricoh 2A03/2A07 opcode specification. The CPU stores D but performs binary ADC/SBC.
//! See README.md for evidence, compatibility limits and the bus event notation.
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    Official,
    #[default]
    Stable,
    Manual,
    Experimental,
}

impl FromStr for Policy {
    type Err = String;
    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "official" => Ok(Self::Official),
            "stable" => Ok(Self::Stable),
            "manual" => Ok(Self::Manual),
            "experimental" => Ok(Self::Experimental),
            _ => Err(format!(
                "invalid opcode policy '{name}', choose official, stable, manual or experimental"
            )),
        }
    }
}
impl fmt::Display for Policy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Official => "official",
            Self::Stable => "stable",
            Self::Manual => "manual",
            Self::Experimental => "experimental",
        })
    }
}

impl Policy {
    /// Encoding gate, rechecked at final link. A memory-effect analysis must ALSO
    /// establish bus equivalence before automatically introducing an encoding.
    /// Sensitive encodings require an explicit request until a CPU profile can
    /// prove every observable outcome for the proposed rewrite.
    pub fn allows(self, byte: u8, explicit: bool, allow_sensitive: bool, allow_jam: bool) -> bool {
        match opcode(byte).stability {
            Stability::Official => true,
            Stability::Stable => {
                matches!(self, Self::Stable | Self::Experimental)
                    || (self == Self::Manual && explicit)
            }
            Stability::Sensitive => {
                explicit
                    && (self == Self::Experimental || (self == Self::Manual && allow_sensitive))
            }
            Stability::Jam => {
                explicit && allow_jam && matches!(self, Self::Manual | Self::Experimental)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stability {
    Official,
    Stable,
    Sensitive,
    Jam,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Mode {
    Imp,
    Acc,
    Imm,
    Zp,
    ZpX,
    ZpY,
    Abs,
    AbsX,
    AbsY,
    Ind,
    IndX,
    IndY,
    Rel,
}
use Mode::*;
impl Mode {
    pub const fn bytes(self) -> u8 {
        match self {
            Imp | Acc => 1,
            Abs | AbsX | AbsY | Ind => 3,
            _ => 2,
        }
    }
    pub const fn index(self) -> Option<char> {
        match self {
            ZpX | AbsX | IndX => Some('X'),
            ZpY | AbsY | IndY => Some('Y'),
            _ => None,
        }
    }
    pub const fn absolute(self) -> Option<Mode> {
        match self {
            Zp => Some(Abs),
            ZpX => Some(AbsX),
            ZpY => Some(AbsY),
            _ => None,
        }
    }
    pub const fn zero_page(self) -> Option<Mode> {
        match self {
            Abs => Some(Zp),
            AbsX => Some(ZpX),
            AbsY => Some(ZpY),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Opcode {
    pub byte: u8,
    pub mnemonic: &'static str,
    pub mode: Mode,
    pub len: u8,
    /// JAM lists entry cycles only. Execution cannot continue without reset.
    pub cycles: u8,
    pub page_cross: bool,
    pub stability: Stability,
}

pub const fn opcode(byte: u8) -> &'static Opcode {
    &OPCODES[byte as usize]
}

impl Opcode {
    pub const fn max_cycles(self) -> u8 {
        self.cycles + self.page_cross as u8 + matches!(self.mode, Rel) as u8
    }
    pub const fn is_official(self) -> bool {
        matches!(self.stability, Stability::Official)
    }
    pub fn aliases(self) -> &'static [&'static str] {
        match self.byte {
            0x02 | 0x12 | 0x22 | 0x32 | 0x42 | 0x52 | 0x62 | 0x72 | 0x92 | 0xb2 | 0xd2 | 0xf2 => {
                &["KIL", "HLT"]
            }
            0x8b => &["ANE"],
            0xab => &["LXA", "ATX"],
            0x93 | 0x9f => &["SHA", "AXA"],
            0x9e => &["SXA"],
            0x9c => &["SYA"],
            0x9b => &["SHS", "XAS"],
            0xbb => &["LAR", "LAE"],
            0xcb => &["SBX"],
            0xeb => &["USBC"],
            0x4b => &["ASR"],
            0x0b | 0x2b => &["AAC"],
            0xe3 | 0xe7 | 0xef | 0xf3 | 0xf7 | 0xfb | 0xff => &["ISB", "INS"],
            0xc3 | 0xc7 | 0xcf | 0xd3 | 0xd7 | 0xdb | 0xdf => &["DCM"],
            0x03 | 0x07 | 0x0f | 0x13 | 0x17 | 0x1b | 0x1f => &["ASO"],
            0x43 | 0x47 | 0x4f | 0x53 | 0x57 | 0x5b | 0x5f => &["LSE"],
            0x83 | 0x87 | 0x8f | 0x97 => &["AAX"],
            0x04 | 0x14 | 0x34 | 0x44 | 0x54 | 0x64 | 0x74 | 0x80 | 0x82 | 0x89 | 0xc2 | 0xd4
            | 0xe2 | 0xf4 => &["DOP", "SKB"],
            0x0c | 0x1c | 0x3c | 0x5c | 0x7c | 0xdc | 0xfc => &["TOP", "SKW"],
            _ => &[],
        }
    }
    pub fn matches(self, name: &str) -> bool {
        self.mnemonic.eq_ignore_ascii_case(name)
            || self
                .aliases()
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(name))
    }
}

/// Resolve a mnemonic in a given mode. Prefer the documented encoding if
/// present. Use an alias or an explicit byte suffix for duplicate encodings.
pub fn lookup(name: &str, mode: Mode) -> Option<&'static Opcode> {
    encodings(name)?.get(mode)
}

const MODE_COUNT: usize = Mode::Rel as usize + 1;

/// One mnemonic entry for operands that can select among several modes.
#[derive(Debug, Clone, Copy)]
pub struct Encodings(&'static [Option<u8>; MODE_COUNT]);

impl Encodings {
    /// Return the same preferred encoding as lookup for this mode.
    pub fn get(self, mode: Mode) -> Option<&'static Opcode> {
        self.0[mode as usize].map(opcode)
    }
}

/// Resolve a canonical or alternate mnemonic once for several addressing modes.
pub fn encodings(name: &str) -> Option<Encodings> {
    use std::{collections::BTreeMap, sync::LazyLock};
    fn key(name: &str) -> Option<[u8; 4]> {
        if !(3..=4).contains(&name.len()) || !name.bytes().all(|b| b.is_ascii_alphabetic()) {
            return None;
        }
        let mut bytes = [0; 4];
        for (to, from) in bytes.iter_mut().zip(name.bytes()) {
            *to = from.to_ascii_uppercase()
        }
        Some(bytes)
    }
    static INDEX: LazyLock<BTreeMap<[u8; 4], [Option<u8>; MODE_COUNT]>> = LazyLock::new(|| {
        let mut index = BTreeMap::new();
        for op in &OPCODES {
            for name in std::iter::once(op.mnemonic).chain(op.aliases().iter().copied()) {
                let row = index
                    .entry(key(name).expect("ISA mnemonic must fit the index"))
                    .or_insert([None; MODE_COUNT]);
                let entry = &mut row[op.mode as usize];
                if entry.is_none() || op.is_official() {
                    *entry = Some(op.byte)
                }
            }
        }
        index
    });
    INDEX.get(&key(name)?).map(Encodings)
}

macro_rules! matrix {
    ($($byte:literal $name:ident $mode:ident $cycles:literal $page:ident $s:ident),+ $(,)?)=>{
        [$(Opcode{ byte:$byte, mnemonic:stringify!($name), mode:$mode, len:$mode.bytes(), cycles:$cycles, page_cross:matrix!(@ $page), stability:Stability::$s }),+]
    };
    (@ y)=>{true};
    (@ n)=>{false};
}

#[rustfmt::skip]
pub static OPCODES:[Opcode;256]=matrix![
    0x00 BRK Imp  7 n Official,
    0x01 ORA IndX 6 n Official,
    0x02 JAM Imp  2 n Jam,
    0x03 SLO IndX 8 n Stable,
    0x04 NOP Zp   3 n Stable,
    0x05 ORA Zp   3 n Official,
    0x06 ASL Zp   5 n Official,
    0x07 SLO Zp   5 n Stable,
    0x08 PHP Imp  3 n Official,
    0x09 ORA Imm  2 n Official,
    0x0a ASL Acc  2 n Official,
    0x0b ANC Imm  2 n Stable,
    0x0c NOP Abs  4 n Stable,
    0x0d ORA Abs  4 n Official,
    0x0e ASL Abs  6 n Official,
    0x0f SLO Abs  6 n Stable,
    0x10 BPL Rel  2 y Official,
    0x11 ORA IndY 5 y Official,
    0x12 JAM Imp  2 n Jam,
    0x13 SLO IndY 8 n Stable,
    0x14 NOP ZpX  4 n Stable,
    0x15 ORA ZpX  4 n Official,
    0x16 ASL ZpX  6 n Official,
    0x17 SLO ZpX  6 n Stable,
    0x18 CLC Imp  2 n Official,
    0x19 ORA AbsY 4 y Official,
    0x1a NOP Imp  2 n Stable,
    0x1b SLO AbsY 7 n Stable,
    0x1c NOP AbsX 4 y Stable,
    0x1d ORA AbsX 4 y Official,
    0x1e ASL AbsX 7 n Official,
    0x1f SLO AbsX 7 n Stable,
    0x20 JSR Abs  6 n Official,
    0x21 AND IndX 6 n Official,
    0x22 JAM Imp  2 n Jam,
    0x23 RLA IndX 8 n Stable,
    0x24 BIT Zp   3 n Official,
    0x25 AND Zp   3 n Official,
    0x26 ROL Zp   5 n Official,
    0x27 RLA Zp   5 n Stable,
    0x28 PLP Imp  4 n Official,
    0x29 AND Imm  2 n Official,
    0x2a ROL Acc  2 n Official,
    0x2b ANC Imm  2 n Stable,
    0x2c BIT Abs  4 n Official,
    0x2d AND Abs  4 n Official,
    0x2e ROL Abs  6 n Official,
    0x2f RLA Abs  6 n Stable,
    0x30 BMI Rel  2 y Official,
    0x31 AND IndY 5 y Official,
    0x32 JAM Imp  2 n Jam,
    0x33 RLA IndY 8 n Stable,
    0x34 NOP ZpX  4 n Stable,
    0x35 AND ZpX  4 n Official,
    0x36 ROL ZpX  6 n Official,
    0x37 RLA ZpX  6 n Stable,
    0x38 SEC Imp  2 n Official,
    0x39 AND AbsY 4 y Official,
    0x3a NOP Imp  2 n Stable,
    0x3b RLA AbsY 7 n Stable,
    0x3c NOP AbsX 4 y Stable,
    0x3d AND AbsX 4 y Official,
    0x3e ROL AbsX 7 n Official,
    0x3f RLA AbsX 7 n Stable,
    0x40 RTI Imp  6 n Official,
    0x41 EOR IndX 6 n Official,
    0x42 JAM Imp  2 n Jam,
    0x43 SRE IndX 8 n Stable,
    0x44 NOP Zp   3 n Stable,
    0x45 EOR Zp   3 n Official,
    0x46 LSR Zp   5 n Official,
    0x47 SRE Zp   5 n Stable,
    0x48 PHA Imp  3 n Official,
    0x49 EOR Imm  2 n Official,
    0x4a LSR Acc  2 n Official,
    0x4b ALR Imm  2 n Stable,
    0x4c JMP Abs  3 n Official,
    0x4d EOR Abs  4 n Official,
    0x4e LSR Abs  6 n Official,
    0x4f SRE Abs  6 n Stable,
    0x50 BVC Rel  2 y Official,
    0x51 EOR IndY 5 y Official,
    0x52 JAM Imp  2 n Jam,
    0x53 SRE IndY 8 n Stable,
    0x54 NOP ZpX  4 n Stable,
    0x55 EOR ZpX  4 n Official,
    0x56 LSR ZpX  6 n Official,
    0x57 SRE ZpX  6 n Stable,
    0x58 CLI Imp  2 n Official,
    0x59 EOR AbsY 4 y Official,
    0x5a NOP Imp  2 n Stable,
    0x5b SRE AbsY 7 n Stable,
    0x5c NOP AbsX 4 y Stable,
    0x5d EOR AbsX 4 y Official,
    0x5e LSR AbsX 7 n Official,
    0x5f SRE AbsX 7 n Stable,
    0x60 RTS Imp  6 n Official,
    0x61 ADC IndX 6 n Official,
    0x62 JAM Imp  2 n Jam,
    0x63 RRA IndX 8 n Stable,
    0x64 NOP Zp   3 n Stable,
    0x65 ADC Zp   3 n Official,
    0x66 ROR Zp   5 n Official,
    0x67 RRA Zp   5 n Stable,
    0x68 PLA Imp  4 n Official,
    0x69 ADC Imm  2 n Official,
    0x6a ROR Acc  2 n Official,
    0x6b ARR Imm  2 n Stable,
    0x6c JMP Ind  5 n Official,
    0x6d ADC Abs  4 n Official,
    0x6e ROR Abs  6 n Official,
    0x6f RRA Abs  6 n Stable,
    0x70 BVS Rel  2 y Official,
    0x71 ADC IndY 5 y Official,
    0x72 JAM Imp  2 n Jam,
    0x73 RRA IndY 8 n Stable,
    0x74 NOP ZpX  4 n Stable,
    0x75 ADC ZpX  4 n Official,
    0x76 ROR ZpX  6 n Official,
    0x77 RRA ZpX  6 n Stable,
    0x78 SEI Imp  2 n Official,
    0x79 ADC AbsY 4 y Official,
    0x7a NOP Imp  2 n Stable,
    0x7b RRA AbsY 7 n Stable,
    0x7c NOP AbsX 4 y Stable,
    0x7d ADC AbsX 4 y Official,
    0x7e ROR AbsX 7 n Official,
    0x7f RRA AbsX 7 n Stable,
    0x80 NOP Imm  2 n Stable,
    0x81 STA IndX 6 n Official,
    0x82 NOP Imm  2 n Stable,
    0x83 SAX IndX 6 n Stable,
    0x84 STY Zp   3 n Official,
    0x85 STA Zp   3 n Official,
    0x86 STX Zp   3 n Official,
    0x87 SAX Zp   3 n Stable,
    0x88 DEY Imp  2 n Official,
    0x89 NOP Imm  2 n Stable,
    0x8a TXA Imp  2 n Official,
    0x8b XAA Imm  2 n Sensitive,
    0x8c STY Abs  4 n Official,
    0x8d STA Abs  4 n Official,
    0x8e STX Abs  4 n Official,
    0x8f SAX Abs  4 n Stable,
    0x90 BCC Rel  2 y Official,
    0x91 STA IndY 6 n Official,
    0x92 JAM Imp  2 n Jam,
    0x93 AHX IndY 6 n Sensitive,
    0x94 STY ZpX  4 n Official,
    0x95 STA ZpX  4 n Official,
    0x96 STX ZpY  4 n Official,
    0x97 SAX ZpY  4 n Stable,
    0x98 TYA Imp  2 n Official,
    0x99 STA AbsY 5 n Official,
    0x9a TXS Imp  2 n Official,
    0x9b TAS AbsY 5 n Sensitive,
    0x9c SHY AbsX 5 n Sensitive,
    0x9d STA AbsX 5 n Official,
    0x9e SHX AbsY 5 n Sensitive,
    0x9f AHX AbsY 5 n Sensitive,
    0xa0 LDY Imm  2 n Official,
    0xa1 LDA IndX 6 n Official,
    0xa2 LDX Imm  2 n Official,
    0xa3 LAX IndX 6 n Stable,
    0xa4 LDY Zp   3 n Official,
    0xa5 LDA Zp   3 n Official,
    0xa6 LDX Zp   3 n Official,
    0xa7 LAX Zp   3 n Stable,
    0xa8 TAY Imp  2 n Official,
    0xa9 LDA Imm  2 n Official,
    0xaa TAX Imp  2 n Official,
    0xab LAX Imm  2 n Sensitive,
    0xac LDY Abs  4 n Official,
    0xad LDA Abs  4 n Official,
    0xae LDX Abs  4 n Official,
    0xaf LAX Abs  4 n Stable,
    0xb0 BCS Rel  2 y Official,
    0xb1 LDA IndY 5 y Official,
    0xb2 JAM Imp  2 n Jam,
    0xb3 LAX IndY 5 y Stable,
    0xb4 LDY ZpX  4 n Official,
    0xb5 LDA ZpX  4 n Official,
    0xb6 LDX ZpY  4 n Official,
    0xb7 LAX ZpY  4 n Stable,
    0xb8 CLV Imp  2 n Official,
    0xb9 LDA AbsY 4 y Official,
    0xba TSX Imp  2 n Official,
    0xbb LAS AbsY 4 y Sensitive,
    0xbc LDY AbsX 4 y Official,
    0xbd LDA AbsX 4 y Official,
    0xbe LDX AbsY 4 y Official,
    0xbf LAX AbsY 4 y Stable,
    0xc0 CPY Imm  2 n Official,
    0xc1 CMP IndX 6 n Official,
    0xc2 NOP Imm  2 n Stable,
    0xc3 DCP IndX 8 n Stable,
    0xc4 CPY Zp   3 n Official,
    0xc5 CMP Zp   3 n Official,
    0xc6 DEC Zp   5 n Official,
    0xc7 DCP Zp   5 n Stable,
    0xc8 INY Imp  2 n Official,
    0xc9 CMP Imm  2 n Official,
    0xca DEX Imp  2 n Official,
    0xcb AXS Imm  2 n Stable,
    0xcc CPY Abs  4 n Official,
    0xcd CMP Abs  4 n Official,
    0xce DEC Abs  6 n Official,
    0xcf DCP Abs  6 n Stable,
    0xd0 BNE Rel  2 y Official,
    0xd1 CMP IndY 5 y Official,
    0xd2 JAM Imp  2 n Jam,
    0xd3 DCP IndY 8 n Stable,
    0xd4 NOP ZpX  4 n Stable,
    0xd5 CMP ZpX  4 n Official,
    0xd6 DEC ZpX  6 n Official,
    0xd7 DCP ZpX  6 n Stable,
    0xd8 CLD Imp  2 n Official,
    0xd9 CMP AbsY 4 y Official,
    0xda NOP Imp  2 n Stable,
    0xdb DCP AbsY 7 n Stable,
    0xdc NOP AbsX 4 y Stable,
    0xdd CMP AbsX 4 y Official,
    0xde DEC AbsX 7 n Official,
    0xdf DCP AbsX 7 n Stable,
    0xe0 CPX Imm  2 n Official,
    0xe1 SBC IndX 6 n Official,
    0xe2 NOP Imm  2 n Stable,
    0xe3 ISC IndX 8 n Stable,
    0xe4 CPX Zp   3 n Official,
    0xe5 SBC Zp   3 n Official,
    0xe6 INC Zp   5 n Official,
    0xe7 ISC Zp   5 n Stable,
    0xe8 INX Imp  2 n Official,
    0xe9 SBC Imm  2 n Official,
    0xea NOP Imp  2 n Official,
    0xeb SBC Imm  2 n Stable,
    0xec CPX Abs  4 n Official,
    0xed SBC Abs  4 n Official,
    0xee INC Abs  6 n Official,
    0xef ISC Abs  6 n Stable,
    0xf0 BEQ Rel  2 y Official,
    0xf1 SBC IndY 5 y Official,
    0xf2 JAM Imp  2 n Jam,
    0xf3 ISC IndY 8 n Stable,
    0xf4 NOP ZpX  4 n Stable,
    0xf5 SBC ZpX  4 n Official,
    0xf6 INC ZpX  6 n Official,
    0xf7 ISC ZpX  6 n Stable,
    0xf8 SED Imp  2 n Official,
    0xf9 SBC AbsY 4 y Official,
    0xfa NOP Imp  2 n Stable,
    0xfb ISC AbsY 7 n Stable,
    0xfc NOP AbsX 4 y Stable,
    0xfd SBC AbsX 4 y Official,
    0xfe INC AbsX 7 n Official,
    0xff ISC AbsX 7 n Stable,
];

mod metadata;
pub use metadata::{Access, Details, HaltReads};
mod timing;
pub use timing::Timing;
mod step;
pub use step::{Bus, Cpu, Halt, MaskProfile, Step};
