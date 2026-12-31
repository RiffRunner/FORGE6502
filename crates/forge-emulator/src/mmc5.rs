//! Explicit NES 2.0 ELROM-style geometry. No external RAM or extra
//! nametable chip. Other ExROM boards require different RAM decoding.
use serde_json::{Value, json};
use tetanes_core::{
    cart::{NesHeader, NesVariant},
    mapper::{
        Exrom,
        m005_exrom::{ChrBank, ExRamMode, NametableMapping},
    },
    ppu::Mirroring,
};

pub(super) fn check(header: &NesHeader, prg: usize, chr: usize, rom: &[u8]) -> Result<(), String> {
    if header.mapper_num != 5 {
        return Ok(());
    }
    if !matches!(header.variant, NesVariant::Nes2) || header.submapper_num != 0 {
        return Err(
            "mapper 5 requires NES 2.0 submapper 0 with explicit ROM-only ELROM sizes".into(),
        );
    }
    if header.flags & 0x3e != 0 {
        return Err("mapper 5 ELROM requires a standard NES cartridge without a battery, trainer or four-screen flag".into());
    }
    if header.prg_ram_shift != 0 || header.chr_ram_shift != 0 {
        return Err("mapper 5 ELROM has no external PRG-RAM, CHR-RAM or NVRAM. Set NES 2.0 bytes 10 and 11 to zero.".into());
    }
    if !(matches!(header.prg_rom_banks, 8 | 16 | 32)
        && matches!(header.chr_rom_banks, 16 | 32 | 64))
    {
        return Err(format!(
            "unsupported mapper 5 ELROM sizes ({} KiB PRG and {} KiB CHR). Choose 128, 256 or 512 KiB independently for PRG-ROM and CHR-ROM.",
            prg / 1024,
            chr / 1024
        ));
    }
    if rom.len() != 16 + prg + chr || rom[14] != 0 {
        return Err(format!(
            "mapper 5 ELROM requires exactly {} bytes with no trainer, trailing data or miscellaneous ROMs",
            16 + prg + chr
        ));
    }
    Ok(())
}

pub(super) fn registers(board: &Exrom) -> Value {
    let regs = &board.regs;
    let name = |set| match set {
        ChrBank::Spr => "a",
        ChrBank::Bg => "b",
    };
    json!({
        "kind":"mmc5", "model":"elrom", "submapper":0, "ram_model":"absent",
        "prg_mode":regs.prg_mode as u8, "prg_banks":regs.prg_banks,
        "chr_mode":regs.chr_mode as u8, "chr_hi":regs.chr_hi >> 8,
        "chr_latches_1k":&regs.chr_banks[..12],
        "chr_set":name(board.chr_set), "last_chr_write":name(board.last_chr_write),
        "sprite_8x16":board.ppu_status.sprite8x16,
        "nametable_control":regs.nametable_mapping.mode,
        "exram_mode":regs.exram_mode.bits, "exram_bytes":1024,
        "irq_target":regs.irq_scanline,"irq_enabled":regs.irq_enabled,
        "irq_pending":board.irq_state.pending, "in_frame":board.irq_state.in_frame,
        "scanline":board.ppu_status.scanline
    })
}

/// The mapper observes PPU reads and clocks its own expansion channels.
/// Protect their table indices as well as the CPU's bank register widths.
pub(super) fn valid_checkpoint(current: &Exrom, saved: &Exrom) -> bool {
    let r = &saved.regs;
    let p = &saved.ppu_status;
    let i = &saved.irq_state;
    // Mapper 5 uses FourScreen as a reporting label for arbitrary $5105
    // sources. This is independent of the cartridge's four-screen flag.
    let mut nt = NametableMapping::new();
    nt.set(r.nametable_mapping.mode);
    let valid_nt = match nt.mode {
        // Before the first write the core reports the initial header.
        0 => matches!(
            saved.mirroring,
            Mirroring::SingleScreenA | Mirroring::Vertical | Mirroring::Horizontal
        ),
        0x55 => saved.mirroring == Mirroring::SingleScreenB,
        0x44 => saved.mirroring == Mirroring::Vertical,
        0x50 => saved.mirroring == Mirroring::Horizontal,
        _ => saved.mirroring == Mirroring::FourScreen,
    };
    let mut ex = ExRamMode::new();
    ex.set(r.exram_mode.bits);
    current.region == saved.region
        && valid_nt
        && nt.select == r.nametable_mapping.select
        && r.prg_banks.iter().all(|v| *v <= 0xff)
        && r.prg_ram_protect.iter().all(|v| *v <= 3)
        && r.chr_hi & !0x300 == 0
        && r.chr_banks.iter().all(|v| *v <= 0x3ff)
        && r.chr_banks[8..12] == r.chr_banks[12..16]
        && r.exram_mode.bits == ex.bits
        && r.exram_mode.attr == ex.attr
        && r.exram_mode.rw == ex.rw
        // At startup nametable mode is disabled until the first $5104 write.
        && (ex.bits == 0 || r.exram_mode.nametable == ex.nametable)
        && r.fill.attr <= 3
        && r.vsplit.tile_addr < 1024
        && r.vsplit.tile < 32
        && r.irq_scanline <= 255
        && p.idle_count < 3
        && p.scanline <= 255
        && i.match_count <= 2
        && i.prev_addr.is_none_or(|v| v < 0x3f00)
        && saved.tile_cache < 1024
        && saved.pulse_timer.is_finite()
        && (0.0..=8000.0).contains(&saved.pulse_timer)
        && saved.dmc_mode <= 1
        && saved.dmc.region == current.dmc.region
        && !saved.dmc.dma_pending
        && saved.dmc.bytes_remaining == 0
        && saved.dmc.output_level <= 127
        && (1..=8).contains(&saved.dmc.bits_remaining)
        && [&saved.pulse1, &saved.pulse2].iter().all(|pulse| {
            pulse.duty < 4
                && pulse.duty_cycle < 8
                && pulse.sweep.shift < 8
                && pulse.sweep.period <= 8
                && pulse.real_period <= 0x7ff
                && pulse.timer.period <= 0xfff
                && pulse.envelope.counter <= 15
                && pulse.envelope.volume <= 15
        })
}
