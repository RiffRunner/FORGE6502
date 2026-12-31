//! Count elapsed CPU bus cycles independently from nominal instruction costs.
//! NMI measurements include DMA and follow the actual return stack pointer.
use crate::{CpuState, Machine};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use tetanes_core::debug::{Access, Breakpoint, Breakpoints, FrameKind};

const ENTRY: u64 = 7;
mod ntsc;
use ntsc::NtscWindow;
const MAX_EVENTS: usize = 65_536;

/// A retired opcode in the innermost active NMI. The first argument
/// identifies its service by the cycle before the entry vector. Remaining
/// arguments are PC, zero-based PRG offset, elapsed opcode time and the
/// included OAM stall. The following interrupt vector is never included.
type NmiObserver<'a> = dyn FnMut(u64, u16, Option<usize>, u64, u64) -> Result<(), String> + 'a;

/// Probe's read-only observations at the end of the last instruction.
/// A following seven-cycle interrupt vector is charged to its handler.
/// The PPU position precedes that vector. A hijacked BRK has no separate
/// pre-vector position and retains the end of its own seven-cycle sequence.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct StepTiming {
    pub end: u64,
    pub frame: u64,
    pub scanline: u16,
    pub dot: u16,
    pub in_vblank: bool,
    pub oam_dma_cycles: u64,
    pub oam_dmc_reads: u16,
    /// All halted cycles, including the baseline sprite transfer.
    pub dma_halt_cycles: u32,
    /// CPU delay in excess of the synchronous sprite DMA cost.
    pub extra_dma_cycles: u32,
    pub dmc_reads: u32,
    pub brk_hijacked: bool,
}

#[derive(Serialize)]
struct Sample {
    pc: u16,
    cycle: u64,
    offset: Option<usize>,
    scanline: u16,
    dot: u16,
}

#[derive(Serialize)]
struct Frame {
    frame: u64,
    start: u64,
    cycles: u64,
    instructions: u64,
    markers: Vec<Sample>,
    pad: [u8; 2],
    nmi_cycles: u64,
    min_sp: u8,
    irq_count: u32,
}

#[derive(Serialize)]
struct Tick {
    index: usize,
    frame: u64,
    start: u64,
    resume: u64,
    cycles: u64,
    wait_cycles: u64,
    active_cycles: u64,
    nmi_cycles: u64,
    nmi_count: u32,
    wait_nmi_cycles: u64,
    wait_nmi_count: u32,
    active_nmi_count: u32,
    active_marker_count: u64,
    pad: [u8; 2],
    memory: Vec<u8>,
    frame_crc32: Option<String>,
    frame_sample: Option<u64>,
    oam_crc32: String,
}

struct Schedule<'a> {
    wait_pc: u16,
    resume_pc: u16,
    samples: &'a [u16],
    active_markers: &'a [u16],
}

#[derive(Serialize)]
struct Transfer {
    start: u64,
    first_write: u64,
    last_write: u64,
    dmc_reads: u16,
}

#[derive(Clone, Copy, Serialize)]
struct OamPosition {
    last_write: u64,
    scanline: u16,
    dot: u16,
    refresh_writes: u16,
}

/// A transfer can start before forced refresh and finish within it.
/// Count actual bus writes independently of NMI entry, RTI or instruction
/// boundaries. The summary also includes transfers in the foreground.
#[derive(Default, Serialize)]
struct PalOam {
    transfers: u64,
    overlaps: u64,
    refresh_writes: u64,
    first_overlap: Option<OamPosition>,
    last_transfer: Option<OamPosition>,
}

impl PalOam {
    fn record(&mut self, pos: OamPosition) {
        self.transfers += 1;
        self.last_transfer = Some(pos);
        if pos.refresh_writes != 0 {
            self.overlaps += 1;
            self.refresh_writes += u64::from(pos.refresh_writes);
            self.first_overlap.get_or_insert(pos);
        }
    }
}

/// A direct CPU write is sampled at the bus transfer, earlier than
/// instruction retirement. Keep the address before mirror decoding.
#[derive(Clone, Copy, Serialize)]
struct OamCpuPosition {
    cycle: u64,
    scanline: u16,
    dot: u16,
    register: u16,
    addr: u16,
    value: u8,
    dummy: bool,
}

#[derive(Default, Serialize)]
struct PalOamCpu {
    writes: u64,
    refresh_writes: u64,
    first_overlap: Option<OamCpuPosition>,
    last_write: Option<OamCpuPosition>,
}

impl PalOamCpu {
    fn record(&mut self, pos: OamCpuPosition, refresh: bool) {
        self.writes += 1;
        self.last_write = Some(pos);
        if refresh {
            self.refresh_writes += 1;
            self.first_overlap.get_or_insert(pos);
        }
    }
}

#[derive(Serialize)]
struct Nmi {
    frame: u64,
    pc: u16,
    start: u64,
    entry: u64,
    exit: u64,
    cycles: u64,
    handler_cycles: u64,
    exclusive_cycles: u64,
    depth: usize,
    brk_hijacked: bool,
    irq_hijacked: bool,
    scanline: u16,
    dot: u16,
    end_scanline: u16,
    end_dot: u16,
    overrun: bool,
    rendering: bool,
    oam_dmas: u32,
    oam_transfers: u32,
    oam_dma_cycles: u64,
    oam_dmc_reads: u32,
    first_oam_dma: Option<Transfer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pal_oam_dma: Option<PalOam>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pal_oam_cpu: Option<Box<PalOamCpu>>,
    ppu_writes: u32,
    last_ppu_cycle: Option<u64>,
    last_ppu_scanline: Option<u16>,
    last_ppu_dot: Option<u16>,
    ppu_overrun: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    ntsc: Option<NtscWindow>,
}

struct Active {
    state: CpuState,
    rendering: bool,
    brk_hijacked: bool,
    irq_hijacked: bool,
    child_cycles: u64,
    dmas: u32,
    transfers: u32,
    dma_cycles: u64,
    dmc_reads: u32,
    first_dma: Option<Transfer>,
    pal_oam_dma: Option<PalOam>,
    pal_oam_cpu: Option<Box<PalOamCpu>>,
    writes: u32,
    last_write: Option<CpuState>,
    last_sprite_cycle: Option<u64>,
    halt_cycles: u64,
    extra_dma_cycles: u64,
    samples: u64,
    irq_count: u64,
}

fn write_watch(start: u16, end: u16) -> Breakpoint {
    Breakpoint {
        start,
        end,
        access: Access::WRITE,
        offset: None,
        condition: None,
        breaks: false,
    }
}

impl Machine {
    // The raw PPU field can start one higher than the public frame and
    // wraps after 2^32 fields. Only the elapsed difference is meaningful.
    #[inline]
    fn before_vector(&self) -> Option<(u64, u16, u16)> {
        let bus = self.deck.bus();
        let (raw, line, dot) = bus.cpu.before_vector?;
        let delta = bus.ppu.frame.count.wrapping_sub(raw);
        Some((self.frame.saturating_sub(u64::from(delta)), line, dot))
    }

    /// Inspect immediately after step(). No bus recording or watches
    /// are required. These observations expire on the next instruction.
    #[inline]
    pub fn step_timing(&self) -> StepTiming {
        let bus = self.deck.bus();
        let ppu = &bus.ppu;
        let (frame, scanline, dot) =
            self.before_vector()
                .unwrap_or((self.frame, ppu.scanline, ppu.cycle));
        let (oam_dma_cycles, oam_dmc_reads) = bus.cpu.oam_dma_timing.map_or((0, 0), |d| {
            (u64::from(d.last_write.wrapping_sub(d.start)), d.dmc_reads)
        });
        let entry = if self.deck.interrupt_taken().is_some() {
            ENTRY
        } else {
            0
        };
        StepTiming {
            end: self.cycles.saturating_sub(entry),
            frame,
            scanline,
            dot,
            in_vblank: (scanline, dot) >= (ppu.vblank_scanline, 1)
                && (scanline, dot) < (ppu.prerender_scanline, 1),
            oam_dma_cycles,
            oam_dmc_reads,
            dma_halt_cycles: bus.cpu.dma_activity.cycles,
            extra_dma_cycles: bus.cpu.dma_activity.cycles - bus.cpu.dma_activity.oam_base,
            dmc_reads: bus.cpu.dma_activity.samples,
            brk_hijacked: bus.cpu.brk_hijacked,
        }
    }

    // The game loop and an interrupt may call the same wait or poll routine.
    // Consult the stack only at requested PCs, never for the full instruction stream.
    fn in_handler(&self) -> bool {
        self.deck.call_stack().is_some_and(|stack| {
            stack
                .frames()
                .iter()
                .any(|frame| frame.kind != FrameKind::Call)
        })
    }

    pub fn profile(&mut self, count: u32, markers: &[u16]) -> Result<Value, String> {
        self.profile_replay(count, markers, &[])
    }

    /// Replay entries are indexed relative to this call. Inputs are set at
    /// the beginning of each interval and held until changed. All cycle
    /// timestamps are absolute since power-on. The first interval can be
    /// partial, as execution ends on post-render boundaries.
    pub fn profile_replay(
        &mut self,
        count: u32,
        markers: &[u16],
        inputs: &[[u8; 2]],
    ) -> Result<Value, String> {
        self.run_profile(count, markers, inputs, None, None)
    }

    /// As profile_replay, streaming retired NMI instruction charges. A
    /// partial final service may remain open. Pair complete services by start.
    pub fn profile_replay_observed(
        &mut self,
        count: u32,
        markers: &[u16],
        inputs: &[[u8; 2]],
        observer: &mut NmiObserver<'_>,
    ) -> Result<Value, String> {
        self.run_profile(count, markers, inputs, None, Some(observer))
    }

    /// Align controller changes to a game loop's wait call. Measure the
    /// active interval after the wait returns through the next wait call.
    pub fn profile_ticks(
        &mut self,
        wait_pc: u16,
        resume_pc: u16,
        inputs: &[[u8; 2]],
        max_frames: u32,
    ) -> Result<Value, String> {
        self.profile_ticks_at(wait_pc, resume_pc, inputs, max_frames, &[])
    }

    /// Additionally observe the specified CPU addresses at each tick end.
    /// The memory vector is in caller-supplied order. OAM is sampled at
    /// tick end too. Frame CRC is over unfiltered 256x240 RGBA8 at the
    /// first NMI during the wait, or null if there was no such NMI.
    pub fn profile_ticks_at(
        &mut self,
        wait_pc: u16,
        resume_pc: u16,
        inputs: &[[u8; 2]],
        max_frames: u32,
        samples: &[u16],
    ) -> Result<Value, String> {
        self.profile_ticks_counted(wait_pc, resume_pc, inputs, max_frames, samples, &[])
    }

    /// Count visits to selected instruction addresses between resume and
    /// the next wait. A compact counter avoids truncating busy-loop traces.
    pub fn profile_ticks_counted(
        &mut self,
        wait_pc: u16,
        resume_pc: u16,
        inputs: &[[u8; 2]],
        max_frames: u32,
        samples: &[u16],
        active_markers: &[u16],
    ) -> Result<Value, String> {
        self.profile_ticks_observed(
            [wait_pc, resume_pc],
            inputs,
            max_frames,
            samples,
            active_markers,
            None,
        )
    }

    /// Align controller input and optional NMI charges to a pair of wait
    /// and resume addresses. Attribution never needs physical bus capture.
    pub fn profile_ticks_observed(
        &mut self,
        [wait_pc, resume_pc]: [u16; 2],
        inputs: &[[u8; 2]],
        max_frames: u32,
        samples: &[u16],
        active_markers: &[u16],
        observer: Option<&mut NmiObserver<'_>>,
    ) -> Result<Value, String> {
        if active_markers.len() > 256 {
            return Err("tick profiling supports at most 256 foreground markers".into());
        }
        if wait_pc == resume_pc || inputs.is_empty() || inputs.len() > 36_000 || samples.len() > 256
        {
            return Err("tick profiling requires distinct markers, 1..36000 inputs and at most 256 sampled bytes".into());
        }
        if max_frames == 0 || max_frames > 36_000 {
            return Err("tick profile limit must be 1..36000 frames".into());
        }
        let start = self.frame;
        while self.cpu().pc != wait_pc || self.in_handler() {
            if self.frame - start >= u64::from(max_frames) {
                return Err(format!(
                    "wait PC {wait_pc:04X} not reached within {max_frames} frames"
                ));
            }
            self.step()?;
        }
        let count = max_frames - (self.frame - start) as u32;
        self.run_profile(
            count,
            &[wait_pc, resume_pc],
            inputs,
            Some(Schedule {
                wait_pc,
                resume_pc,
                samples,
                active_markers,
            }),
            observer,
        )
    }

    fn run_profile(
        &mut self,
        count: u32,
        markers: &[u16],
        inputs: &[[u8; 2]],
        schedule: Option<Schedule<'_>>,
        observer: Option<&mut NmiObserver<'_>>,
    ) -> Result<Value, String> {
        if count > 36_000 || markers.len() > 256 {
            return Err("profile limit is 36000 frames and 256 markers per request".into());
        }
        if self.watches.len() + 2 > Breakpoints::MAX {
            return Err("profiling requires two free watchpoints".into());
        }
        self.deck.set_breakpoints(
            self.watches
                .iter()
                .cloned()
                .chain([write_watch(0x2000, 0x3fff), write_watch(0x4014, 0x4014)]),
        );
        // This log is independent of any caller's physical trace or
        // access filters. Keep its lifetime bounded on early exits too.
        let saved = self.deck.bus_mut().cpu.oam_cpu_writes.take();
        if self.pal_oam().is_some() {
            self.deck.bus_mut().cpu.oam_cpu_writes = Some(Box::default());
        }
        let result = self.measure(count, markers, inputs, schedule, observer);
        self.deck.bus_mut().cpu.oam_cpu_writes = saved;
        self.deck.set_breakpoints(self.watches.iter().cloned());
        result
    }

    fn measure(
        &mut self,
        count: u32,
        markers: &[u16],
        inputs: &[[u8; 2]],
        schedule: Option<Schedule<'_>>,
        mut observer: Option<&mut NmiObserver<'_>>,
    ) -> Result<Value, String> {
        let first = self.cpu();
        let start_instructions = self.instructions;
        let mut armed = vec![false; 65536];
        let mut counts = vec![false; 65536];
        if let Some(spec) = &schedule {
            for &pc in spec.active_markers {
                counts[usize::from(pc)] = true;
            }
        }
        for &pc in markers {
            armed[usize::from(pc)] = true;
        }
        let ppu = &self.deck.bus().ppu;
        let ntsc = self.deck.region().is_ntsc();
        let vblank = ppu.vblank_scanline;
        let prerender = ppu.prerender_scanline;
        let past_deadline = |start: CpuState, end: CpuState| -> bool {
            start.frame != end.frame
                || (end.scanline, end.dot) < (vblank, 1)
                || (end.scanline, end.dot) >= (prerender, 1)
        };
        let mut frames = Vec::with_capacity(count as usize);
        let mut ticks: Vec<Tick> = Vec::new();
        let mut done = false;
        let mut active: Vec<Active> = Vec::new();
        let mut nmis = Vec::new();
        let mut pc_costs: HashMap<(u16, Option<usize>), (u64, u64)> = HashMap::new();
        let mut omitted_hits = 0u64;
        let mut omitted_cycles = 0u64;
        let mut min_sp = first.sp;
        let mut marker_count = 0usize;
        let mut interrupt_cycles = 0;
        let mut pending_dmas = 0u64;
        let mut transfers = 0u64;
        let mut dma_cycles = 0u64;
        let mut halted = 0u64;
        let mut dma_extra = 0u64;
        let mut samples = 0u64;
        let mut pal_oam_dma = self.pal_oam().map(|_| PalOam::default());
        let mut pal_oam_cpu = PalOamCpu::default();
        for i in 0..count {
            if schedule.is_none()
                && let Some(&[one, two]) = inputs.get(i as usize)
            {
                self.pad(0, one);
                self.pad(1, two);
            }
            let start = self.cpu();
            let mut row = Frame {
                frame: start.frame,
                start: start.cycles,
                cycles: 0,
                instructions: 0,
                markers: Vec::new(),
                pad: self.pads(),
                nmi_cycles: 0,
                min_sp: start.sp,
                irq_count: 0,
            };
            while self.frame == start.frame {
                let before = self.cpu();
                let pc = before.pc;
                let offset = self.prg_offset(pc);
                let rti = !active.is_empty() && self.peek(pc) == 0x40;
                if armed[usize::from(pc)]
                    && (schedule.is_none() || (active.is_empty() && !self.in_handler()))
                {
                    if let Some(spec) = &schedule {
                        if pc == spec.wait_pc {
                            if let Some(tick) = ticks.last_mut() {
                                if tick.resume == 0 {
                                    return Err(format!(
                                        "tick {} reached the next wait before resume PC {:04X}",
                                        tick.index, spec.resume_pc
                                    ));
                                }
                                tick.cycles = before.cycles - tick.start;
                                tick.wait_cycles = tick.resume - tick.start;
                                tick.active_cycles = before.cycles - tick.resume;
                                tick.memory =
                                    spec.samples.iter().map(|&addr| self.peek(addr)).collect();
                                tick.oam_crc32 = format!(
                                    "{:08x}",
                                    crc32fast::hash(&self.deck.bus().ppu.oamdata[0..256])
                                );
                            }
                            let Some(&pad) = inputs.get(ticks.len()) else {
                                done = true;
                                break;
                            };
                            self.pad(0, pad[0]);
                            self.pad(1, pad[1]);
                            if row.instructions == 0 {
                                row.pad = pad;
                            }
                            ticks.push(Tick {
                                index: ticks.len(),
                                frame: before.frame,
                                start: before.cycles,
                                resume: 0,
                                cycles: 0,
                                wait_cycles: 0,
                                active_cycles: 0,
                                nmi_cycles: 0,
                                nmi_count: 0,
                                wait_nmi_cycles: 0,
                                wait_nmi_count: 0,
                                active_nmi_count: 0,
                                active_marker_count: 0,
                                pad,
                                memory: Vec::new(),
                                frame_crc32: None,
                                frame_sample: None,
                                oam_crc32: String::new(),
                            });
                        } else if let Some(tick) = ticks.last_mut() {
                            if tick.resume != 0 {
                                return Err(format!(
                                    "tick {} reached resume more than once",
                                    tick.index
                                ));
                            }
                            tick.resume = before.cycles;
                        }
                    }
                    if marker_count < MAX_EVENTS {
                        row.markers.push(Sample {
                            pc,
                            cycle: before.cycles,
                            offset,
                            scanline: before.scanline,
                            dot: before.dot,
                        });
                    }
                    marker_count += 1;
                }
                if counts[usize::from(pc)]
                    && let Some(tick) = ticks.last_mut()
                    && tick.resume != 0
                    && active.is_empty()
                    && !self.in_handler()
                {
                    tick.active_marker_count += 1;
                }
                self.step()?;
                let after = self.cpu();
                let interrupt = self.deck.interrupt_taken();
                // Interrupt vectoring happens after the instruction. Do not
                // charge those seven cycles to its PC, or to a preceding RTI.
                let entry = if interrupt.is_some() { ENTRY } else { 0 };
                let elapsed = after.cycles - before.cycles - entry;
                interrupt_cycles += entry;
                let key = (pc, offset);
                if pc_costs.len() < MAX_EVENTS || pc_costs.contains_key(&key) {
                    let (hits, cycles) = pc_costs.entry(key).or_default();
                    *hits += 1;
                    *cycles += elapsed;
                } else {
                    omitted_hits += 1;
                    omitted_cycles += elapsed;
                }
                row.instructions += 1;
                row.min_sp = row.min_sp.min(after.sp);
                // The core runs an external vector in the instruction's final
                // step. Retain the PPU location at the instruction boundary.
                let cpu = &self.deck.bus().cpu;
                let dma = cpu.dma_activity;
                if dma.cycles != 0 {
                    let extra = u64::from(dma.cycles - dma.oam_base);
                    halted += u64::from(dma.cycles);
                    dma_extra += extra;
                    samples += u64::from(dma.samples);
                    if let Some(event) = active.last_mut() {
                        event.halt_cycles += u64::from(dma.cycles);
                        event.extra_dma_cycles += extra;
                        event.samples += u64::from(dma.samples);
                    }
                }
                if let Some(on_retire) = observer.as_deref_mut()
                    && let Some(handler) = active.last()
                {
                    let stall = cpu
                        .oam_dma_timing
                        .map_or(0, |d| u64::from(d.last_write.wrapping_sub(d.start)));
                    on_retire(handler.state.cycles - ENTRY, pc, offset, elapsed, stall)?;
                }
                let mut boundary = after;
                if let Some((frame, line, dot)) = self.before_vector() {
                    boundary.cycles -= ENTRY;
                    boundary.frame = frame;
                    boundary.scanline = line;
                    boundary.dot = dot;
                }
                if let Some(dma) = cpu.oam_dma_timing {
                    let absolute = |cycle: u32| {
                        before.cycles + u64::from(cycle.wrapping_sub(before.cycles as u32))
                    };
                    let cost = u64::from(dma.last_write.wrapping_sub(dma.start));
                    transfers += 1;
                    dma_cycles += cost;
                    if let Some(total) = &mut pal_oam_dma {
                        let pos = OamPosition {
                            last_write: absolute(dma.last_write),
                            scanline: dma.last_scanline,
                            dot: dma.last_dot,
                            refresh_writes: dma.pal_refresh_writes,
                        };
                        total.record(pos);
                        if let Some(event) = active.last_mut() {
                            event.pal_oam_dma.get_or_insert_default().record(pos);
                        }
                    }
                    if let Some(event) = active.last_mut() {
                        event.transfers += 1;
                        event.dma_cycles += cost;
                        event.dmc_reads += u32::from(dma.dmc_reads);
                        event.last_sprite_cycle = Some(absolute(dma.last_write));
                        event.first_dma.get_or_insert_with(|| Transfer {
                            start: absolute(dma.start),
                            first_write: absolute(dma.first_write),
                            last_write: absolute(dma.last_write),
                            dmc_reads: dma.dmc_reads,
                        });
                    }
                }
                if let Some(writes) = self.deck.bus_mut().cpu.oam_cpu_writes.as_deref_mut()
                    && writes[1].is_some()
                {
                    // A 6502 RMW drives the old and new bytes in consecutive
                    // cycles. Either, both or neither can overlap refresh.
                    for (index, slot) in writes.iter_mut().enumerate() {
                        let Some(write) = slot.take() else { continue };
                        let pos = OamCpuPosition {
                            cycle: before.cycles
                                + u64::from(write.cycle.wrapping_sub(before.cycles as u32)),
                            scanline: write.scanline,
                            dot: write.dot,
                            register: 0x2004,
                            addr: write.addr,
                            value: write.value,
                            dummy: index == 0,
                        };
                        pal_oam_cpu.record(pos, write.refresh);
                        if let Some(event) = active.last_mut() {
                            event
                                .pal_oam_cpu
                                .get_or_insert_default()
                                .record(pos, write.refresh);
                        }
                    }
                }
                for write in self.deck.drain_access_log() {
                    if write.access != Access::WRITE {
                        continue;
                    }
                    if write.addr == 0x4014 {
                        pending_dmas += 1;
                        if let Some(measurement) = active.last_mut() {
                            measurement.dmas += 1;
                        }
                    } else if (0x2000..=0x3fff).contains(&write.addr)
                        && let Some(measurement) = active.last_mut()
                    {
                        measurement.writes += 1;
                        measurement.last_write = Some(boundary);
                    }
                }
                // An IRQ nested under an NMI may itself execute RTI. Only
                // accept the return that consumes this entry's stack frame.
                if rti && active.last().is_some_and(|m| m.state.sp == before.sp) {
                    let event = active.pop().unwrap();
                    let s = event.state;
                    let exit = after.cycles - entry;
                    let start = s.cycles - ENTRY;
                    let cycles = exit - start;
                    if let Some(parent) = active.last_mut() {
                        parent.child_cycles += cycles;
                    }
                    if nmis.len() >= MAX_EVENTS {
                        return Err("too many NMIs in profile, request fewer frames".into());
                    }
                    nmis.push(Nmi {
                        frame: s.frame,
                        pc: s.pc,
                        start,
                        entry: s.cycles,
                        exit,
                        cycles,
                        handler_cycles: exit - s.cycles,
                        exclusive_cycles: cycles - event.child_cycles,
                        depth: active.len(),
                        brk_hijacked: event.brk_hijacked,
                        irq_hijacked: event.irq_hijacked,
                        scanline: s.scanline,
                        ntsc: ntsc.then(|| NtscWindow::measure(&event, cycles)),
                        dot: s.dot,
                        end_scanline: boundary.scanline,
                        end_dot: boundary.dot,
                        overrun: past_deadline(s, boundary),
                        rendering: event.rendering,
                        oam_dmas: event.dmas,
                        oam_transfers: event.transfers,
                        oam_dma_cycles: event.dma_cycles,
                        oam_dmc_reads: event.dmc_reads,
                        first_oam_dma: event.first_dma,
                        pal_oam_dma: event.pal_oam_dma,
                        pal_oam_cpu: event.pal_oam_cpu,
                        ppu_writes: event.writes,
                        last_ppu_cycle: event.last_write.map(|w| w.cycles - start),
                        last_ppu_scanline: event.last_write.map(|w| w.scanline),
                        last_ppu_dot: event.last_write.map(|w| w.dot),
                        ppu_overrun: event.last_write.is_some_and(|w| past_deadline(s, w)),
                    });
                }
                match interrupt {
                    Some(FrameKind::Nmi) => {
                        // At the next wait the PPU may already have drawn
                        // part of a new frame. Snapshot the last completed
                        // image before the handler changes video state.
                        if let Some(tick) = ticks.last_mut()
                            && tick.resume == 0
                            && tick.frame_crc32.is_none()
                        {
                            tick.frame_crc32 =
                                Some(format!("{:08x}", crc32fast::hash(self.rgba())));
                            tick.frame_sample = Some(after.frame);
                        }
                        if active.len() >= 85 {
                            return Err("NMI nesting exceeded the 256-byte stack".into());
                        }
                        active.push(Active {
                            state: after,
                            rendering: self.deck.bus().ppu.mask_rendering_enabled,
                            brk_hijacked: self.deck.bus().cpu.brk_hijacked,
                            irq_hijacked: self
                                .deck
                                .call_stack()
                                .and_then(|stack| stack.frames().last())
                                .is_some_and(|frame| frame.origin.irq_hijacked),
                            child_cycles: 0,
                            dmas: 0,
                            transfers: 0,
                            dma_cycles: 0,
                            dmc_reads: 0,
                            first_dma: None,
                            pal_oam_dma: None,
                            pal_oam_cpu: None,
                            writes: 0,
                            last_sprite_cycle: None,
                            halt_cycles: 0,
                            extra_dma_cycles: 0,
                            samples: 0,
                            irq_count: 0,
                            last_write: None,
                        });
                    }
                    Some(FrameKind::Irq) => {
                        row.irq_count += 1;
                        if let Some(parent) = active.last_mut() {
                            parent.irq_count += 1;
                        }
                    }
                    _ => (),
                }
            }
            row.cycles = self.cycles - start.cycles;
            min_sp = min_sp.min(row.min_sp);
            frames.push(row);
            if done {
                break;
            }
        }
        if schedule.is_some() && !done {
            return Err(format!(
                "tick profiling ran out of frames after {} complete ticks, PC {:04X}",
                ticks.len().saturating_sub(1),
                self.cpu().pc
            ));
        }
        nmis.sort_by_key(|n| n.entry);
        for nmi in &nmis {
            if let Some(frame) = frames.get_mut((nmi.frame - first.frame) as usize) {
                frame.nmi_cycles += nmi.exclusive_cycles;
            }
            let i = ticks.partition_point(|t| t.start <= nmi.start);
            if i > 0 {
                let tick = &mut ticks[i - 1];
                tick.nmi_count += 1;
                tick.nmi_cycles += nmi.exclusive_cycles;
                if nmi.start < tick.resume {
                    tick.wait_nmi_count += 1;
                    tick.wait_nmi_cycles += nmi.exclusive_cycles;
                } else {
                    tick.active_nmi_count += 1;
                }
            }
        }
        let mut costs: Vec<_> = pc_costs.into_iter().collect();
        costs.sort_unstable_by_key(|&(key, (_, cycles))| (std::cmp::Reverse(cycles), key));
        let hotspots:Vec<_> = costs.into_iter().map(|((pc,offset),(hits,cycles))| {
            json!({"pc":pc,"offset":offset,"hits":hits,"cycles":cycles})
        }).collect();
        let nmi_total: u64 = nmis.iter().map(|n| n.cycles).sum();
        let summary = json!({
            "count":nmis.len(),"min":nmis.iter().map(|n|n.cycles).min(),
            "max":nmis.iter().map(|n|n.cycles).max(),
            "mean":if nmis.is_empty(){None}else{Some(nmi_total as f64 / nmis.len() as f64)},
            "overruns":nmis.iter().filter(|n|n.overrun).count(),
            "ppu_overruns":nmis.iter().filter(|n|n.ppu_overrun).count(),
            "incomplete":active.len(),
        });
        let mut result = json!({
            "frames":frames,"nmis":nmis,"nmi":summary,"hotspots":hotspots,"ticks":ticks,
            "sample_addresses":schedule.as_ref().map(|s|s.samples),
            "active_markers":schedule.as_ref().map(|s|s.active_markers),
            "rom_crc32":format!("{:08x}",self.rom_crc),
            "total_cycles":self.cycles-first.cycles,"instructions":self.instructions-start_instructions,
            "interrupt_cycles":interrupt_cycles, "oam_dmas":pending_dmas,
            "oam_transfers":transfers, "oam_dma_cycles":dma_cycles,
            "dma_halt_cycles":halted, "extra_dma_cycles":dma_extra, "dmc_reads":samples,
            "hotspots_truncated":omitted_hits != 0, "omitted_hits":omitted_hits, "omitted_cycles":omitted_cycles,
            "min_sp":min_sp,"marker_count":marker_count,"markers_truncated":marker_count > MAX_EVENTS,
            "region":format!("{:?}",self.deck.region()).to_lowercase(),
            "start":first,"end":self.cpu(),
        });
        if ntsc {
            result["ntsc_vblank"] = ntsc::summary(&nmis, active.len());
        }
        if let Some(total) = pal_oam_dma {
            result["nmi"]["pal_oam_overlaps"] = json!(
                nmis.iter()
                    .filter(|n| n.pal_oam_dma.as_ref().is_some_and(|t| t.overlaps > 0))
                    .count()
            );
            result["pal_oam_dma"] = json!(total);
        }
        if pal_oam_cpu.writes != 0 {
            result["pal_oam_cpu"] = json!(pal_oam_cpu);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tetanes_core::cpu::IrqFlags;

    #[test]
    fn pal_manual_stamps_cross_the_raw_cpu_clock_wrap_and_clear_on_errors() {
        let mut rom = vec![0; 16 + 0x4000];
        rom[..5].copy_from_slice(b"NES\x1a\x01");
        rom[16..22].copy_from_slice(&[0xee, 0xfc, 0x3f, 0x4c, 3, 0x80]);
        rom[16 + 0x3ffc..16 + 0x3ffe].copy_from_slice(&[0, 0x80]);
        let mut m = Machine::with_region(&rom, "pal").unwrap();
        let start = u64::from(u32::MAX) - 4;
        m.cycles = start;
        m.deck.bus_mut().cpu.cycle = start as u32;
        let data = m.profile(1, &[]).unwrap();
        let manual = &data["pal_oam_cpu"];
        assert_eq!(manual["writes"], 2);
        assert_eq!(manual["refresh_writes"], 0);
        assert!(manual["first_overlap"].is_null());
        assert_eq!(manual["last_write"]["cycle"], start + 6);
        assert!(m.deck.bus().cpu.oam_cpu_writes.is_none());
        rom[16] = 2; // Deliberate JAM aborts a profile inside the measurement loop.
        let mut broken = Machine::with_region(&rom, "pal").unwrap();
        assert!(broken.profile(1, &[]).is_err());
        assert!(broken.deck.bus().cpu.oam_cpu_writes.is_none());
    }

    #[test]
    fn hijacked_brk_frame_retains_software_return_and_the_nmi_vector() {
        let mut rom = vec![0; 16 + 0x4000 + 0x2000];
        rom[..6].copy_from_slice(b"NES\x1a\x01\x01");
        let prg = &mut rom[16..16 + 0x4000];
        prg[..5].copy_from_slice(&[0, 0xea, 0x4c, 2, 0x80]);
        prg[0x1000] = 0x40;
        prg[0x3ffa..].copy_from_slice(&[0, 0x90, 0, 0x80, 0, 0xa0]);
        let mut m = Machine::new(&rom).unwrap();
        m.deck.bus_mut().cpu.irq_flags.insert(IrqFlags::NMI);
        m.step().unwrap();
        let f = m.call_frames()[0];
        assert_eq!(
            (f.kind, f.caller, f.entry, f.return_pc),
            ("Nmi", 0x8000, 0x9000, 0x8002)
        );
        assert!(f.hijacked);
        assert_eq!(f.entry_instruction, 1);
        assert_eq!(f.current_status.unwrap() & 0x30, 0x30);
        m.step().unwrap();
        assert_eq!(m.cpu().pc, 0x8002);
        assert_eq!(m.call_depth(), 0);
    }

    #[test]
    fn hijacked_brk_and_wrapping_dma_time_do_not_double_charge_the_entry() {
        let mut rom = vec![0; 16 + 0x4000 + 0x2000];
        rom[..6].copy_from_slice(b"NES\x1a\x01\x01");
        let prg = &mut rom[16..16 + 0x4000];
        prg[..5].copy_from_slice(&[0, 0xea, 0x4c, 2, 0x80]); // BRK then spin
        prg[0x1000..0x1006].copy_from_slice(&[0xa9, 2, 0x8d, 0x14, 0x40, 0x40]);
        prg[0x3ffa..].copy_from_slice(&[0, 0x90, 0, 0x80, 0, 0x90]);
        let mut m = Machine::new(&rom).unwrap();
        // Arrange an edge just before BRK. Deliver the same seven cycles
        // via the NMI vector and let OAM DMA straddle the 32-bit wrap.
        let origin = u64::from(u32::MAX) - 30;
        m.cycles = origin;
        let cpu = &mut m.deck.bus_mut().cpu;
        cpu.cycle = origin as u32;
        cpu.irq_flags.insert(IrqFlags::NMI);
        m.set_bus_trace(Some(crate::BusConfig {
            capacity: 65536,
            ..crate::BusConfig::default()
        }))
        .unwrap();
        let report = m.profile(1, &[]).unwrap();
        assert_eq!(report["nmi"]["count"], 1);
        assert_eq!(report["interrupt_cycles"], 7);
        let event = &report["nmis"][0];
        assert_eq!(event["brk_hijacked"], true);
        assert_eq!(event["start"], origin);
        assert_eq!(event["first_oam_dma"]["start"], origin + 13);
        let stall = event["oam_dma_cycles"].as_u64().unwrap();
        assert!(matches!(stall, 513 | 514));
        assert_eq!(event["first_oam_dma"]["last_write"], origin + 13 + stall);
        assert_eq!(event["cycles"], 19 + stall);
        let trace = m.bus_tail(65536).collect::<Vec<_>>();
        assert_eq!(trace.len() as u64, m.cpu().cycles - origin);
        for (index, row) in trace.iter().enumerate() {
            assert_eq!(row.cycle, origin + index as u64 + 1);
        }
        assert_eq!((trace[5].addr, trace[6].addr), (0xfffa, 0xfffb));
        assert!(trace[..7].iter().all(|e| e.pc == 0x8000 && e.opcode == 0));
        assert_eq!(trace[13].kind, "dma_halt");
        assert_eq!(trace[12 + stall as usize].kind, "oam_write");
        let billed: u64 = report["hotspots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["cycles"].as_u64().unwrap())
            .sum();
        assert_eq!(report["total_cycles"], billed + 7);
    }
}
