//! Native placement contracts for user-defined ca65 segment names.
use super::*;
pub(crate) const MAX_MAPPINGS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum MappedArea {
    Prg,
    Zp,
    Ram,
    Xram,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MappedSegment {
    pub name: String,
    pub area: MappedArea,
    pub bank: usize,
    pub start: usize,
    pub end: usize,
}

impl MappedSegment {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let name = &self.name;
        if !expr::valid_name(name)
            || name.starts_with(['@', '.'])
            || name.bytes().any(|b| b.is_ascii_lowercase())
            || name
                .strip_prefix("BANK")
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
            || matches!(
                name.as_str(),
                "CODE"
                    | "RODATA"
                    | "DATA"
                    | "PRG"
                    | "STARTUP"
                    | "BSS"
                    | "RAM"
                    | "XRAM"
                    | "SRAM"
                    | "ZEROPAGE"
                    | "ZP"
                    | "CHR"
                    | "CHARS"
                    | "VECTORS"
            )
        {
            return Err("custom segment requires a distinct non-reserved name".into());
        }
        let (lo, hi) = match self.area {
            MappedArea::Zp => (0, 0x100),
            MappedArea::Ram => (0x200, 0x800),
            MappedArea::Xram => (0x6000, 0x8000),
            MappedArea::Prg => (0x8000, 0x10000),
        };
        if self.start < lo
            || self.start >= self.end
            || self.end > hi
            || self.bank >= 64
            || self.area != MappedArea::Prg && self.bank != 0
        {
            return Err(format!("invalid fixed placement for segment '{name}'"));
        }
        Ok(())
    }
}
