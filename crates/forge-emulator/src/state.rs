use crate::{HEIGHT, MAX_STATE_BYTES, Machine, WIDTH};
use serde::{Deserialize, Serialize};
use tetanes_core::{bus::Bus, fs, mapper::Mapper};

// The core's raw state excludes pixels and live controller buttons. Save
// them alongside its payload so a debugger restore can immediately redraw.
const MAGIC: &[u8; 8] = b"FGSTATE\x02";
const HEADER: usize = 8 + 4 + 8 * 3 + 2 + 1 + 1 + 1;
const PIXELS: usize = WIDTH * HEIGHT * 2;

// The oldest v2 saves contain APU registers and filters without sample
// history. They also omit the live sprite and colour-processing cursors.
#[derive(Serialize)]
struct SavedBus<'a> {
    #[serde(flatten)]
    bus: &'a Bus,
    forge_audio: AudioRecord<&'a [f32]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forge_video: Option<VideoRecord>,
}

/// The core doesn't serialize the dot coverage map or the prefix of the
/// framebuffer already processed under an earlier PPUMASK. Eight bits
/// suffice for coverage because the corresponding X positions are saved.
#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VideoRecord {
    color_prefix: usize,
    slots: u8,
}

impl VideoRecord {
    fn capture(bus: &Bus) -> Option<Self> {
        let saved = Self {
            color_prefix: bus.ppu.color_bits_applied,
            slots: bus.ppu.sprite_coverage(),
        };
        (saved != Self::inferred(bus)).then_some(saved)
    }

    fn inferred(bus: &Bus) -> Self {
        let p = &bus.ppu;
        let complete = p.scanline >= p.vblank_scanline.saturating_sub(1);
        // Older states can recover steady rendering from the active
        // sprite count. During the fetch window only the first slots
        // have been loaded. Pattern fetches begin one dot later on MMC3.
        let mut count = p.spr_count.min(8);
        if p.is_render_scanline && p.cycle >= 257 {
            let mmc3 = matches!(&bus.mapper, Mapper::Txrom(b) if b.mmc3_fetch_timing());
            let first = 260 + u16::from(mmc3);
            let fetched = p.cycle.saturating_add(8).saturating_sub(first) / 8;
            count = count.min(fetched as u8);
        }
        Self {
            color_prefix: if complete { WIDTH * HEIGHT } else { 0 },
            slots: ((1u16 << count) - 1) as u8,
        }
    }

    pub(super) fn restore(bus: &mut Bus, record: Option<Self>) -> Result<(), String> {
        let saved = record.unwrap_or_else(|| Self::inferred(bus));
        let p = &mut bus.ppu;
        let rendered =
            (usize::from(p.scanline) * WIDTH + usize::from(p.cycle).min(WIDTH)).min(WIDTH * HEIGHT);
        let complete = p.scanline >= p.vblank_scanline.saturating_sub(1);
        if saved.color_prefix > rendered || (complete && saved.color_prefix != WIDTH * HEIGHT) {
            return Err("invalid checkpoint PPU colour boundary".into());
        }
        p.color_bits_applied = saved.color_prefix;
        p.restore_sprite_coverage(saved.slots);
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AudioRecord<S> {
    pub deltas: S,
    pub level: f32,
    // The first audio-capable v2 checkpoints used a 20-bit fraction.
    // Keep that word and record the remaining 12 bits separately.
    pub offset: i64,
    #[serde(default, skip_serializing_if = "no_residual")]
    pub offset_low: u16,
    pub pending: S,
    pub last: S,
}

fn no_residual(value: &u16) -> bool {
    *value == 0
}

impl<S> AudioRecord<S> {
    pub(super) fn position(&self) -> Option<i64> {
        ((0..(1 << 20)).contains(&self.offset) && self.offset_low < (1 << 12))
            .then(|| (self.offset << 12) | i64::from(self.offset_low))
    }
}

impl Machine {
    fn saved_bus(&self) -> SavedBus<'_> {
        let bus = self.deck.bus();
        let (deltas, level, offset) = bus.apu.synth.render_history();
        SavedBus {
            bus,
            forge_video: VideoRecord::capture(bus),
            forge_audio: AudioRecord {
                deltas,
                level,
                offset: offset >> 12,
                offset_low: (offset & 0xfff) as u16,
                pending: &bus.apu.audio_samples,
                last: &self.audio,
            },
        }
    }
    fn region_tag(&self) -> u8 {
        use tetanes_core::prelude::NesRegion;
        match self.deck.region() {
            NesRegion::Auto => 0,
            NesRegion::Ntsc => 1,
            NesRegion::Pal => 2,
            NesRegion::Dendy => 3,
        }
    }

    /// A revisioned checkpoint for this exact cartridge. The checksum is
    /// for accidental corruption. Only load trusted, locally created states.
    pub fn state(&self) -> Result<Vec<u8>, String> {
        let payload = fs::encode_value(&self.saved_bus()).map_err(|err| err.to_string())?;
        let size = HEADER + PIXELS + payload.len() + 4;
        if size > MAX_STATE_BYTES {
            return Err("state exceeds 16 MiB".into());
        }
        let mut data = Vec::with_capacity(size);
        data.extend_from_slice(MAGIC);
        data.extend_from_slice(&self.rom_crc.to_le_bytes());
        data.extend_from_slice(&self.cycles.to_le_bytes());
        data.extend_from_slice(&self.frame.to_le_bytes());
        data.extend_from_slice(&self.instructions.to_le_bytes());
        data.extend_from_slice(&self.pads());
        data.push(u8::from(self.cpu().halted));
        // Keep the phase-zero v2 header byte-compatible. All supported
        // timing profiles fit one cycle's phase in the upper four bits.
        // Bits 3 and 2 select the Mesen origin and NMI polling, respectively.
        data.push(
            self.region_tag()
                | u8::from(self.mesen_nmi_polling) << 2
                | u8::from(self.mesen_origin) << 3
                | self.phase() << 4,
        );
        data.push(self.lxa_mask);
        for pixel in self.pixels() {
            data.extend_from_slice(&pixel.to_le_bytes());
        }
        data.extend(payload);
        let crc = crc32fast::hash(&data);
        data.extend_from_slice(&crc.to_le_bytes());
        Ok(data)
    }

    pub fn load_state(&mut self, data: &[u8]) -> Result<(), String> {
        if data.len() <= HEADER + PIXELS + 4 || data.len() > MAX_STATE_BYTES || &data[..8] != MAGIC
        {
            return Err("invalid FORGE6502 checkpoint or unsupported version".into());
        }
        let end = data.len() - 4;
        if data[end..] != crc32fast::hash(&data[..end]).to_le_bytes() {
            return Err("checkpoint checksum mismatch".into());
        }
        if data[8..12] != self.rom_crc.to_le_bytes() {
            return Err("checkpoint belongs to another cartridge".into());
        }
        if data[39] & 3 != self.region_tag() {
            return Err("checkpoint belongs to another timing region".into());
        }
        if (data[39] & 4 != 0) != self.mesen_nmi_polling {
            let mode = if data[39] & 4 == 0 { "native" } else { "mesen" };
            return Err(format!("checkpoint requires NMI polling mode {mode}"));
        }
        if (data[39] & 8 != 0) != self.mesen_origin {
            let origin = if data[39] & 8 == 0 { "native" } else { "mesen" };
            return Err(format!("checkpoint requires startup origin {origin}"));
        }
        if data[39] >> 4 != self.phase() {
            return Err(format!(
                "checkpoint requires startup phase {}",
                data[39] >> 4
            ));
        }
        if data[40] != self.lxa_mask {
            return Err(format!("checkpoint requires LXA mask ${:02X}", data[40]));
        }
        let counter = |start: usize| u64::from_le_bytes(data[start..start + 8].try_into().unwrap());
        let (cycles, frame, instructions) = (counter(12), counter(20), counter(28));
        if frame > cycles || instructions > cycles || cycles > i64::MAX as u64 || data[38] > 1 {
            return Err("invalid checkpoint counters".into());
        }
        let pixels = &data[HEADER..HEADER + PIXELS];
        if pixels.as_chunks::<2>().0.iter().any(|p| p[1] > 1) {
            return Err("invalid checkpoint PPU color index".into());
        }
        let (bus, audio) = self.checked_bus(&data[HEADER + PIXELS..end], cycles, frame)?;
        self.deck.load_bus(bus).map_err(|err| err.to_string())?;
        // The core normally retains the current session's renderer to avoid
        // a playback discontinuity. Probe instead rewinds its exact history.
        if let Some(audio) = audio {
            let apu = &mut self.deck.bus_mut().apu;
            apu.synth = audio.synth;
            apu.filter_chain = audio.filters;
            apu.audio_samples = audio.pending;
            self.audio = audio.last;
        } else {
            self.deck.clear_audio_samples();
            self.audio.clear();
        }
        self.deck.bus_mut().cpu.lxa_mask = Some(self.lxa_mask);
        self.deck.bus_mut().cpu.mesen_nmi_polling = self.mesen_nmi_polling;
        self.deck.bus_mut().cpu.mesen_clock_sync = self.mesen_origin;
        self.restart_bus_trace();
        self.cycles = cycles;
        self.frame = frame;
        self.instructions = instructions;
        self.pad(0, data[36]);
        self.pad(1, data[37]);
        self.deck.bus_mut().cpu.corrupted = data[38] != 0;
        for (pixel, bytes) in self
            .deck
            .bus_mut()
            .ppu
            .frame
            .buffer
            .iter_mut()
            .zip(pixels.as_chunks::<2>().0)
        {
            *pixel = u16::from_le_bytes([bytes[0], bytes[1]]);
        }
        self.deck.take_access_hit();
        self.deck.clear_interrupt();
        self.deck.set_pc_history(Some(128));
        self.deck.set_call_stack(true);
        self.deck.set_breakpoints(self.watches.iter().cloned());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 16 + 16384];
        rom[..6].copy_from_slice(b"NES\x1a\x01\x00");
        rom[16..19].copy_from_slice(&[0x4c, 0, 0x80]);
        rom[16 + 16380..16 + 16382].copy_from_slice(&[0, 0x80]);
        rom
    }
    #[test]
    fn ppu_reset_gate_is_validated_before_replacing_the_live_state() {
        let rom = test_rom();
        for enabled in [false, true] {
            let mut active = Machine::new(&rom).unwrap();
            active.set_ppu_warmup(enabled).unwrap();
            let mut forged = Machine::new(&rom).unwrap();
            forged.set_ppu_warmup(enabled).unwrap();
            for wait in [0, 1, 1] {
                forged.frames(wait).unwrap();
                let valid = forged.state().unwrap();
                active.load_state(&valid).unwrap();
                let expected = forged.ppu_write_inhibit();
                forged.deck.bus_mut().ppu.reset_signal = !expected;
                let invalid = forged.state().unwrap();
                assert!(
                    active
                        .load_state(&invalid)
                        .unwrap_err()
                        .contains("PPU write inhibition")
                );
                assert!(active.state().unwrap() == valid);
                forged.deck.bus_mut().ppu.reset_signal = expected;
            }
        }
    }

    #[test]
    fn fixed_ram_migrates_legacy_discrete_bytes_and_rejects_contradictory_wiring() {
        use tetanes_core::mapper::{FixedRam, Mapper};
        for mapper in [0, 2, 3, 4, 7] {
            let mut rom = test_rom();
            rom.resize(16 + 32768, 0);
            let discrete = matches!(mapper, 2 | 3 | 7);
            rom[4] = 2;
            rom[6..12].copy_from_slice(&[
                (mapper << 4) | if discrete { 2 } else { 0 },
                8,
                0,
                0,
                if discrete { 0x70 } else { 0 },
                7,
            ]);
            let mut live = Machine::new(&rom).unwrap();
            let mut old = Machine::new(&rom).unwrap();
            if discrete {
                let mut data = vec![0; 8192];
                data[0] = 0x53;
                data[8191] = 0xa6;
                old.set_sram(&data).unwrap();
            }
            let set = |m: &mut Machine, model| match &mut m.deck.bus_mut().mapper {
                Mapper::Nrom(b) => b.fixed_ram = model,
                Mapper::Uxrom(b) => b.fixed_ram = model,
                Mapper::Cnrom(b) => b.fixed_ram = model,
                Mapper::Txrom(b) => b.fixed_ram = model,
                Mapper::Axrom(b) => b.fixed_ram = model,
                _ => unreachable!(),
            };
            set(&mut old, FixedRam::Legacy);
            let bytes = old.state().unwrap();
            assert!(!bytes.windows(9).any(|w| w == b"fixed_ram"));
            if discrete {
                live.load_state(&bytes).unwrap();
                assert_eq!((live.peek(0x6000), live.peek(0x7fff)), (0x53, 0xa6));
                assert_eq!(live.mapper_info()["ram_writable"], true);
                assert!(live.sram() == old.sram());
            } else {
                let before = live.state().unwrap();
                assert!(live.load_state(&bytes).unwrap_err().contains("RAM window"));
                assert!(live.state().unwrap() == before);
            }
            set(
                &mut old,
                if discrete {
                    FixedRam::Absent
                } else {
                    FixedRam::Present
                },
            );
            let before = live.state().unwrap();
            assert!(
                live.load_state(&old.state().unwrap())
                    .unwrap_err()
                    .contains("RAM window")
            );
            assert!(live.state().unwrap() == before);
        }
    }

    #[test]
    fn incompatible_mmc1_ram_wiring_and_shift_state_are_rejected_atomically() {
        use tetanes_core::mapper::Mapper;
        for size in [0, 0x77, 0x90] {
            let mut rom = test_rom();
            rom[6..12].copy_from_slice(&[if size == 0 { 0x10 } else { 0x12 }, 8, 0, 0, size, 7]);
            let mut live = Machine::new(&rom).unwrap();
            let original = live.state().unwrap();
            let mut other = Machine::new(&rom).unwrap();
            let Mapper::Sxrom(board) = &mut other.deck.bus_mut().mapper else {
                unreachable!()
            };
            // Fixed is the default for older v2 snapshots without the field.
            board.ram_wiring = Default::default();
            let legacy = other.state().unwrap();
            assert!(!legacy.windows(10).any(|bytes| bytes == b"ram_wiring"));
            assert!(
                live.load_state(&legacy)
                    .unwrap_err()
                    .contains("MMC1 PRG-RAM layout")
            );
            assert!(live.state().unwrap() == original);
        }
        for size in [7, 0x70] {
            let mut rom = test_rom();
            rom[6..12].copy_from_slice(&[if size == 7 { 0x10 } else { 0x12 }, 8, 0, 0, size, 7]);
            let mut live = Machine::new(&rom).unwrap();
            let original = live.state().unwrap();
            assert!(!original.windows(10).any(|bytes| bytes == b"ram_wiring"));
            live.load_state(&original).unwrap();
            for (count, bits) in [(255, 0), (5, 0), (0, 1), (1, 8), (2, 32)] {
                let mut other = Machine::new(&rom).unwrap();
                let Mapper::Sxrom(board) = &mut other.deck.bus_mut().mapper else {
                    unreachable!()
                };
                board.mmc1.shift_count = count;
                board.mmc1.write_buffer = bits;
                assert!(
                    live.load_state(&other.state().unwrap())
                        .unwrap_err()
                        .contains("MMC1 configuration")
                );
                assert!(live.state().unwrap() == original);
            }
        }
    }

    #[test]
    fn discrete_board_latches_reject_impossible_mirroring_before_state_replacement() {
        use tetanes_core::{mapper::Mapper, ppu::Mirroring};
        for mapper in [2, 3, 7] {
            let mut rom = test_rom();
            rom.resize(16 + 32768, 0);
            rom[4] = 2;
            rom[6] = mapper << 4;
            let mut live = Machine::new(&rom).unwrap();
            let mut other = Machine::new(&rom).unwrap();
            let original = live.state().unwrap();
            match &mut other.deck.bus_mut().mapper {
                Mapper::Axrom(board) => board.mirroring = Mirroring::Horizontal,
                Mapper::Uxrom(board) => board.mirroring = Mirroring::Vertical,
                Mapper::Cnrom(board) => board.mirroring = Mirroring::Vertical,
                _ => unreachable!(),
            }
            assert!(
                live.load_state(&other.state().unwrap())
                    .unwrap_err()
                    .contains("nametable wiring")
            );
            if let Mapper::Axrom(board) = &mut other.deck.bus_mut().mapper {
                board.mirroring = Mirroring::SingleScreenB;
                board.prg_bank = 16;
                assert!(
                    live.load_state(&other.state().unwrap())
                        .unwrap_err()
                        .contains("AxROM latch")
                );
            }
            assert!(live.state().unwrap() == original);
        }
    }

    #[test]
    fn impossible_mmc3_nametable_wiring_fails_before_state_replacement() {
        use tetanes_core::{mapper::Mapper, ppu::Mirroring};
        for (flags, sub, invalid) in [
            (0x40, 2, Mirroring::Vertical),
            (0x41, 2, Mirroring::Horizontal),
            (0x48, 0, Mirroring::Horizontal),
            (0x40, 0, Mirroring::FourScreen),
            (0x40, 4, Mirroring::SingleScreenB),
        ] {
            let mut rom = test_rom();
            rom[6..12].copy_from_slice(&[flags, 8, sub << 4, 0, 7, 7]);
            let mut live = Machine::new(&rom).unwrap();
            let mut bad = Machine::new(&rom).unwrap();
            let Mapper::Txrom(board) = &mut bad.deck.bus_mut().mapper else {
                unreachable!()
            };
            board.mirroring = invalid;
            let original = live.state().unwrap();
            let candidate = bad.state().unwrap();
            assert!(original != candidate);
            assert!(
                live.load_state(&candidate)
                    .unwrap_err()
                    .contains("MMC3 configuration")
            );
            assert!(live.state().unwrap() == original);
        }
    }

    #[test]
    fn sl5020b_checkpoint_wiring_cannot_be_injected_into_an_ordinary_mmc3() {
        use tetanes_core::{mapper::Mmc3Revision, ppu::Mirroring};
        for (number, chr) in [(4u8, 32usize), (12, 64)] {
            let mut rom = vec![0u8; 16 + 512 * 1024 + chr * 8192];
            rom[..8].copy_from_slice(&[b'N', b'E', b'S', 26, 32, chr as u8, number << 4, 8]);
            let mut live = Machine::new(&rom).unwrap();
            live.pad(0, 0x41);
            let before = live.state().unwrap();
            assert_eq!(before.windows(9).any(|k| k == b"outer_chr"), number == 12);
            let mut forged = Machine::new(&rom).unwrap();
            let base = forged.deck.bus().mapper.clone();
            for mutation in 0..if number == 4 { 1 } else { 7 } {
                forged.deck.bus_mut().mapper.clone_from(&base);
                let Mapper::Txrom(board) = &mut forged.deck.bus_mut().mapper else {
                    unreachable!();
                };
                match mutation {
                    0 => board.outer_chr = if number == 4 { Some(0x11) } else { None },
                    1 => board.outer_chr = Some(0x91),
                    2 => board.mapper_num = 4,
                    3 => board.submapper_num = 1,
                    4 => board.mmc3.revision = Mmc3Revision::BC,
                    5 => board.mirroring = Mirroring::FourScreen,
                    _ => board.prg_ram_control = 0xc0,
                }
                let malformed = forged.state().unwrap();
                assert!(live.load_state(&malformed).is_err(), "{number} {mutation}");
                assert!(live.state().unwrap() == before);
            }
        }
    }

    fn repack(data: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut output = data[..HEADER + PIXELS].to_vec();
        output.extend_from_slice(payload);
        let checksum = crc32fast::hash(&output);
        output.extend_from_slice(&checksum.to_le_bytes());
        output
    }

    #[test]
    fn video_state_validates_the_colour_boundary_before_mutating_the_machine() {
        let rom = test_rom();
        let mut source = Machine::new(&rom).unwrap();
        let mut live = Machine::new(&rom).unwrap();
        live.pad(0, 0x86);
        live.frames(2).unwrap();
        let before = live.state().unwrap();
        for n in [0, 1] {
            source.frames(n).unwrap();
            let state = source.state().unwrap();
            let mut snapshot = source.saved_bus();
            assert!(snapshot.forge_video.is_none());
            let invalid = if n == 0 { 256 } else { WIDTH * HEIGHT - 1 };
            for color_prefix in [invalid, WIDTH * HEIGHT + 1, usize::MAX] {
                snapshot.forge_video = Some(VideoRecord {
                    color_prefix,
                    slots: 1,
                });
                let bad = repack(&state, &fs::encode_value(&snapshot).unwrap());
                let err = live.load_state(&bad).unwrap_err();
                assert!(err.contains("PPU colour boundary"), "{err}");
                assert!(live.state().unwrap() == before);
            }
        }
    }

    #[test]
    fn restored_video_keeps_exact_sprite_slots_including_partial_fetches() {
        let rom = test_rom();
        let mut source = Machine::new(&rom).unwrap();
        let mut restored = Machine::new(&rom).unwrap();
        let ppu = &mut source.deck.bus_mut().ppu;
        for (sprite, x) in ppu
            .sprites
            .iter_mut()
            .zip([0, 254, 7, 255, 248, 127, 246, 247])
        {
            sprite.x = x;
        }
        // Including a hole in the set of valid slots. Rendering may be
        // turned off and back on in the middle of fetching a scanline.
        for mask in [0, 1, 2, 8, 0x10, 0x55, 0xaa, 0x7f, 0xff] {
            source.deck.bus_mut().ppu.restore_sprite_coverage(mask);
            let saved = source.state().unwrap();
            assert_eq!(source.saved_bus().forge_video.is_some(), mask != 0);
            restored.load_state(&saved).unwrap();
            let p = &restored.deck.bus().ppu;
            assert_eq!(p.sprite_coverage(), mask);
            for x in 0usize..256 {
                for (i, s) in p.sprites.iter().enumerate() {
                    let visible = mask & (1 << i) != 0 && x.wrapping_sub(usize::from(s.x)) < 8;
                    assert_eq!(p.spr_cover[x + 1] & (1 << i) != 0, visible);
                }
            }
            assert!(restored.state().unwrap() == saved);
        }
    }

    #[test]
    fn a_legacy_vblank_save_keeps_the_finished_frame_under_a_pending_mask_change() {
        let rom = test_rom();
        for region in ["ntsc", "pal", "dendy"] {
            let mut m = Machine::with_region(&rom, region).unwrap();
            m.frames(1).unwrap();
            let bus = m.deck.bus_mut();
            bus.ppu.frame.buffer.fill(0x21);
            bus.write_mask(0x41);
            let legacy = m.state().unwrap();
            assert!(m.saved_bus().forge_video.is_none());
            m.load_state(&legacy).unwrap();
            assert!(m.state().unwrap() == legacy);
            m.deck.bus_mut().write_mask(0);
            assert!(m.pixels().iter().all(|&p| p == 0x21), "{region}");
        }
    }

    #[test]
    fn v2_before_dmc_stop_delay_restores_and_unknown_versions_are_atomic() {
        let mut m = Machine::new(&test_rom()).unwrap();
        m.frames(1).unwrap();
        let full = m.state().unwrap();
        let mut payload = fs::encode_value(&m.saved_bus()).unwrap();
        // The first v2 saves omitted the countdown. The initial delayed
        // stop implementation also emitted an explicit zero. Construct
        // that second representation in its original field order.
        let dmc = fs::encode_value(&m.deck.bus().apu.dmc).unwrap();
        let start = payload
            .windows(dmc.len())
            .position(|bytes| bytes == dmc)
            .unwrap();
        assert_eq!(dmc[0], 0xde); // map16
        let count = u16::from_be_bytes([dmc[1], dmc[2]]);
        assert!(!dmc.windows(10).any(|w| w == b"stop_delay"));
        let following = b"\xacoutput_level";
        let offset = dmc
            .windows(following.len())
            .position(|bytes| bytes == following)
            .unwrap();
        payload[start + 1..start + 3].copy_from_slice(&(count + 1).to_be_bytes());
        payload.splice(start + offset..start + offset, *b"\xaastop_delay\x00");
        let explicit = repack(&full, &payload);
        assert_eq!(explicit.len(), full.len() + 12);
        for saved in [&full, &explicit] {
            m.frames(1).unwrap();
            m.load_state(saved).unwrap();
            assert_eq!(m.deck.bus().apu.dmc.stop_delay, 0);
            assert_eq!(m.info()["apu"]["dmc"]["stop_delay"], 0);
            assert!(m.state().unwrap() == full);
        }
        let call = m.history();
        for version in [0, 1, 3, 255] {
            let mut changed = full.clone();
            changed[7] = version;
            let split = changed.len() - 4;
            let checksum = crc32fast::hash(&changed[..split]);
            changed[split..].copy_from_slice(&checksum.to_le_bytes());
            let error = m.load_state(&changed).unwrap_err();
            assert!(error.contains("unsupported version"), "{error}");
            assert!(m.state().unwrap() == full);
            assert_eq!(m.history(), call);
        }
    }

    #[test]
    fn checkpoint_handles_hijacked_brk_and_postrender_counter_wrap() {
        use tetanes_core::cpu::IrqFlags;
        let mut rom = test_rom();
        rom[16 + 0x100] = 0x40;
        rom[16 + 0x3ffa..16 + 0x3ffc].copy_from_slice(&[0, 0x81]);
        let mut m = Machine::new(&rom).unwrap();
        assert!(m.run_to_scanline(239, 30000).unwrap());
        while m.cpu().dot < 317 {
            m.step().unwrap();
        }
        // Set the upper clocks directly instead of simulating several
        // years of play. Only the raw 32-bit PPU frame number wraps.
        let last = u64::from(u32::MAX);
        m.cycles += 29_780u64 << 32;
        m.frame = last;
        m.deck.bus_mut().ppu.frame.count = u32::MAX;
        m.deck.bus_mut().cpu.irq_flags.insert(IrqFlags::NMI);
        m.step().unwrap();
        assert_eq!(m.interrupt(), Some("nmi"));
        assert_eq!(m.cpu().frame, last + 1);
        assert_eq!(m.deck.bus().ppu.frame.count, 0);
        assert_eq!(m.step_timing().frame, last);
        assert_eq!(m.step_timing().scanline, 239);
        let time = serde_json::to_value(m.step_timing()).unwrap();
        let edge = m.debug_checkpoint().unwrap();
        m.step().unwrap();
        m.restore_debug_checkpoint(&edge).unwrap();
        assert_eq!(serde_json::to_value(m.step_timing()).unwrap(), time);
        assert_eq!(m.interrupt(), Some("nmi"));

        rom[16] = 0;
        let mut b = Machine::new(&rom).unwrap();
        b.deck.bus_mut().cpu.irq_flags.insert(IrqFlags::NMI);
        b.step().unwrap();
        assert!(b.step_timing().brk_hijacked);
        let edge = b.debug_checkpoint().unwrap();
        let timing = serde_json::to_value(b.step_timing()).unwrap();
        let frames = b.call_frames();
        b.step().unwrap();
        assert!(!b.step_timing().brk_hijacked);
        b.restore_debug_checkpoint(&edge).unwrap();
        assert_eq!(serde_json::to_value(b.step_timing()).unwrap(), timing);
        assert_eq!(b.call_frames(), frames);
        assert!(b.call_frames()[0].hijacked);
    }

    #[test]
    fn legacy_saves_still_restore_without_audio_history() {
        let mut m = Machine::new(&test_rom()).unwrap();
        m.frames(2).unwrap();
        m.pad(0, 0x55);
        let cpu = m.cpu();
        let mut payload = Vec::new();
        m.deck.serialize_state(&mut payload).unwrap();
        let legacy = repack(&m.state().unwrap(), &payload);
        m.pad(0, 0);
        m.frames(1).unwrap();
        assert!(!m.audio().is_empty());
        m.load_state(&legacy).unwrap();
        assert_eq!(m.cpu(), cpu);
        assert_eq!(m.pads()[0], 0x55);
        assert!(m.audio().is_empty());
        m.frames(1).unwrap();
        assert!(!m.audio().is_empty());
    }

    #[test]
    fn audio_history_accepts_a_legacy_fraction_and_preserves_all_32_bits() {
        let rom = test_rom();
        let mut source = Machine::new(&rom).unwrap();
        source.frames(2).unwrap();
        source.run_cycles(12_345).unwrap();
        let current = source.state().unwrap();
        for residual in [0, 1, 0xabc, 0xfff] {
            let mut snapshot = source.saved_bus();
            snapshot.forge_audio.offset = 0xfffff;
            snapshot.forge_audio.offset_low = residual;
            let payload = fs::encode_value(&snapshot).unwrap();
            let explicit = payload.windows(10).any(|w| w == b"offset_low");
            assert_eq!(explicit, residual != 0);
            let state = repack(&current, &payload);
            let mut restored = Machine::new(&rom).unwrap();
            restored.load_state(&state).unwrap();
            let pos = restored.deck.bus().apu.synth.render_history().2;
            assert_eq!(pos, 0xffff_f000 | i64::from(residual));
            assert_eq!(restored.cpu(), source.cpu());
            assert_eq!(restored.audio(), source.audio());
            assert!(restored.state().unwrap() == state);
        }
    }

    #[test]
    fn invalid_audio_never_disturbs_live_samples_hardware_or_watches() {
        let mut source = Machine::new(&test_rom()).unwrap();
        source.frames(1).unwrap();
        let initial = source.state().unwrap();
        let mut m = Machine::new(&test_rom()).unwrap();
        m.set_bus_trace(Some(crate::BusConfig {
            capacity: 8,
            filters: vec![],
        }))
        .unwrap();
        m.pad(1, 0x5a);
        m.frames(2).unwrap();
        m.run_cycles(12_345).unwrap();
        let history = m.bus_tail(8).copied().collect::<Vec<_>>();
        assert_eq!(history.len(), 8);
        let before = m.state().unwrap();
        for index in 0..20 {
            source.load_state(&initial).unwrap();
            let apu = &mut source.deck.bus_mut().apu;
            match index {
                0 => apu.filter_chain.high_pass_90.alpha = 0.0,
                1 => apu.filter_chain.high_pass_440.prev_output = f32::NAN,
                2 => apu.filter_chain.low_pass_14k.output = 999.0,
                3 => apu.filter_chain.high_pass_90.prev_input = f32::INFINITY,
                4 => apu.filter_chain.high_pass_440.delta = -999.0,
                5 => apu.filter_chain.region = tetanes_core::prelude::NesRegion::Pal,
                6 => apu.mapper_level = 999.0,
                7 => apu.mixed_level = -999.0,
                _ => (),
            }
            let mut state = source.saved_bus();
            let a = &mut state.forge_audio;
            let excessive = vec![1.0; a.deltas.len()];
            match index {
                8 => a.level = f32::NAN,
                9 => a.offset = -1,
                10 => a.offset = 1 << 20,
                11 => a.deltas = &a.deltas[1..],
                12 => a.deltas = &excessive,
                13 => a.pending = &[0.0; 1025],
                14 => a.last = &[0.0; 1025],
                15 => a.pending = &[f32::NAN],
                16 => a.last = &[f32::NEG_INFINITY],
                17 => a.last = &[f32::MAX],
                18 => a.offset_low = 1 << 12,
                19 => a.offset = i64::MAX,
                _ => (),
            }
            let bad = repack(&initial, &fs::encode_value(&state).unwrap());
            assert!(m.load_state(&bad).is_err(), "corruption {index}");
            assert!(m.state().unwrap() == before, "mutation {index}");
            assert!(m.bus_tail(8).eq(&history), "bus history {index}");
        }
        m.load_state(&initial).unwrap();
        assert!(m.state().unwrap() == initial);
    }

    #[test]
    fn mc_acc_incomplete_and_invalid_divider_checkpoints_preserve_the_machine() {
        let mut rom = test_rom();
        rom[6..12].copy_from_slice(&[0x40, 8, 0x30, 0, 7, 7]);
        let mut m = Machine::new(&rom).unwrap();
        m.frames(1).unwrap();
        let initial = m.state().unwrap();
        for mutation in 0..4 {
            let mut other = Machine::new(&rom).unwrap();
            let tetanes_core::mapper::Mapper::Txrom(b) = &mut other.deck.bus_mut().mapper else {
                panic!("unexpected board");
            };
            match mutation {
                0 => b.mc_acc = None,
                1 => b.mc_acc.as_mut().unwrap().phase = 8,
                2 => b.mmc3.a12_low_clock = 1,
                _ => {
                    b.mc_acc = None;
                    b.mmc3.revision = tetanes_core::mapper::Mmc3Revision::BC;
                }
            }
            assert!(m.load_state(&other.state().unwrap()).is_err());
            assert!(m.state().unwrap() == initial);
        }
    }

    #[test]
    fn mmc6_checkpoints_reject_closed_master_with_gates_or_reserved_bits_atomically() {
        let mut rom = test_rom();
        rom[6..12].copy_from_slice(&[0x40, 8, 0x10, 0, 4, 7]);
        let mut m = Machine::new(&rom).unwrap();
        let initial = m.state().unwrap();
        let mut forged = Machine::new(&rom).unwrap();
        for (select, control) in [(0, 0x80), (0x20, 0xf1), (0x20, 0x04)] {
            let tetanes_core::mapper::Mapper::Txrom(b) = &mut forged.deck.bus_mut().mapper else {
                panic!("unexpected board");
            };
            b.mmc3.bank_select = select;
            b.prg_ram_control = control;
            let bad = forged.state().unwrap();
            assert!(
                m.load_state(&bad)
                    .unwrap_err()
                    .contains("MMC3 configuration")
            );
            assert!(m.state().unwrap() == initial);
        }
    }

    #[test]
    fn saves_reject_trailing_data_oversized_collections_and_forged_layouts() {
        let mut m = Machine::new(&test_rom()).unwrap();
        m.frames(1).unwrap();
        let saved = m.state().unwrap();
        let payload = &saved[HEADER + PIXELS..saved.len() - 4];
        let mut extra = payload.to_vec();
        extra.push(0);
        let mut deep = vec![0x81, 0xa1, b'z'];
        deep.extend([0x91; 256]);
        deep.push(0);
        let oversized = vec![0x81, 0xa1, b'z', 0xdd, 255, 255, 255, 255];
        for damaged in [&extra, &deep, &oversized] {
            let err = m.load_state(&repack(&saved, damaged)).unwrap_err();
            assert!(err.contains("structure"), "{err}");
        }
        // Extend the length field without touching the source ROM. The
        // metadata decoder refuses it before the core allocates the arena.
        let mut altered = payload.to_vec();
        let memory = altered.windows(7).position(|w| w == b"\xa6memory").unwrap();
        let len = memory
            + altered[memory..]
                .windows(4)
                .position(|w| w == b"\xa3len")
                .unwrap()
            + 4;
        assert_eq!(altered[len], 0xcd);
        altered.splice(len..len + 3, [0xcf, 255, 255, 255, 255, 255, 255, 255, 255]);
        let err = m.load_state(&repack(&saved, &altered)).unwrap_err();
        assert!(
            err.contains("layout") || err.contains("range") || err.contains("integer"),
            "{err}"
        );
        assert_eq!(m.state().unwrap(), saved);
    }

    #[test]
    fn bad_component_values_do_not_partially_restore() {
        let mut m = Machine::new(&test_rom()).unwrap();
        let first = m.state().unwrap();
        let corruptions: [fn(&mut Bus); 10] = [
            |b| b.ppu.clock_divider = 0,
            |b| b.ppu.scroll.fine_x = 9,
            |b| b.ppu.cycle = 403,
            |b| b.cpu.master_clock = u32::MAX,
            |b| b.apu.frame_counter.step = 8,
            |b| b.apu.frame_counter.step_cycles = [0; 6],
            |b| b.apu.triangle.timer.cycle = u32::MAX,
            |b| b.apu.pulse1.duty = 255,
            |b| b.apu.triangle.sequence = 32,
            |b| b.apu.sample_rate = f32::INFINITY,
        ];
        for corrupt in corruptions {
            let mut other = Machine::new(&test_rom()).unwrap();
            corrupt(other.deck.bus_mut());
            let bad = other.state().unwrap();
            assert!(m.load_state(&bad).is_err());
            assert_eq!(first, m.state().unwrap());
        }
        m.step().unwrap();
    }

    #[test]
    fn reject_out_of_range_data_before_restoring_dma_and_rendering() {
        let rom = test_rom();
        let mut m = Machine::new(&rom).unwrap();
        let initial = m.state().unwrap();
        let mut source = Machine::new(&rom).unwrap();
        let changes: &[fn(&mut Bus)] = &[
            |b| b.cpu.dma_oam_addr = Some(0xffff),
            |b| b.ppu.io_decay[1] = 5,
            |b| b.ppu.oamaddr_hi = 64,
            |b| b.ppu.oamaddr_lo = 4,
            |b| b.ppu.overflow_count = 4,
            |b| b.ppu.scroll.delay_v_cycles = 3,
            |b| b.ppu.curr_palette = 255,
            |b| b.ppu.next_palette = 255,
            |b| b.ppu.prev_palette = 255,
            |b| b.ppu.tile_addr = u16::MAX,
            |b| b.ppu.sprites[0].palette = 255,
            |b| b.ppu.sprites[7].x = 256,
            |b| b.apu.master_clock = tetanes_core::apu::Apu::CYCLE_SIZE,
            |b| b.apu.dmc.timer.period = 65535,
            |b| b.apu.dmc.bytes_remaining = 65535,
            |b| b.apu.dmc.bytes_remaining = 1,
            |b| b.apu.dmc.sample_length = 2,
            |b| b.apu.dmc.sample_addr = 0x8000,
            |b| b.apu.dmc.sample_addr = 0xc001,
            |b| b.apu.dmc.addr = 0x4016,
            |b| {
                b.apu.dmc.addr = 0;
                b.apu.dmc.bytes_remaining = 1;
                b.apu.dmc.should_clock = true;
            },
            |b| b.apu.dmc.init = 4,
            |b| b.apu.dmc.stop_delay = 4,
            |b| b.apu.dmc.stop_delay = 2,
            |b| b.apu.dmc.bits_remaining = 0,
            |b| b.apu.pulse1.real_period = 65535,
            |b| b.apu.pulse2.sweep.period = 9,
            |b| b.apu.triangle.timer.period = 65535,
        ];
        for (index, change) in changes.iter().enumerate() {
            source.load_state(&initial).unwrap();
            change(source.deck.bus_mut());
            let damaged = source.state().unwrap();
            assert!(
                m.load_state(&damaged).is_err(),
                "accepted malformed field {index}"
            );
        }
        assert!(m.state().unwrap() == initial);
    }

    #[test]
    fn bounded_checkpoint_payload_mutations_are_atomic() {
        let mut m = Machine::new(&test_rom()).unwrap();
        m.run_cycles(321).unwrap();
        let initial = m.state().unwrap();
        let payload = &initial[HEADER + PIXELS..initial.len() - 4];
        let mut accepted = 0;
        for i in 0..96 {
            // Keep the envelope and recompute its CRC, so changes reach
            // the component validator. A changed RAM byte can still be a
            // perfectly good save. Rejects must leave the live bus intact.
            let mut altered = payload.to_vec();
            let offset = i * payload.len() / 96;
            altered[offset] ^= 1 << (i % 8);
            let changed = repack(&initial, &altered);
            if m.load_state(&changed).is_ok() {
                accepted += 1;
                let _ = m.info();
                let _ = m.trace(3);
                m.load_state(&initial).unwrap();
            }
            assert!(
                m.state().unwrap() == initial,
                "mutation {i} changed the original machine"
            );
        }
        assert!((1..96).contains(&accepted));
    }

    #[test]
    fn reset_between_dma_request_and_cpu_halt_discards_the_pending_transfer() {
        let mut rom = test_rom();
        rom[16..24].copy_from_slice(&[0xa9, 2, 0x8d, 0x14, 0x40, 0x4c, 5, 0x80]);
        let mut m = Machine::new(&rom).unwrap();
        m.poke_ram(0x0200, 0x5a).unwrap();
        m.step().unwrap();
        m.step().unwrap();
        assert_eq!(m.deck.bus().cpu.dma_oam_addr, Some(0x0200));
        let pending = m.state().unwrap();
        m.step().unwrap();
        assert_eq!(m.oam(0), 0x5a);
        m.load_state(&pending).unwrap();
        m.step().unwrap();
        assert_eq!(m.oam(0), 0x5a);
        m.load_state(&pending).unwrap();
        m.reset();
        assert_eq!(m.deck.bus().cpu.dma_oam_addr, None);
        let fresh = m.state().unwrap();
        m.load_state(&fresh).unwrap();
    }
}
