//! Deterministic headless NES execution for FORGE6502 and Probe.
//!
//! A step runs one instruction through its final cycle, including any DMA
//! stalls and interrupt entry. Host observations never trigger I/O reads.
#![forbid(unsafe_code)]

mod branches;
mod bus_trace;
pub use bus_trace::{BusConfig, BusEvent, BusFilter, DmcOverlap};
mod debug;
#[cfg(test)]
mod differential;
mod guards;
mod inspect;
mod media;
mod mmc3;
mod mmc5;
mod nvram;
mod profile;
mod state;
mod vrc4a;

pub use debug::{CallInfo, Condition, DebugCheckpoint, Watchpoint};
pub use inspect::Snapshot;
pub use media::{AudioStats, FrameDigest};
pub use nvram::MAX_SRAM_BYTES;
pub use profile::StepTiming;
/// NTSC VBlank from PPU 241:1 to pre-render 261:1, before any CPU latency.
pub const NTSC_VBLANK_DOTS: u64 = 20 * 341;
use serde::Serialize;
use tetanes_core::{
    cart::NesHeader,
    cpu::{Status, instr::AddrMode},
    debug::{Breakpoint, FrameKind},
    input::JoypadBtnState,
    mapper::{Mapper, MapperRevision, Mmc3Revision},
    memory::{PAGE_SIZE, Src},
    prelude::*,
    video::VideoFilter,
};

pub const WIDTH: usize = 256;
pub const HEIGHT: usize = 240;
pub const SAMPLE_RATE: u32 = 44_100;
/// Upper bound for host readers. NES 2.0 linear-size fields represent
/// fewer than 4096 PRG units and fewer than 4096 CHR units each.
pub const MAX_ROM_BYTES: usize = 16 + 4096 * (16_384 + 8_192);
pub const MAX_STATE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct CpuState {
    pub pc: u16,
    pub a: u8,
    pub x: u8,
    pub y: u8,
    pub sp: u8,
    pub p: u8,
    pub cycles: u64,
    pub frame: u64,
    pub scanline: u16,
    pub dot: u16,
    pub halted: bool,
}

/// A machine owns the loaded ROM, CPU/PPU/APU, mapper memory and both inputs.
/// No file I/O is implicit. The caller decides when battery RAM is persisted.
pub struct Machine {
    deck: ControlDeck,
    mapper: u16,
    submapper: u8,
    rom_crc: u32,
    lxa_mask: u8,
    phase: u8,
    mesen_origin: bool,
    mesen_nmi_polling: bool,
    // Only register state for the supported board families. ROM
    // and RAM remain owned by the live deck.
    power_on_mapper: Option<Box<tetanes_core::mapper::Mapper>>,
    chr_ram: bool,
    chr_ram_shift: u8,
    nvram: Option<nvram::NvRam>,
    cycles: u64,
    frame: u64,
    instructions: u64,
    audio: Vec<f32>,
    watches: Vec<Breakpoint>,
    watch_specs: Vec<Watchpoint>,
    bus_trace: Option<Box<bus_trace::Trace>>,
}

impl Machine {
    /// Pick the video region declared by the cartridge. Power-up RAM is
    /// deterministically zeroed, which makes repeated test runs comparable.
    pub fn new(rom: &[u8]) -> Result<Self, String> {
        Self::with_region(rom, "auto")
    }

    pub fn with_region(rom: &[u8], region: &str) -> Result<Self, String> {
        Self::with_region_phase(rom, region, 0)
    }

    /// Advance the PPU by an initial offset in master ticks after the
    /// normal seven CPU reset cycles. This setting models sensitivity to
    /// startup alignment and does not add CPU, APU or DMA cycles.
    pub fn with_region_phase(rom: &[u8], region: &str, phase: u8) -> Result<Self, String> {
        Self::with_timing(rom, region, phase, "native")
    }

    /// Choose the PPU and APU startup convention before applying a PPU
    /// phase. "native" preserves FORGE's seven reset cycles. "mesen"
    /// reproduces the initial PPU field, clock origin, first DMC and
    /// noise ticks, and triangle reset from Mesen 2.1.1. Both models
    /// report seven CPU cycles.
    /// This control serves differential tests between software models.
    pub fn with_timing(rom: &[u8], region: &str, phase: u8, origin: &str) -> Result<Self, String> {
        let mesen_origin = match origin {
            "native" => false,
            "mesen" => true,
            _ => {
                return Err(format!(
                    "unknown startup origin {origin:?}, expected native or mesen"
                ));
            }
        };
        if rom.len() > MAX_ROM_BYTES {
            return Err("cartridge exceeds the 96 MiB linear-size limit".into());
        }
        let header = NesHeader::load(&mut &rom[..]).map_err(|e| e.to_string())?;
        if rom[7] & 12 == 8 && (rom[9] & 15 == 15 || rom[9] >> 4 == 15) {
            return Err("NES 2.0 exponent/multiplier ROM sizes are unsupported".into());
        }
        let prg = usize::from(header.prg_rom_banks) * 16384;
        let chr = usize::from(header.chr_rom_banks) * 8192;
        mmc3::check(&header, prg, chr, rom)?;
        mmc5::check(&header, prg, chr, rom)?;
        vrc4a::check(&header, prg, chr, rom)?;
        if prg == 0 || rom.len() < 16 + prg + chr {
            return Err(format!(
                "invalid cartridge length: {} bytes for {prg} PRG and {chr} CHR",
                rom.len()
            ));
        }
        let region = match region {
            "auto" if rom[7] & 12 == 0 && rom[9] & 1 == 1 => NesRegion::Pal,
            "auto" => NesRegion::Auto,
            "ntsc" => NesRegion::Ntsc,
            "pal" => NesRegion::Pal,
            "dendy" => NesRegion::Dendy,
            _ => return Err(format!("unknown NES region {region:?}")),
        };
        let cfg = Config::default()
            .with_region(region)
            .with_sram_dir(None)
            .with_ram_state(RamState::AllZeros)
            .with_filter(VideoFilter::Pixellate);
        let mut deck = ControlDeck::with_config(cfg);
        deck.load_rom("forge", &mut &rom[..])
            .map_err(|e| e.to_string())?;
        deck.set_sample_rate(SAMPLE_RATE as f32);
        deck.set_pc_history(Some(128));
        deck.set_call_stack(true);
        deck.bus_mut().cpu.lxa_mask = Some(0xee);
        let cycles = u64::from(deck.bus().cpu.cycle);
        if header.mapper_num == 5
            && (!matches!(&deck.bus().mapper, Mapper::Exrom(_))
                || !deck.bus().memory.region_ref(Src::PrgRam).is_empty())
        {
            return Err("loaded cartridge does not match the declared ROM-only MMC5 board".into());
        }
        let vrc4a = header.vrc4a_rom_only();
        if vrc4a
            && (!matches!(&deck.bus().mapper, Mapper::Vrc24(board) if vrc4a::exact(board))
                || !deck.bus().memory.region_ref(Src::PrgRam).is_empty())
        {
            return Err("loaded cartridge does not match the declared ROM-only VRC4a board".into());
        }
        if header.mapper_num == 12
            && (!matches!(&deck.bus().mapper, Mapper::Txrom(board) if board.sl5020b() && board.outer_chr == Some(0))
                || !deck.bus().memory.region_ref(Src::PrgRam).is_empty())
        {
            return Err("loaded cartridge does not match the SL-5020B ROM-only board".into());
        }
        let power_on_mapper = (matches!(header.mapper_num, 0..=5 | 7 | 12) || vrc4a)
            .then(|| Box::new(deck.bus().mapper.clone()));
        let nvram = nvram::NvRam::from_header(&header, &deck.bus().memory)?;
        let mut machine = Self {
            deck,
            power_on_mapper,
            nvram,
            chr_ram: chr == 0,
            chr_ram_shift: header.chr_ram_shift,
            mapper: header.mapper_num,
            submapper: header.submapper_num,
            rom_crc: crc32fast::hash(rom),
            lxa_mask: 0xee,
            phase,
            mesen_origin,
            mesen_nmi_polling: false,
            cycles,
            frame: 0,
            instructions: 0,
            audio: Vec::with_capacity(1024),
            watches: Vec::new(),
            watch_specs: Vec::new(),
            bus_trace: None,
        };
        let period = machine.phase_period();
        if phase >= period {
            return Err(format!(
                "phase {phase} outside 0..={} master ticks for {:?}",
                period - 1,
                machine.deck.region()
            ));
        }
        // NES 2.0 004:4 and 012:0 use revision A IRQ behavior. The core's
        // default for unqualified 004:0 headers remains the B/C model.
        if machine.mmc3_default_revision() == Some("a") {
            machine.set_mmc3_revision("a")?;
        }
        machine.apply_power_on_phase();
        Ok(machine)
    }

    /// Initial master-tick offset, preserved by hard reset and checkpoints.
    pub fn phase(&self) -> u8 {
        self.phase
    }

    /// One CPU cycle in master ticks (NTSC 12, PAL 16, Dendy 15).
    pub fn phase_period(&self) -> u8 {
        let cpu = &self.deck.bus().cpu;
        cpu.start_cycles + cpu.end_cycles
    }

    /// Startup PPU and APU convention. Phase is relative to the PPU origin.
    pub fn origin(&self) -> &'static str {
        if self.mesen_origin { "mesen" } else { "native" }
    }

    /// Select undriven controller pins and repeated DMA read clocks.
    /// This does not change region, controller devices or microphone input.
    pub fn set_pad_wiring(&mut self, mode: &str) -> Result<(), String> {
        use tetanes_core::input::PadWiring;
        let wiring = match mode {
            "nes001" => PadWiring::Nes001,
            "nes101" => PadWiring::Nes101,
            "famicom" => PadWiring::Famicom,
            "hvc001" => PadWiring::Hvc001,
            _ => {
                return Err(format!(
                    "invalid pad wiring {mode:?}, expected nes001, nes101, famicom or hvc001"
                ));
            }
        };
        if self.instructions != 0 {
            return Err("choose pad wiring before the first instruction".into());
        }
        self.deck.bus_mut().input.pad_wiring = wiring;
        Ok(())
    }

    /// Effective controller open-bus profile on this console.
    pub fn pad_wiring(&self) -> &'static str {
        self.deck.bus().input.pad_wiring.name()
    }

    /// Select the RP2C07A OAM refresh counter or the Mesen 2.1.1
    /// evaluation model. Only PAL has the extra refresh interval.
    /// Configure before the first instruction or after either reset.
    pub fn set_pal_oam(&mut self, mode: &str) -> Result<(), String> {
        let mesen = match mode {
            "counter" => false,
            "mesen" => true,
            _ => {
                return Err(format!(
                    "unknown PAL OAM mode {mode:?}, expected counter or mesen"
                ));
            }
        };
        if !self.deck.region().is_pal() {
            return Err("PAL OAM mode requires the PAL timing region".into());
        }
        if self.instructions != 0 {
            return Err("choose the PAL OAM mode before the first instruction".into());
        }
        self.deck.bus_mut().ppu.mesen_pal_oam = mesen;
        Ok(())
    }

    /// Current forced OAM refresh model. Absent on NTSC and Dendy.
    pub fn pal_oam(&self) -> Option<&'static str> {
        self.deck
            .region()
            .is_pal()
            .then_some(if self.deck.bus().ppu.mesen_pal_oam {
                "mesen"
            } else {
                "counter"
            })
    }

    /// Enable CPU write inhibition for PPUCTRL, PPUMASK, PPUSCROLL
    /// and PPUADDR until dot 1 of the first prerender line. Ordinary
    /// writes still drive the bus. This profile is opt-in and persists
    /// across console reset and power cycles.
    pub fn set_ppu_warmup(&mut self, enabled: bool) -> Result<(), String> {
        if self.ppu_warmup() == enabled {
            return Ok(());
        }
        if self.instructions != 0 || self.cycles != 7 {
            return Err("choose PPU warmup before the first instruction or reset first".into());
        }
        self.deck.set_emulate_ppu_warmup(enabled);
        let ppu = &mut self.deck.bus_mut().ppu;
        ppu.reset_signal = enabled;
        if enabled {
            // The temporary scroll address clears on reset. A soft
            // reset can still retain the current VRAM access address.
            ppu.scroll.t = 0;
        }
        Ok(())
    }

    /// The requested model. See ppu_write_inhibit for its current state.
    pub fn ppu_warmup(&self) -> bool {
        self.deck.bus().ppu.emulate_warmup
    }

    /// True during the initial interval when four PPU registers ignore CPU writes.
    pub fn ppu_write_inhibit(&self) -> bool {
        self.deck.bus().ppu.reset_signal
    }

    /// Select the NMI polling convention before the first instruction or
    /// immediately after reset. "mesen" reproduces Mesen 2.1.1's handling
    /// of taken branches. "native" retains the core's default NMI deferral.
    pub fn set_nmi_polling(&mut self, polling: &str) -> Result<(), String> {
        let flag = match polling {
            "native" => false,
            "mesen" => true,
            _ => {
                return Err(format!(
                    "unknown NMI polling mode {polling:?}, expected native or mesen"
                ));
            }
        };
        if self.instructions != 0 && flag != self.mesen_nmi_polling {
            return Err("choose NMI polling before the first instruction or reset first".into());
        }
        self.mesen_nmi_polling = flag;
        self.deck.bus_mut().cpu.mesen_nmi_polling = flag;
        Ok(())
    }

    /// Taken-branch NMI polling mode. Independent of the startup origin.
    pub fn nmi_polling(&self) -> &'static str {
        if self.mesen_nmi_polling {
            "mesen"
        } else {
            "native"
        }
    }

    // Distinguish boards with an ordinary MMC3 counter from MC-ACC,
    // MMC6, scrambled and unknown boards using the same mapper number.
    fn mmc3_default_revision(&self) -> Option<&'static str> {
        match &self.deck.bus().mapper {
            Mapper::Txrom(board) if self.mapper == 12 && board.sl5020b() => Some("a"),
            Mapper::Txrom(board) if self.mapper == 4 && board.mapper_num == 4 => {
                match board.submapper_num {
                    0 | 2 => Some("bc"),
                    4 => Some("a"),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Select IRQ counter behavior for a standard MMC3 before starting.
    /// The "a" model is the default on 004:4 and does not repeatedly request an
    /// IRQ when the counter automatically reloads a zero latch.
    pub fn set_mmc3_revision(&mut self, revision: &str) -> Result<(), String> {
        let model = match revision {
            "a" => Mmc3Revision::A,
            "bc" => Mmc3Revision::BC,
            _ => {
                return Err(format!(
                    "unknown MMC3 revision {revision:?}, expected a or bc"
                ));
            }
        };
        let current = self
            .mmc3_revision()
            .ok_or("MMC3 revision requires a standard mapper 4 cartridge")?;
        if self.mapper == 12 && model != Mmc3Revision::A {
            return Err("SL-5020B (mapper 12:0) requires MMC3 revision A".into());
        }
        if self.instructions != 0 && current != revision {
            return Err("choose MMC3 revision before the first instruction or reset first".into());
        }
        let Some(Mapper::Txrom(board)) = self.power_on_mapper.as_deref_mut() else {
            return Err("MMC3 revision is unavailable for this board".into());
        };
        board.set_revision(model);
        // The core re-applies its configured revision on state loads.
        // Keep it in sync with the register copy used by hard reset.
        self.deck.set_mapper_revision(MapperRevision::Mmc3(model));
        Ok(())
    }

    /// Effective IRQ counter revision. SL-5020B is fixed to revision A.
    /// MMC6 and other derivative boards do not accept this option.
    pub fn mmc3_revision(&self) -> Option<&'static str> {
        let Mapper::Txrom(board) = &self.deck.bus().mapper else {
            return None;
        };
        self.mmc3_default_revision()?;
        match board.mmc3.revision {
            Mmc3Revision::A => Some("a"),
            Mmc3Revision::BC => Some("bc"),
            Mmc3Revision::Acc => None,
        }
    }

    fn apply_power_on_phase(&mut self) {
        self.deck.bus_mut().cpu.mesen_clock_sync = self.mesen_origin;
        if self.phase != 0 || self.mesen_origin {
            let period = u32::from(self.phase_period());
            let bus = self.deck.bus_mut();
            if self.mesen_origin {
                // Mesen counts eight reset cycles from -1 after advancing
                // one CPU period. Its PPU starts on the preceding line,
                // one dot before visible dot zero, with an odd field.
                bus.ppu.frame.count = 1;
                bus.cpu.master_clock += 2 * period - u32::from(bus.ppu.clock_divider);
                // Mesen's DMC timer runs eight complete reset cycles.
                // The native timer starts one cycle late across seven.
                // Advance its first expiry by two without changing the
                // divider period, the CPU cycle or the audio sample clock.
                // Reset loads a 428 or 398 cycle divider with no DMA pending.
                debug_assert!(bus.apu.dmc.timer.counter >= 2);
                bus.apu.dmc.timer.counter -= 2;
                // Noise also runs for eight reset cycles under this
                // origin. Only its divider and shift register advance,
                // keeping all channel timestamps on the same CPU clock.
                let noise = &mut bus.apu.noise;
                let cycle = noise.timer.cycle;
                noise.clock();
                noise.timer.cycle = cycle;
            }
            bus.cpu.master_clock += u32::from(self.phase);
            bus.ppu_clock_to(bus.cpu.master_clock - 1);
        }
    }

    /// Power-cycle the console, preserving battery-backed RAM.
    pub fn reset(&mut self) {
        if let Some(board) = self.power_on_mapper.as_deref() {
            // The upstream reset keeps the last latched bank on discrete
            // boards, the last MMC3 mirror setting and some PPU/APU state.
            // A FORGE hard reset starts the same deterministic console as
            // a fresh load. Keep the ROM, battery memory and debugger.
            let bus = self.deck.bus_mut();
            let region = bus.region;
            bus.cpu = tetanes_core::cpu::Cpu::new(region);
            let warmup = bus.ppu.emulate_warmup;
            let pal_oam = bus.ppu.mesen_pal_oam;
            bus.ppu = Ppu::new(region);
            bus.ppu.emulate_warmup = warmup;
            bus.ppu.mesen_pal_oam = pal_oam;
            bus.apu = tetanes_core::apu::Apu::new(region);
            let wiring = bus.input.pad_wiring;
            bus.input = tetanes_core::input::Input::new(region);
            bus.input.pad_wiring = wiring;
            bus.mapper.clone_from(board);
            bus.memory.region_mut(Src::CiRam).fill(0);
            if self.mapper == 5 {
                bus.memory.region_mut(Src::ExRam).fill(0);
            }
            if let Some(nvram) = &self.nvram {
                nvram.clear_volatile(&mut bus.memory);
            }
            if self.chr_ram
                && bus.memory.battery_backed()
                && self.nvram.as_ref().is_none_or(|n| n.chr == 0)
            {
                bus.memory.region_mut(Src::Chr).fill(0);
            }
        }
        self.deck.reset(ResetKind::Hard);
        self.deck.set_sample_rate(SAMPLE_RATE as f32);
        self.deck.bus_mut().input.reset(ResetKind::Hard);
        self.finish_reset();
    }

    /// Press the console reset button. Unlike a power cycle this keeps
    /// RAM, held buttons, A/X/Y and the existing status with I set.
    /// The core models seven reset cycles and decrements SP without
    /// writing stack bytes. Timing and debugger histories restart here.
    pub fn soft_reset(&mut self) {
        // Apu::reset starts a new mixer block. The upstream triangle
        // keeps the whole timer, including its cursor into the old block.
        // Leaving the old cursor would freeze the divider until the new
        // mixer catches up. Native retains the period and actual remaining
        // count, even between deferred mixer events. Mesen 2.1.1 clears
        // this divider and period on a console reset.
        let apu = &mut self.deck.bus_mut().apu;
        if self.mesen_origin {
            apu.triangle.timer.reset(ResetKind::Soft);
            // Mesen 2.1.1 clears both DMC control latches on soft reset.
            // This selects the reference model without a CPU bus write.
            apu.dmc.write_timer(0);
            apu.dmc.output_level = 0;
        } else {
            apu.triangle.clock_to(apu.master_clock);
            apu.triangle.timer.cycle = 0;
        }
        self.deck.reset(ResetKind::Soft);
        self.finish_reset();
    }

    fn finish_reset(&mut self) {
        // The upstream hard reset does not arm the optional write gate.
        let ppu = &mut self.deck.bus_mut().ppu;
        ppu.reset_signal = ppu.emulate_warmup;
        if ppu.reset_signal {
            ppu.scroll.t = 0;
        }
        self.apply_power_on_phase();
        // Reset cancels any $4014 request waiting for a CPU read.
        // The core resets DMA_HALT but leaves the requested page behind.
        self.deck.bus_mut().cpu.dma_oam_addr = None;
        self.deck.bus_mut().cpu.lxa_mask = Some(self.lxa_mask);
        self.deck.bus_mut().cpu.mesen_nmi_polling = self.mesen_nmi_polling;
        self.restart_bus_trace();
        self.deck.clear_audio_samples();
        self.deck.clear_interrupt();
        self.deck.take_access_hit();
        self.deck.set_pc_history(Some(128));
        self.deck.set_call_stack(true);
        self.cycles = u64::from(self.deck.bus().cpu.cycle);
        self.frame = 0;
        self.instructions = 0;
        self.audio.clear();
    }

    /// Choose an experimental model of $AB LXA. $EE matches FORGE-ISA's
    /// reference profile. $FF loads the immediate unchanged, as expected
    /// by the Blargg ATX test. Neither represents all physical chips.
    /// $8B XAA uses a separate, fixed $EE profile in this core.
    pub fn set_unstable_lxa_mask(&mut self, mask: u8) -> Result<(), String> {
        if !matches!(mask, 0xee | 0xff) {
            return Err("LXA mask must be $EE or $FF".into());
        }
        self.lxa_mask = mask;
        self.deck.bus_mut().cpu.lxa_mask = Some(mask);
        Ok(())
    }

    #[inline]
    pub fn cpu(&self) -> CpuState {
        let bus = self.deck.bus();
        let cpu = &bus.cpu;
        CpuState {
            pc: cpu.pc,
            a: cpu.acc,
            x: cpu.x,
            y: cpu.y,
            sp: cpu.sp,
            p: cpu.status.bits(),
            cycles: self.cycles,
            frame: self.frame,
            scanline: bus.ppu.scanline,
            dot: bus.ppu.cycle,
            halted: cpu.corrupted,
        }
    }

    /// Read without advancing time or touching port latches.
    #[inline]
    pub fn peek(&self, addr: u16) -> u8 {
        self.deck.bus().peek(addr)
    }

    pub fn ppu_peek(&self, addr: u16) -> u8 {
        self.deck.bus().ppu_bus_peek(addr & 0x3fff)
    }

    /// Debugger preview of one nominal NES master palette color. The
    /// actual video output can include per-scanline color emphasis too.
    pub fn palette_rgb(index: u8) -> u32 {
        let (r, g, b) = Ppu::SYSTEM_PALETTE[usize::from(index & 63)];
        u32::from_be_bytes([0, r, g, b])
    }

    pub fn oam(&self, index: u8) -> u8 {
        self.deck.bus().ppu.oamdata[usize::from(index)]
    }

    pub fn wram(&self) -> &[u8; 2048] {
        self.deck.wram()
    }

    /// Debugger edits are restricted to internal RAM, including its mirrors.
    pub fn poke_ram(&mut self, addr: u16, value: u8) -> Result<(), String> {
        if addr >= 0x2000 {
            return Err("poke_ram only accepts $0000-$1FFF".into());
        }
        self.deck.wram_mut()[usize::from(addr & 0x7ff)] = value;
        Ok(())
    }

    /// Physical cartridge code bytes, including banks currently switched out.
    /// Offset zero is the start of PRG without the cartridge header. Reads
    /// never clock the mapper or invoke a CPU bus transaction.
    pub fn prg_rom(&self) -> &[u8] {
        self.deck.bus().memory.region_ref(Src::PrgRom)
    }

    /// Physical PRG-ROM offset for a currently mapped virtual CPU address.
    #[inline]
    pub fn prg_offset(&self, addr: u16) -> Option<usize> {
        let memory = &self.deck.bus().memory;
        // The core reserves one unmapped page at offset zero. PRG-ROM
        // occupies the next region, followed by character and RAM pages.
        let offset = memory.prg_offset(addr)?.checked_sub(PAGE_SIZE)?;
        (offset < memory.region_ref(Src::PrgRom).len()).then_some(offset)
    }

    /// Port 0/1, low to high bits A B Select Start Up Down Left Right.
    pub fn pad(&mut self, port: u8, bits: u8) {
        let slot = match port {
            0 => Player::One,
            1 => Player::Two,
            _ => return,
        };
        self.deck.joypad_mut(slot).buttons = JoypadBtnState::from_bits_retain(bits.into());
    }

    pub fn pads(&self) -> [u8; 2] {
        [Player::One, Player::Two].map(|p| self.deck.joypad(p).buttons.bits() as u8)
    }

    /// RGBA8, top-left origin, 256x240. During a scanline the active buffer
    /// contains the newly drawn rows and the remaining previous-frame rows.
    pub fn rgba(&mut self) -> &[u8] {
        self.deck.frame_buffer()
    }

    pub fn pixels(&self) -> &[u16] {
        self.deck.frame_buffer_raw()
    }

    /// Last completed frame, mono 44.1 kHz PCM at unit scale.
    pub fn audio(&self) -> &[f32] {
        &self.audio
    }

    /// A cycle target can land inside an instruction. Advance through the
    /// first complete instruction that reaches or exceeds it.
    pub fn run_cycles(&mut self, count: u64) -> Result<(), String> {
        let target = self
            .cycles
            .checked_add(count)
            .ok_or("cycle target overflow")?;
        while self.cycles < target {
            self.step()?;
        }
        Ok(())
    }

    /// Advance to the next count post-render frame boundaries.
    pub fn frames(&mut self, count: u32) -> Result<(), String> {
        let target = self.frame + u64::from(count);
        while self.frame < target {
            self.step()?;
        }
        Ok(())
    }

    #[inline]
    pub fn step(&mut self) -> Result<(), String> {
        if self.deck.cpu_corrupted() {
            return Err(format!("CPU halted at PC {:04X}", self.deck.bus().cpu.pc));
        }
        self.deck.clear_interrupt();
        let before = self.deck.bus().cpu.cycle;
        let frame = self.deck.frame_number_raw();
        let pc = self.deck.bus().cpu.pc;
        let opcode = self.peek(pc);
        let result = self.deck.clock_instr();
        // TetaNES does not retain status bit 5 after PLP/RTI. Keep the
        // debugger, expression evaluator and ISA model in agreement. The
        // core always sets this bit when pushing status onto the bus.
        if matches!(opcode, 0x28 | 0x40) {
            self.deck.bus_mut().cpu.status.insert(Status::U);
        }
        if self.bus_trace.is_some() {
            self.collect_transfers(pc, before, opcode);
        }
        self.cycles += u64::from(self.deck.bus().cpu.cycle.wrapping_sub(before));
        self.instructions += 1;
        if self.deck.frame_number_raw() != frame {
            self.finish_frame();
        }
        // The core continues clocking JAM as repeated fetches at the
        // same PC. For Probe, finish the JAM step and expose a latched
        // halt until reset. No other 2-cycle implied instruction rewinds
        // PC. The address mode excludes self-branches and JMP-to-self.
        let cpu = &self.deck.bus().cpu;
        if cpu.pc == pc
            && cpu.addr_mode == AddrMode::IMP
            && self.interrupt().is_none()
            && (cpu.cycle.wrapping_sub(before) == 2
                || forge_isa::opcode(opcode).stability == forge_isa::Stability::Jam)
        {
            self.deck.bus_mut().cpu.corrupted = true;
            return Err(format!("CPU halted by JAM at PC {pc:04X}"));
        }
        result.map_err(|e| format!("CPU halted at PC {pc:04X}: {e}"))
    }

    #[cold]
    fn finish_frame(&mut self) {
        self.deck.bus_mut().clock_sync();
        self.frame += 1;
        std::mem::swap(&mut self.audio, &mut self.deck.bus_mut().apu.audio_samples);
        self.deck.clear_audio_samples();
    }

    pub fn interrupt(&self) -> Option<&'static str> {
        match self.deck.interrupt_taken() {
            Some(FrameKind::Nmi) => Some("nmi"),
            Some(FrameKind::Irq) => Some("irq"),
            _ => None,
        }
    }

    pub fn instructions(&self) -> u64 {
        self.instructions
    }
}
