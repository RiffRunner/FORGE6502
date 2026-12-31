//! Native relocatable assembler and cartridge linker for FORGE6502.
pub use forge_isa::{Access, Mode, OPCODES, Opcode, Policy, Stability, opcode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub mapper: u16,
    /// NES 2.0 board variant. Zero keeps the existing unspecified behavior.
    #[serde(skip_serializing_if = "is_unspecified")]
    pub submapper: u8,
    pub prg_kib: usize,
    pub chr_kib: usize,
    pub region: String,
    pub mirroring: String,
    pub battery: bool,
    pub nes2: bool,
    pub policy: Policy,
    pub allow_sensitive: bool,
    pub allow_jam: bool,
    pub relax: bool,
}
fn is_unspecified(value: &u8) -> bool {
    *value == 0
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mapper: 0,
            submapper: 0,
            prg_kib: 32,
            chr_kib: 8,
            region: "ntsc".into(),
            mirroring: "horizontal".into(),
            battery: false,
            nes2: false,
            policy: Policy::Stable,
            allow_sensitive: false,
            allow_jam: false,
            relax: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Error {
    pub code: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub message: String,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}: {} {}",
            self.file, self.line, self.column, self.code, self.message
        )
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Image {
    pub rom: Vec<u8>,
    pub symbols: BTreeMap<String, u16>,
    pub listing: Vec<Line>,
    pub warnings: Vec<String>,
    pub prg_used: usize,
    /// An explicitly chosen byte for unoccupied PRG. Absent means $FF.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prg_fill: Option<u8>,
    pub chr_used: usize,
    pub symbol_banks: BTreeMap<String, usize>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "limits::bounded_vec::<_,_,{memory::MAX_RAM_RANGES}>"
    )]
    pub ram_allocations: Vec<RamAllocation>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "limits::bounded_vec::<_,_,{memory::MAX_RAM_RANGES}>"
    )]
    pub ram_views: Vec<RamView>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "limits::bounded_vec::<_,_,{limits::MAX_NODES}>"
    )]
    pub rom_allocations: Vec<RomAllocation>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Line {
    pub file: String,
    pub line: usize,
    pub bank: usize,
    pub addr: u16,
    pub bytes: Vec<u8>,
    pub cycles: u8,
    pub code: bool,
    pub chr: bool,
    pub offset: usize,
    /// True only for native assembly or an explicit compiler inline block.
    #[serde(default)]
    pub explicit: bool,
    #[serde(default)]
    pub local_policy: Option<Policy>,
}

mod archive;
mod cycles;
pub use cycles::{CycleBounds, KnownBits, RegisterFacts, analyze_cycles};
mod disasm;
mod expr;
mod farcall;
mod layout;
mod limits;
mod mapped;
mod mapper;
use mapped::{MAX_MAPPINGS, MappedArea, MappedSegment};
mod memory;
mod native;
pub use memory::{
    BankUsage, Gap, MemoryMap, RamAllocation, RamView, RegionUsage, RomAllocation, Segment,
    SegmentKind,
};
pub use native::{native_config, native_from_debug};
mod parser;
mod profile;
pub use profile::{
    BranchFeedback, BranchMap, PlacementHint, PlacementProfile, ProfileAudit, ProfileBranch,
};
mod verify;
pub use archive::{
    BudgetAudit, BudgetCall, BudgetFarcall, ConstraintAudit, JointAudit, Library, LinkAudit,
    LinkTrigger, MemberAudit, PlacementAudit, PlacementCost, Relocation, RoutineAudit,
    SectionAudit, SelectedMembers, SlideAudit, link_executable_with_search,
    link_executable_with_search_checked, link_executable_with_search_profiled, link_with_audit,
    link_with_libraries, link_with_search, link_with_search_checked, link_with_search_profiled,
    link_with_selection,
};
pub use disasm::{decode, disassemble};
use expr::Expr;
pub use layout::{link, link_executable};
pub use mapper::{MAPPERS, Mapper, mapper};
pub use parser::{
    DependencyTarget, assemble, assemble_generated, dependency_path, include_path, overlay_path,
};
pub use verify::{Compatibility, EncodingCount, Verification};

type Values = BTreeMap<String, i64>;
type Banks = BTreeMap<String, Origin>;

/// A CPU address alone loses the bank and even the address space of a
/// symbol. Keep that provenance across equates and expression folding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    Scalar,
    Prg(usize),
    Chr(usize),
    Mixed,
}
impl Origin {
    fn bank(self) -> Option<usize> {
        match self {
            Self::Prg(id) | Self::Chr(id) => Some(id),
            Self::Scalar | Self::Mixed => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Object {
    pub version: u32,
    pub name: String,
    #[serde(deserialize_with = "limits::bounded_vec::<_,_,{limits::MAX_DEPENDENCIES}>")]
    pub dependencies: Vec<String>,
    /// Original UTF-8 bytes, keyed by the exact filename used for source
    /// rows. Generated root text belongs to the higher-level frontend.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "limits::source_revisions"
    )]
    pub source_crc32: BTreeMap<String, String>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "limits::bounded_vec::<_,_,{memory::MAX_RAM_RANGES}>"
    )]
    allocations: Vec<RamAllocation>,
    #[serde(deserialize_with = "limits::bounded_vec::<_,_,{limits::MAX_NODES}>")]
    nodes: Vec<Node>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    file: String,
    line: usize,
    column: usize,
}

impl Source {
    fn err(&self, code: &str, message: impl Into<String>) -> Error {
        Error {
            code: code.into(),
            file: self.file.clone(),
            line: self.line,
            column: self.column,
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    source: Source,
    kind: Kind,
}

/// An opt-in indivisible region. The assembler retains constraints rather
/// than baking addresses into the object before its peers are selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackRegion {
    Fixed,
    Dmc,
    Switch,
    SwitchA,
    Chr,
    Zp,
    Ram,
    Xram,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackSpec {
    region: PackRegion,
    alignment: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bank: Option<usize>,
    page: bool,
    #[serde(default)]
    discard: bool,
}

/// ca65's longbranch macros expand unresolved names immediately. A known
/// label may use the short form only for a backward distance up to 127.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum LongBranch {
    Always,
    Backward,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Kind {
    Label(String),
    Equ(String, Expr),
    Instruction {
        byte: u8,
        operand: Option<Expr>,
        short: Option<u8>,
        explicit: bool,
        policy: Option<Policy>,
        exact: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        longbranch: Option<LongBranch>,
    },
    Data {
        width: u8,
        #[serde(deserialize_with = "limits::bounded_vec::<_,_,32768>")]
        exprs: Vec<Expr>,
    },
    Bytes(#[serde(deserialize_with = "limits::bounded_vec::<_,_,16777216>")] Vec<u8>),
    Reserve {
        size: Expr,
        fill: Expr,
        align: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<String>,
    },
    Org(Expr),
    /// Opt-in PRG origin interval, inclusive CPU addresses in one bank.
    Slide {
        first: u16,
        last: u16,
    },
    Bank(Expr, Option<Expr>),
    Chr(Expr, Option<Expr>),
    Segment(String),
    Mapped(MappedSegment),
    PushSegment,
    PopSegment,
    Pack(PackSpec),
    EndPack,
    Retain(String),
    Vectors([Expr; 3]),
    PrgFill(u8),
    /// CNROM CHR selection, or a UxROM PRG selection with its ZP shadow.
    /// Both write through the immediate byte of their own LDA.
    BankSelect {
        bank: Expr,
        shadow: Option<Expr>,
        policy: Option<Policy>,
    },
    FarCall {
        target: String,
        shadow: Expr,
        mapper: u16,
        mode: u8,
    },
    Assert(Expr, String),
    Budget(Expr),
    EndBudget,
}

fn check_policy(
    config: &Config,
    policy: Option<Policy>,
    byte: u8,
    explicit: bool,
) -> Result<(), String> {
    for p in [Some(config.policy), policy].into_iter().flatten() {
        if !p.allows(byte, explicit, config.allow_sensitive, config.allow_jam) {
            let op = opcode(byte);
            let hint = match op.stability {
                Stability::Official => "check opcode selection",
                Stability::Stable => {
                    "choose stable or explicitly request this encoding under manual"
                }
                Stability::Sensitive => {
                    "requires explicit manual acknowledgement or experimental mode"
                }
                Stability::Jam => {
                    "requires an explicit JAM under manual or experimental and --allow-jam"
                }
            };
            return Err(format!(
                "{} ${byte:02X} is not permitted under {p} ({hint})",
                op.mnemonic
            ));
        }
    }
    Ok(())
}
