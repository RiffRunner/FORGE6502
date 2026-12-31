//! Reject malformed core state before swapping the running bus.
//!
//! Checkpoint data uses the pinned core's MessagePack struct-map format.
//! Lengths in a serialized memory layout are allocation requests. Compare
//! them against this cartridge before invoking the full bus decoder.

use crate::{
    HEIGHT, Machine,
    state::{AudioRecord, VideoRecord},
};
use serde::{
    Deserialize, Deserializer,
    de::{Error, SeqAccess, Visitor},
};
use std::{mem::discriminant, ops::Range};
use tetanes_core::{
    apu::{Apu, band_limited::BandLimited, filter::FilterChain},
    bus::Bus,
    cpu::IrqFlags,
    fs,
    mapper::Mapper,
    ppu::Mirroring,
};

#[derive(Deserialize, PartialEq)]
struct Layout {
    len: usize,
    ram_start: usize,
    rom_crc32: u32,
    prg_rom: Range<usize>,
    prg_ram: Range<usize>,
    battery_ext: Range<usize>,
    battery_ext_len: usize,
    chr: Range<usize>,
    chr_writable: bool,
    ciram: Range<usize>,
    ex_ram: Range<usize>,
}

#[derive(Deserialize)]
struct Envelope {
    memory: Layout,
    #[serde(default, deserialize_with = "read_audio")]
    forge_audio: Option<AudioRecord<Samples>>,
    #[serde(default, deserialize_with = "read_video")]
    forge_video: Option<VideoRecord>,
}

fn read_audio<'de, D: Deserializer<'de>>(de: D) -> Result<Option<AudioRecord<Samples>>, D::Error> {
    AudioRecord::deserialize(de).map(Some)
}

fn read_video<'de, D: Deserializer<'de>>(de: D) -> Result<Option<VideoRecord>, D::Error> {
    VideoRecord::deserialize(de).map(Some)
}

// At the fixed 44.1 kHz session rate the longest frame produces fewer
// than 1,000 samples, even including a possible DMA at the boundary.
const SAMPLE_LIMIT: usize = 1024;
struct Samples(Vec<f32>);
impl<'de> Deserialize<'de> for Samples {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct SampleVisitor;
        impl<'de> Visitor<'de> for SampleVisitor {
            type Value = Samples;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a bounded checkpoint audio buffer")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Samples, A::Error> {
                let len = seq.size_hint().unwrap_or_default();
                if len > SAMPLE_LIMIT {
                    return Err(A::Error::custom("checkpoint audio buffer too long"));
                }
                let mut samples = Vec::with_capacity(len);
                while let Some(sample) = seq.next_element::<f32>()? {
                    if samples.len() == SAMPLE_LIMIT || !sane_level(sample) {
                        return Err(A::Error::custom("invalid checkpoint audio sample"));
                    }
                    samples.push(sample);
                }
                Ok(Samples(samples))
            }
        }
        de.deserialize_seq(SampleVisitor)
    }
}

// Normalized mixer levels are near 1. Allow ample overshoot for ringing
// and filter transients. Comparing against the bound also rejects NaNs.
fn sane_level(value: f32) -> bool {
    value.abs() <= 8.0
}

pub(super) struct RestoredAudio {
    pub synth: BandLimited,
    pub filters: FilterChain,
    pub pending: Vec<f32>,
    pub last: Vec<f32>,
}

fn validate_audio(
    audio: AudioRecord<Samples>,
    filters: &FilterChain,
    current: &Apu,
) -> Result<RestoredAudio, String> {
    let expected = FilterChain::new(current.region, current.sample_rate / current.speed);
    if filters.region != expected.region
        || filters.low_pass_14k.alpha != expected.low_pass_14k.alpha
        || !sane_level(filters.low_pass_14k.output)
        || [
            (&filters.high_pass_90, &expected.high_pass_90),
            (&filters.high_pass_440, &expected.high_pass_440),
        ]
        .into_iter()
        .any(|(a, b)| {
            a.alpha != b.alpha
                || ![a.prev_input, a.prev_output, a.delta]
                    .into_iter()
                    .all(sane_level)
        })
    {
        return Err("invalid checkpoint audio filters".into());
    }
    let mut level = audio.level;
    if !sane_level(level)
        || audio.deltas.0.iter().any(|delta| {
            level += delta;
            !sane_level(level)
        })
    {
        return Err("invalid checkpoint audio integrator".into());
    }
    let position = audio
        .position()
        .ok_or("invalid checkpoint audio position")?;
    let synth = current
        .synth
        .with_render_history(&audio.deltas.0, audio.level, position)
        .ok_or("invalid checkpoint audio history")?;
    Ok(RestoredAudio {
        synth,
        filters: filters.clone(),
        pending: audio.pending.0,
        last: audio.last.0,
    })
}

// Check lengths, nesting and exact consumption before letting serde descend.
// This is the subset produced by the pinned serializer. Extension records
// are not part of our save format. Large byte buffers use bin, not arrays.
fn walk(input: &mut &[u8], depth: usize, budget: &mut usize) -> Option<()> {
    if depth > 32 || *budget == 0 {
        return None;
    }
    *budget -= 1;
    let (tag, tail) = input.split_first()?;
    *input = tail;
    let mut size = |bytes: usize| -> Option<usize> {
        let (value, tail) = input.split_at_checked(bytes)?;
        *input = tail;
        Some(value.iter().fold(0, |n, &b| (n << 8) | usize::from(b)))
    };
    let (bytes, entries) = match *tag {
        0x00..=0x7f | 0xc0 | 0xc2 | 0xc3 | 0xe0..=0xff => (0, 0),
        0x80..=0x8f => (0, usize::from(*tag & 15) * 2),
        0x90..=0x9f => (0, usize::from(*tag & 15)),
        0xa0..=0xbf => (usize::from(*tag & 31), 0),
        0xc4 | 0xd9 => (size(1)?, 0),
        0xc5 | 0xda => (size(2)?, 0),
        0xc6 | 0xdb => (size(4)?, 0),
        0xcc | 0xd0 => (1, 0),
        0xcd | 0xd1 => (2, 0),
        0xca | 0xce | 0xd2 => (4, 0),
        0xcb | 0xcf | 0xd3 => (8, 0),
        0xdc => (0, size(2)?),
        0xdd => (0, size(4)?),
        0xde => (0, size(2)?.checked_mul(2)?),
        0xdf => (0, size(4)?.checked_mul(2)?),
        _ => return None,
    };
    if entries > 65_536 || entries > input.len() {
        return None;
    }
    *input = input.get(bytes..)?;
    for _ in 0..entries {
        walk(input, depth + 1, budget)?;
    }
    Some(())
}

impl Machine {
    pub(super) fn checked_bus(
        &self,
        payload: &[u8],
        cycles: u64,
        frame: u64,
    ) -> Result<(Bus, Option<RestoredAudio>), String> {
        let mut rest = payload;
        let mut work = 262_144;
        if !matches!(rest.first(), Some(0x80..=0x8f | 0xde | 0xdf))
            || walk(&mut rest, 0, &mut work).is_none()
            || !rest.is_empty()
        {
            return Err("invalid checkpoint structure or trailing bytes".into());
        }

        let current = self.deck.bus();
        let encoded = fs::encode_value(&current.memory).map_err(|e| e.to_string())?;
        let expected: Layout = fs::decode_value(&encoded).map_err(|e| e.to_string())?;
        let envelope: Envelope = fs::decode_value(payload).map_err(|e| e.to_string())?;
        if envelope.memory != expected {
            return Err("checkpoint memory layout differs from loaded cartridge".into());
        }

        let mut candidate: Bus = fs::decode_value(payload).map_err(|e| e.to_string())?;
        if discriminant(&current.mapper) != discriminant(&candidate.mapper)
            || candidate.region != current.region
        {
            return Err("checkpoint board or region mismatch".into());
        }
        if current.prg_conflicts != candidate.prg_conflicts {
            return Err("checkpoint PRG bus conflict setting differs from cartridge".into());
        }
        if !candidate.mapper.restore_fixed_ram_from(&current.mapper) {
            return Err("checkpoint CPU RAM window differs from cartridge".into());
        }
        match (&current.mapper, &candidate.mapper) {
            (Mapper::Vrc24(a), Mapper::Vrc24(b))
                if matches!(self.power_on_mapper.as_deref(), Some(Mapper::Vrc24(_)))
                    && !crate::vrc4a::valid_checkpoint(a, b) =>
            {
                return Err("invalid checkpoint VRC4a board, bank or IRQ state".into());
            }
            (Mapper::Exrom(a), Mapper::Exrom(b)) if !crate::mmc5::valid_checkpoint(a, b) => {
                return Err("invalid checkpoint MMC5 board, bank, audio or IRQ state".into());
            }
            (Mapper::Axrom(_), Mapper::Axrom(next))
                if next.prg_bank > 0x0f
                    || (matches!(self.power_on_mapper.as_deref(),Some(Mapper::Axrom(boot)) if boot.mirroring==Mirroring::SingleScreenA)
                        && !matches!(
                            next.mirroring,
                            Mirroring::SingleScreenA | Mirroring::SingleScreenB
                        )) =>
            {
                return Err("invalid checkpoint AxROM latch or nametable wiring".into());
            }
            (Mapper::Uxrom(a), Mapper::Uxrom(b)) if a.mirroring != b.mirroring => {
                return Err("invalid checkpoint UxROM nametable wiring".into());
            }
            (Mapper::Cnrom(a), Mapper::Cnrom(b)) if a.mirroring != b.mirroring => {
                return Err("invalid checkpoint CNROM nametable wiring".into());
            }
            (Mapper::Txrom(a), Mapper::Txrom(b)) if a.mmc3.revision != b.mmc3.revision => {
                return Err(format!(
                    "checkpoint requires MMC3 revision {:?}",
                    b.mmc3.revision
                ));
            }
            (Mapper::Txrom(a), Mapper::Txrom(b))
                if (a.mapper_num, a.submapper_num) != (b.mapper_num, b.submapper_num)
                    || !b.valid_prg_ram_control()
                    || a.outer_chr.is_some() != b.outer_chr.is_some()
                    || b.outer_chr
                        .is_some_and(|v| v & !0x11 != 0 || b.prg_ram_control != 0x80)
                    || a.mc_acc.is_some() != b.mc_acc.is_some()
                    || b.mc_acc
                        .as_ref()
                        .is_some_and(|divider| divider.phase > 7 || b.mmc3.a12_low_clock != 0)
                    || (a.mmc3_fetch_timing()
                        && a.mirroring != b.mirroring
                        && (a.submapper_num == 2
                            || a.mirroring == Mirroring::FourScreen
                            || !matches!(
                                b.mirroring,
                                Mirroring::Horizontal | Mirroring::Vertical
                            ))) =>
            {
                return Err("invalid checkpoint MMC3 configuration".into());
            }
            (Mapper::Sxrom(a), Mapper::Sxrom(b)) if a.ram_wiring != b.ram_wiring => {
                return Err("checkpoint MMC1 PRG-RAM layout differs from cartridge".into());
            }
            (Mapper::Sxrom(a), Mapper::Sxrom(b))
                if a.submapper_num != b.submapper_num
                    || a.mmc1.revision != b.mmc1.revision
                    || a.prg_select != b.prg_select
                    || b.mmc1.shift_count >= 5
                    || b.mmc1.write_buffer & (0x1f >> b.mmc1.shift_count) != 0
                    || b.mmc1.write_buffer > 31
                    || b.mmc1.write_just_occurred > 2
                    || b.mmc1.chr0 > 31
                    || b.mmc1.chr1 > 31
                    || b.mmc1.prg > 15
                    || !(0xa000..=0xdfff).contains(&b.mmc1.last_chr_reg)
                    || b.mmc1.mirroring == Mirroring::FourScreen =>
            {
                return Err("invalid checkpoint MMC1 configuration".into());
            }
            _ => {}
        }

        let cpu = &candidate.cpu;
        let ppu = &candidate.ppu;
        if (cpu.start_cycles, cpu.end_cycles) != (current.cpu.start_cycles, current.cpu.end_cycles)
            || cpu.cycle != cycles as u32
            // $4014 selects a page. A transfer can be pending at an
            // instruction boundary only if the next CPU read will halt.
            || cpu.dma_oam_addr.is_some_and(|addr|
                addr & 0xff != 0 || !cpu.irq_flags.contains(IrqFlags::DMA_HALT))
            || cpu.master_clock > 1_000_000
            || ppu.master_clock > cpu.master_clock
            || cpu.master_clock - ppu.master_clock > u32::from(current.ppu.clock_divider)
        {
            return Err("invalid checkpoint CPU timing".into());
        }
        if candidate.input.pad_wiring != current.input.pad_wiring {
            return Err(format!(
                "checkpoint requires pad wiring {}",
                candidate.input.pad_wiring.name()
            ));
        }
        if ppu.mesen_pal_oam != current.ppu.mesen_pal_oam {
            let name = if ppu.mesen_pal_oam {
                "mesen"
            } else {
                "counter"
            };
            return Err(format!("checkpoint requires PAL OAM mode {name}"));
        }
        if ppu.emulate_warmup != current.ppu.emulate_warmup {
            return Err(format!(
                "checkpoint requires PPU warmup {}",
                if ppu.emulate_warmup { "on" } else { "off" }
            ));
        }
        // The public frame counter advances on the postrender line.
        // The initial warmup is still active in the first VBlank. Use
        // the live timing profile, never a divisor or bound from a save.
        let first_blanking = frame == 1
            && ppu.scanline >= current.ppu.vblank_scanline - 1
            && (ppu.scanline < current.ppu.prerender_scanline || ppu.cycle == 0);
        if ppu.reset_signal != (current.ppu.emulate_warmup && (frame == 0 || first_blanking)) {
            return Err("invalid checkpoint PPU write inhibition".into());
        }
        if ppu.region != current.ppu.region
            || ppu.clock_divider != current.ppu.clock_divider
            || ppu.vblank_scanline != current.ppu.vblank_scanline
            || ppu.prerender_scanline != current.ppu.prerender_scanline
            || ppu.cycle > 340
            || ppu.scanline > ppu.prerender_scanline
            || ppu.frame.count != (frame as u32).wrapping_add(u32::from(self.mesen_origin))
            || ppu.is_visible_scanline != (ppu.scanline < HEIGHT as u16)
            || ppu.is_prerender_scanline != (ppu.scanline == ppu.prerender_scanline)
            || ppu.is_render_scanline != (ppu.is_visible_scanline || ppu.is_prerender_scanline)
            || ppu.is_pal_spr_eval_scanline
                != (current.ppu.region.is_pal() && ppu.scanline >= current.ppu.vblank_scanline + 24)
            || ppu.io_decay.into_iter().any(|age| age > 4)
            || ppu.scroll.fine_x > 7
            || ppu.scroll.delay_v_cycles > 2
            || ppu.spr_count > 8
            || ppu.secondary_oamaddr > 32
            || ppu.oamaddr_hi > 63
            || ppu.oamaddr_lo > 3
            || ppu.overflow_count > 3
            || ppu.tile_addr >= 0x2000
            || [ppu.prev_palette, ppu.curr_palette, ppu.next_palette]
                .iter()
                .any(|v| v & !0x0c != 0)
            || ppu
                .sprites
                .iter()
                .any(|s| s.x > 255 || s.y > 255 || s.palette > 0x1c || s.tile_addr >= 0x2000)
            || !matches!(ppu.ctrl_spr_height, 8 | 16)
            || !matches!(ppu.ctrl_bg_select, 0 | 0x1000)
            || !matches!(ppu.ctrl_spr_select, 0 | 0x1000)
            || !matches!(ppu.mask_grayscale, 0x30 | 0x3f)
            || ppu.mask_emphasis & !0x1c0 != 0
        {
            return Err("invalid checkpoint PPU state".into());
        }

        VideoRecord::restore(&mut candidate, envelope.forge_video)?;
        let apu = &candidate.apu;
        let counter = &apu.frame_counter;
        let mut expected_counter = current.apu.frame_counter.clone();
        expected_counter.mode = counter.mode;
        expected_counter.set_region(current.apu.region);
        // DMC sample length and timer come from 8-bit hardware registers.
        // Check timer values against the core's region table. A previous
        // period may still be counting down after a timer register write.
        let dmc = &apu.dmc;
        let mut expected_dmc = current.apu.dmc.clone();
        let max_dmc_period = {
            expected_dmc.write_timer(0);
            expected_dmc.timer.period
        };
        if dmc.region != current.apu.dmc.region
            || !(0..16).any(|index| {
                expected_dmc.write_timer(index);
                dmc.timer.period == expected_dmc.timer.period
            })
            || dmc.timer.counter > max_dmc_period
            || dmc.output_level > 127
            || !(1..=8).contains(&dmc.bits_remaining)
            || dmc.init > 3
            || dmc.stop_delay > 3
            || (dmc.stop_delay > 0 && dmc.bytes_remaining == 0)
            // $4012 selects a 64-byte boundary in $C000..=$FFC0.
            // A running read may have wrapped into $8000..=$BFFF.
            // Only an idle, reset reader can have a zero cursor.
            || dmc.sample_addr < 0xc000
            || dmc.sample_addr & 63 != 0
            || (dmc.addr < 0x8000 && (dmc.addr != 0 || dmc.bytes_remaining != 0))
            || dmc.sample_length > 4081
            || dmc.sample_length & 15 != 1
            || dmc.bytes_remaining > 4081
            || dmc.should_clock != (dmc.bytes_remaining != 0)
        {
            return Err("invalid checkpoint DMC state".into());
        }
        if apu.region != current.apu.region
            || apu.master_clock >= Apu::CYCLE_SIZE - 1
            || apu.clock > apu.master_clock
            || apu.mix_clock > apu.master_clock
            || counter.step >= 6
            || counter.mode > 1
            || counter.region != apu.region
            || counter.step_cycles != expected_counter.step_cycles
            || counter.cycle > counter.step_cycles[counter.step]
            || (counter.write_buffer.is_some() && !(1..=4).contains(&counter.write_delay))
            || [
                apu.pulse1.timer.cycle,
                apu.pulse2.timer.cycle,
                apu.triangle.timer.cycle,
                apu.noise.timer.cycle,
                apu.dmc.timer.cycle,
            ]
            .iter()
            .any(|&v| v > Apu::CYCLE_SIZE + 1)
            || apu.triangle.sequence >= 32
            || apu.triangle.timer.period > 0x07ff
            || !sane_level(apu.mixed_level)
            || !sane_level(apu.mapper_level)
            || apu.clock_rate != current.apu.clock_rate
            || apu.sample_rate != current.apu.sample_rate
            || apu.speed != current.apu.speed
            || apu.sample_ratio != current.apu.sample_ratio
            || apu.noise.envelope.volume > 15
            || apu.noise.envelope.counter > 15
            || [&apu.pulse1, &apu.pulse2].into_iter().any(|channel| {
                channel.duty >= 4
                    || channel.duty_cycle >= 8
                    || channel.sweep.shift >= 8
                    || channel.sweep.period > 8
                    || channel.real_period > 0x07ff
                    || channel.timer.period > 0x0fff
                    || channel.envelope.volume > 15
                    || channel.envelope.counter > 15
            })
        {
            return Err("invalid checkpoint APU state".into());
        }
        let audio = envelope
            .forge_audio
            .map(|audio| validate_audio(audio, &apu.filter_chain, &current.apu))
            .transpose()?;
        Ok((candidate, audio))
    }
}
