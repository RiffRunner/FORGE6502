//! Explicit NES 2.0 mapper 21:1. Legacy VRC ROMs can still run through
//! the core's ordinary mapper lookup without advertising this profile.
use serde_json::{Value, json};
use tetanes_core::{
    cart::{NesHeader, NesVariant},
    mapper::{Vrc24, Vrc24Revision},
    ppu::Mirroring,
};

pub(super) fn check(h: &NesHeader, prg: usize, chr: usize, rom: &[u8]) -> Result<(), String> {
    if h.mapper_num != 21 || h.submapper_num != 1 || !matches!(h.variant, NesVariant::Nes2) {
        return Ok(());
    }
    if prg > 256 * 1024 || chr > 512 * 1024 {
        return Err(format!(
            "mapper 21:1 VRC4a selects at most 256 KiB PRG-ROM and 512 KiB CHR-ROM, declared {} KiB PRG and {} KiB CHR",
            prg / 1024,
            chr / 1024
        ));
    }
    if chr == 0 && h.chr_ram_shift == 0 {
        return Err(
            "mapper 21:1 declares no CHR storage. For ROM-only VRC4a provide 8 to 512 KiB CHR-ROM."
                .into(),
        );
    }
    if h.vrc4a_rom_only() && (rom.len() != 16 + prg + chr || rom[14] != 0) {
        return Err(format!(
            "mapper 21:1 ROM-only VRC4a requires exactly {} bytes and no miscellaneous ROMs",
            16 + prg + chr
        ));
    }
    Ok(())
}

pub(super) fn exact(board: &Vrc24) -> bool {
    board.revision == Vrc24Revision::Vrc4a && board.select == Vrc24Revision::Vrc4a.select_lines()
}

pub(super) fn registers(board: &Vrc24, absent: bool) -> Value {
    let irq = &board.irq;
    json!({
        "kind":"vrc4a", "submapper":1, "select_lines":board.select,
        "prg_mode":u8::from(board.prg_swap), "prg_banks":board.prg_banks,
        "chr_latches_1k":board.chr_banks,
        "ram_model":if absent { "absent" } else { "legacy" },
        "wram_enabled":board.wram_enabled,
        "irq_latch":irq.reload, "irq_counter":irq.counter, "irq_prescaler":irq.prescalar_counter,
        "irq_enabled":irq.enabled, "irq_pending":irq.irq_pending,
        "irq_enable_after_ack":irq.enabled_after_ack, "irq_cycle_mode":irq.cycle_mode
    })
}

pub(super) fn valid_checkpoint(board: &Vrc24, saved: &Vrc24) -> bool {
    board.revision == saved.revision
        && board.select == saved.select
        && saved.prg_banks.iter().all(|&n| n <= 31)
        && saved.chr_banks.iter().all(|&n| n <= 511)
        && (0..=341).contains(&saved.irq.prescalar_counter)
        && !saved.latch
        && (saved.mirroring != Mirroring::FourScreen || board.mirroring == Mirroring::FourScreen)
}
