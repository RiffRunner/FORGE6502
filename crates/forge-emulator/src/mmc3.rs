//! Mapper 4 and SL-5020B have different CHR wiring. Sharing an IRQ
//! counter does not give an MMC3 cartridge a ninth CHR bank bit.
use crate::Machine;
use serde_json::{Value, json};
use tetanes_core::{
    cart::{NesHeader, NesVariant},
    mapper::Mapper,
    memory::Src,
};

const PRG_LIMIT: usize = 64 * 8192;
const CHR_LIMIT: usize = 256 * 1024;

fn chr_storage(shift: u8) -> usize {
    // NES 2.0 uses separate low (volatile) and high (battery) nibbles.
    let size = |n: u8| if n == 0 { 0 } else { 64usize << n };
    size(shift & 15) + size(shift >> 4)
}

pub(super) fn check(header: &NesHeader, prg: usize, chr: usize, rom: &[u8]) -> Result<(), String> {
    if header.mapper_num == 12 {
        if !matches!(header.variant, NesVariant::Nes2) || header.submapper_num != 0 {
            return Err("SL-5020B requires NES 2.0 mapper 12:0. Mapper 12:1 is the unrelated Magic Card 4M and is unsupported.".into());
        }
        if !header.sl5020b_rom_only() || rom[14] != 0 || rom.len() != 16 + prg + chr {
            return Err("Supported SL-5020B (12:0) images require exactly 512 KiB PRG-ROM and 512 KiB CHR-ROM, no PRG/CHR RAM or battery, standard two-screen mirroring, and no trainer or additional ROMs.".into());
        }
        return Ok(());
    }
    if header.mapper_num != 4 {
        return Ok(());
    }
    // Reject by the declared size before any allocation or attempt to
    // read a truncated image. Masking excess banks can hide bad assets.
    if prg > PRG_LIMIT {
        return Err(format!(
            "mapper 4 declares {} KiB PRG-ROM. Standard MMC3/MMC6 selects at most 512 KiB (64 banks of 8 KiB). Reduce PRG or use a board with documented extended banking.",
            prg / 1024
        ));
    }
    if chr > CHR_LIMIT {
        return Err(format!(
            "mapper 4 declares {} KiB CHR-ROM. Standard MMC3/MMC6 can select at most 256 KiB (256 banks of 1 KiB). Limit CHR-ROM to 256 KiB or store graphics in PRG and upload to CHR-RAM with zero CHR-ROM (NES 2.0 byte 11 = $07 for 8 KiB).",
            chr / 1024
        ));
    }
    if chr == 0 && header.chr_ram_shift == 0 && matches!(header.variant, NesVariant::Nes2) {
        return Err(
            "mapper 4 NES 2.0 image declares no CHR storage. Set byte 11 = $07 for 8 KiB CHR-RAM with zero CHR-ROM or supply CHR-ROM."
                .into(),
        );
    }
    if chr != 0 && header.chr_ram_shift != 0 {
        return Err(
            "mapper 4 cannot select both CHR-ROM and separate CHR-RAM or CHR-NVRAM. Use a single CHR source or a board with a documented source selector."
                .into(),
        );
    }
    // Older saves include file-only NVRAM bytes above the mapper limit.
    // Keep those files loadable and label their unreachable portion.
    let shift = header.chr_ram_shift;
    if shift & 15 != 0 && chr_storage(shift) > CHR_LIMIT {
        return Err(format!(
            "mapper 4 declares {} total bytes of CHR-RAM and CHR-NVRAM. Standard MMC3/MMC6 can select at most 256 KiB. Use NES 2.0 byte 11 = $07 for an 8 KiB board.",
            chr_storage(shift)
        ));
    }
    Ok(())
}

impl Machine {
    /// Separate CPU/PPU windows from backing storage and banking limits.
    /// The reported sizes describe this loaded image, not a flash chip.
    pub(super) fn mmc3_memory(&self) -> Value {
        let memory = &self.deck.bus().memory;
        let prg = memory.region_ref(Src::PrgRom).len();
        let chr = memory.region_ref(Src::Chr).len();
        let outer = match &self.deck.bus().mapper {
            Mapper::Txrom(board) if board.sl5020b() => board.outer_chr,
            _ => None,
        };
        let limit = if outer.is_some() {
            2 * CHR_LIMIT
        } else {
            CHR_LIMIT
        };
        let visible = chr.min(limit);
        let declared = (self.chr_ram_shift != 0).then(|| chr_storage(self.chr_ram_shift));
        let limitation = if chr > visible {
            Some(
                "Battery storage beyond 256 KiB cannot be selected through mapper 4 CHR registers.",
            )
        } else if declared.is_some_and(|size| size < chr) {
            Some(
                "The core pads CHR-RAM below 8 KiB to a full 8 KiB. Smaller board mirroring is unverified.",
            )
        } else {
            None
        };
        let mut layout = json!({
            "prg_rom_bytes":prg,
            "prg_limit_bytes":PRG_LIMIT,
            "prg_banks_8k":prg / 8192,
            "chr_rom_bytes":if self.chr_ram {0} else {chr},
            "chr_ram_bytes":if self.chr_ram {chr} else {0},
            "chr_declared_ram_bytes":declared,
            "chr_limit_bytes":limit,
            "chr_window_bytes":8192,
            "chr_addressable_bytes":visible,
            "chr_banks_1k":visible / 1024,
            "chr_unmapped_bytes":chr - visible,
            "limitation":limitation
        });
        if let Some(value) = outer {
            layout["outer_chr"] = json!(value);
        }
        layout
    }
}
