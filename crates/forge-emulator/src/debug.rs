use crate::Machine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tetanes_core::{
    cart::NesHeader,
    cpu::{Disasm, DmaActivity, OamDmaTiming, instr::AddrMode},
    debug::{Access, Breakpoint, Breakpoints, CallStack, FrameKind, PcHistory, expr::Expr},
    memory::{PAGE_SIZE, Src},
};

/// One active frame with the recorded PRG locations and current stack contents.
/// Offsets are zero-based PRG bytes without the cartridge header. Return PCs
/// include the extra increment performed by RTS. A null status denotes JSR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CallInfo {
    pub index: usize,
    pub depth: usize,
    pub kind: &'static str,
    pub caller: u16,
    pub caller_offset: Option<usize>,
    pub entry: u16,
    pub entry_offset: Option<usize>,
    pub entry_instruction: u64,
    pub sp: u8,
    pub stack_low: u16,
    pub stack_high: u16,
    pub return_pc: u16,
    pub return_offset: Option<usize>,
    pub current_return_pc: u16,
    pub current_return_offset: Option<usize>,
    pub return_changed: bool,
    pub mapping_changed: bool,
    pub status: Option<u8>,
    pub current_status: Option<u8>,
    /// NMI selected its vector during the execution of a BRK.
    pub hijacked: bool,
    /// IRQ alone was selected before entry, then NMI replaced its vector.
    pub irq_hijacked: bool,
}

/// Opaque in-memory checkpoint for Probe reverse execution. Keeps CPU
/// history, observed calls and the last instruction's vector and DMA
/// timing. A disk state starts a new observation history. Debugger
/// controls remain those of the receiving session.
#[derive(Clone)]
pub struct DebugCheckpoint {
    state: Vec<u8>,
    calls: Option<CallStack>,
    pcs: Option<PcHistory>,
    interrupt: Option<FrameKind>,
    before_vector: Option<(u32, u16, u16)>,
    brk_hijacked: bool,
    oam_dma: Option<OamDmaTiming>,
    dma_activity: DmaActivity,
}

impl DebugCheckpoint {
    /// Approximate retained bytes, including the 128-entry PC ring.
    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.state.capacity()
            + self
                .calls
                .as_ref()
                .map_or(0, |s| std::mem::size_of_val(s.frames()))
            + 128 * std::mem::size_of::<u16>()
    }
}

impl Machine {
    /// Capture a validated hardware state and this session's trace context.
    pub fn debug_checkpoint(&self) -> Result<DebugCheckpoint, String> {
        let bus = self.deck.bus();
        Ok(DebugCheckpoint {
            state: self.state()?,
            calls: bus.call_stack.clone(),
            pcs: bus.pc_history.clone(),
            interrupt: bus.interrupt_taken,
            before_vector: bus.cpu.before_vector,
            brk_hijacked: bus.cpu.brk_hijacked,
            oam_dma: bus.cpu.oam_dma_timing,
            dma_activity: bus.cpu.dma_activity,
        })
    }

    /// Restore the debugger context only after the hardware state was
    /// accepted. Breakpoints, watches and bus configuration stay live.
    pub fn restore_debug_checkpoint(&mut self, point: &DebugCheckpoint) -> Result<(), String> {
        self.load_state(&point.state)?;
        let bus = self.deck.bus_mut();
        bus.call_stack.clone_from(&point.calls);
        bus.pc_history.clone_from(&point.pcs);
        bus.interrupt_taken = point.interrupt;
        bus.cpu.before_vector = point.before_vector;
        bus.cpu.brk_hijacked = point.brk_hijacked;
        bus.cpu.oam_dma_timing = point.oam_dma;
        bus.cpu.dma_activity = point.dma_activity;
        Ok(())
    }

    /// Active frames, innermost first, bounded by 128. Each record preserves
    /// bank identity even while that ROM page is switched out. The instruction
    /// count is the first reachable boundary after the push. A JSR followed
    /// by an immediate interrupt can share this boundary with its handler.
    pub fn call_frames(&self) -> Vec<CallInfo> {
        let Some(stack) = self.deck.call_stack() else {
            return Vec::new();
        };
        let prg_len = self.deck.bus().memory.region_ref(Src::PrgRom).len();
        let offset = |address: Option<u32>| {
            let off = (address? as usize).checked_sub(PAGE_SIZE)?;
            (off < prg_len).then_some(off)
        };
        stack
            .frames()
            .iter()
            .rev()
            .enumerate()
            .map(|(index, frame)| {
                let old = frame.origin;
                let call = matches!(frame.kind, FrameKind::Call);
                let addr = |index: u8| 0x0100 | u16::from(frame.sp.wrapping_add(index));
                let first = if call { 1 } else { 2 };
                let (lo, hi) = (addr(first), addr(first + 1));
                let ram = self.wram();
                let live = u16::from_le_bytes([ram[usize::from(lo)], ram[usize::from(hi)]])
                    .wrapping_add(u16::from(call));
                let saved_map = offset(old.return_offset);
                CallInfo {
                    index,
                    depth: stack.len() - index,
                    kind: match frame.kind {
                        FrameKind::Call => "Call",
                        FrameKind::Nmi => "Nmi",
                        FrameKind::Irq => "Irq",
                        FrameKind::Brk => "Brk",
                    },
                    caller: frame.caller,
                    caller_offset: offset(old.caller_offset),
                    entry: frame.entry,
                    entry_offset: offset(old.entry_offset),
                    entry_instruction: self
                        .instructions
                        .saturating_sub(stack.retired().saturating_sub(old.retired)),
                    sp: frame.sp,
                    stack_low: lo,
                    stack_high: hi,
                    return_pc: old.return_pc,
                    return_offset: saved_map,
                    current_return_pc: live,
                    current_return_offset: self.prg_offset(live),
                    return_changed: live != old.return_pc,
                    mapping_changed: saved_map != self.prg_offset(old.return_pc),
                    status: old.status,
                    current_status: old.status.map(|_| ram[usize::from(addr(1))]),
                    irq_hijacked: old.irq_hijacked,
                    hijacked: matches!(frame.kind, FrameKind::Nmi)
                        && old.status.is_some_and(|p| p & 0x10 != 0),
                }
            })
            .collect()
    }

    /// Observed JSR and interrupt depth, bounded by the 6502 stack page.
    /// A normal file restore starts a fresh observation history.
    pub fn call_depth(&self) -> usize {
        self.deck.call_stack().map_or(0, |s| s.frames().len())
    }
}

/// A side-effect-free expression, parsed once when a stop is edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition(Expr);

impl Condition {
    pub fn parse(text: &str) -> Result<Self, String> {
        parse(text).map(Self)
    }
    pub fn source(&self) -> &str {
        self.0.source()
    }
    pub fn test(&self, machine: &Machine) -> bool {
        self.0.eval(machine.deck.bus()) != 0
    }
}

/// Displayable watches, including disabled entries that incur no CPU checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watchpoint {
    pub start: u16,
    pub end: u16,
    pub access: String,
    pub condition: Option<String>,
    pub enabled: bool,
}

fn compile_watch(
    start: u16,
    end: u16,
    access: &str,
    condition: Option<&str>,
) -> Result<Breakpoint, String> {
    if start > end {
        return Err("watchpoint range is reversed".into());
    }
    let access = match access {
        "r" | "read" => Access::READ,
        "w" | "write" => Access::WRITE,
        "rw" | "readwrite" => Access::READ | Access::WRITE,
        _ => return Err("watch access must be read, write, or rw".into()),
    };
    Ok(Breakpoint {
        start,
        end,
        offset: None,
        access,
        breaks: true,
        condition: condition.map(parse).transpose()?,
    })
}

impl Machine {
    /// The last 128 executed instruction addresses, oldest first.
    pub fn history(&self) -> Value {
        json!(
            self.deck
                .pc_history()
                .map(|h| h.iter().collect::<Vec<_>>())
                .unwrap_or_default()
        )
    }

    /// Calls and interrupts observed since reset or the last state load.
    pub fn calls(&self) -> Value {
        let frames = self
            .deck
            .call_stack()
            .map(|s| s.frames())
            .unwrap_or_default();
        Value::Array(
            frames
                .iter()
                .map(|f| {
                    json!({
                        "caller":f.caller,"entry":f.entry,"sp":f.sp,"kind":format!("{:?}",f.kind)
                    })
                })
                .collect(),
        )
    }

    /// Mapper 4 or SL-5020B subtype, IRQ convention and explicit model limitations.
    /// Other boards have no MMC3 header profile.
    pub fn mmc3_board(&self) -> Option<Value> {
        let tetanes_core::mapper::Mapper::Txrom(board) = &self.deck.bus().mapper else {
            return None;
        };
        if self.mapper == 12 && board.sl5020b() {
            return Some(json!({
                "submapper":0,"model":"sl5020b","default_revision":"a",
                "overridden":false,"fixed_revision":true,"approximate":true,
                "outer_register":0x4132,"outer_mask":0xe100,"language_bit":1,
                "limitation":"Assumes language D0 high and D1-D7 open bus. Outer CHR cold zero and soft reset retention follow Mesen 2.1.1. No physical board validation."
            }));
        }
        if self.mapper != 4 {
            return None;
        }
        let (model, limitation) = match board.submapper_num {
            0 => ("mmc3", None),
            1 if self.deck.bus().memory.region_ref(Src::PrgRam).len() == 1024
                && self
                    .nvram
                    .as_ref()
                    .is_none_or(|n| n.prg == 0 || n.prg == 1024) =>
            {
                ("mmc6", None)
            }
            1 => (
                "mmc6",
                Some("MMC6 expects a 1 KiB PRG RAM or NVRAM declaration"),
            ),
            2 => ("mmc3_fixed_mirroring", None),
            3 => (
                "mc_acc",
                Some("MC-ACC SRAM and reload edge assumptions unverified"),
            ),
            4 => ("mmc3_nec", None),
            5 => ("t9552", Some("T9552 opcode scrambling is not modeled")),
            _ => (
                "unknown",
                Some("unknown mapper 4 variant uses the generic MMC3 model"),
            ),
        };
        let default = self.mmc3_default_revision();
        Some(json!({
                "submapper":board.submapper_num,"model":model,
                "default_revision":default,"overridden":self.mmc3_revision()!=default,
                "approximate":limitation.is_some(),"limitation":limitation
        }))
    }

    pub fn info(&self) -> Value {
        let bus = self.deck.bus();
        let ppu = &bus.ppu;
        let apu = &bus.apu;
        // Frame events and CPU-visible register writes advance the APU
        // immediately, but its mixer defers channel timers between events.
        // Advance only copies. A debugger peek must not split an audio block,
        // clear an IRQ, schedule a DMA or alter any saved bytes.
        let mut pulse1 = apu.pulse1.clone();
        let mut pulse2 = apu.pulse2.clone();
        let mut triangle = apu.triangle.clone();
        let mut noise = apu.noise.clone();
        let mut dmc = apu.dmc.clone();
        let block_cycle = apu.master_clock;
        pulse1.clock_to(block_cycle);
        pulse2.clock_to(block_cycle);
        triangle.clock_to(block_cycle);
        noise.clock_to(block_cycle);
        dmc.clock_to(block_cycle);
        let banks =
            [0x8000, 0xa000, 0xc000, 0xe000].map(|pc| self.prg_offset(pc).map(|o| o / 8192));
        let palette: Vec<_> = (0x3f00..0x3f20).map(|i| self.ppu_peek(i)).collect();
        let ppu_state = json!({
            "vblank":ppu.status_in_vblank,"nmi":ppu.ctrl_nmi_enabled,
            "write_inhibit":self.ppu_write_inhibit(),
            "rendering":ppu.mask_rendering_enabled,"sprite0_hit":ppu.status_spr_zero_hit,
            "sprite_overflow":ppu.status_spr_overflow,"oam_addr":ppu.oamaddr,
            "sprite_height":ppu.ctrl_spr_height,
            "bg_pattern":ppu.ctrl_bg_select,"sprite_pattern":ppu.ctrl_spr_select,
            "mask":ppu.mask_bits.bits(),"palette":palette,
            "v":ppu.scroll.v,"t":ppu.scroll.t,"fine_x":ppu.scroll.fine_x,
            "latch":ppu.scroll.write_latch,"mirroring":format!("{:?}",bus.mirroring()),
            "vblank_scanline":ppu.vblank_scanline,"prerender_scanline":ppu.prerender_scanline,
        });
        let mut info = json!({
            "cpu":self.cpu(),"instructions":self.instructions,
            "unstable_lxa_mask":self.lxa_mask, "unstable_xaa_mask":0xee,
            "pads":self.pads(), "interrupt":self.interrupt(),
            "region":format!("{:?}", self.deck.region()).to_lowercase(),
            "phase":self.phase(),"phase_period":self.phase_period(),"startup_origin":self.origin(),
            "nmi_polling":self.nmi_polling(),"mmc3_revision":self.mmc3_revision(),
            "ppu_warmup":self.ppu_warmup(),"pal_oam":self.pal_oam(),
            "pad_wiring":self.pad_wiring(),
            "mapper":self.mapper,"board":NesHeader::mapper_board(self.mapper),
            "mapping":self.mapper_info(),
            "rom_crc32":format!("{:08x}",self.rom_crc),
            "prg_banks_8k":banks, "prg_bytes":bus.memory.region_ref(Src::PrgRom).len(),
            "prg_ram_bytes":bus.memory.region_ref(Src::PrgRam).len(),
            "chr_bytes":bus.memory.region_ref(Src::Chr).len(),
            "battery":self.deck.cart_battery_backed().unwrap_or(false),
            "ppu":ppu_state,
            "apu":{
                "status":apu.peek_status(),"sample_rate":apu.sample_rate,
                "cpu_cycle":apu.cpu_cycle,"block_cycle":block_cycle,
                "pulse1":pulse1,"pulse2":pulse2,"triangle":triangle,
                "noise":noise,"dmc":dmc,
            }
        });
        // Checkpoints omit an idle stop countdown. Keep Probe's numeric
        // field available to scripts even when no stop is pending.
        info["apu"]["dmc"]["stop_delay"] = dmc.stop_delay.into();
        if let Some(board) = self.mmc3_board() {
            info["mmc3_board"] = board;
            info["mmc3_memory"] = self.mmc3_memory();
        }
        if let Some(layout) = &self.nvram {
            info["declared_nvram"] = json!({"prg_bytes":layout.prg,"chr_bytes":layout.chr});
        }
        info
    }

    fn listing_line(&self, pc: &mut u16) -> Disasm {
        let mut line = self.deck.bus().disassemble(pc);
        // The CPU fetches a padding byte during BRK and pushes PC+2.
        // FORGE-ISA encodes BRK as a one-byte implied instruction, so a
        // linear listing must not consume the following byte as an operand.
        if line.instr.opcode == 0 {
            line.instr.addr_mode = AddrMode::IMP;
            line.operand.clear();
            *pc = line.addr.wrapping_add(1);
        }
        line
    }

    /// Disassemble from current CPU address space without altering state.
    pub fn disasm(&self, mut pc: u16, count: u16) -> Value {
        let mut rows = Vec::new();
        for _ in 0..count.min(4096) {
            let offset = self.prg_offset(pc);
            let line = self.listing_line(&mut pc);
            rows.push(
                json!({"pc":line.addr, "offset":offset, "opcode":line.instr.opcode,
                "bytes":line.operands(), "text":line.to_string(), "length":line.len(),
                "effective":line.effective, "base_cycles":line.instr.cycles}),
            );
        }
        Value::Array(rows)
    }

    /// Capture the state immediately before each instruction and its elapsed
    /// cost. Interrupt entry and DMA may be included in that elapsed time.
    pub fn trace(&mut self, count: u32) -> Result<Value, String> {
        if count > 65_536 {
            return Err("trace exceeds 65536 instructions, request smaller pages".into());
        }
        let mut rows = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let before = self.cpu();
            let mut pc = before.pc;
            let offset = self.prg_offset(pc);
            let line = self.listing_line(&mut pc);
            self.step()?;
            rows.push(json!({"cpu":before,"pc":before.pc,"offset":offset,
                "opcode":line.instr.opcode,"text":line.to_string(),"interrupt":self.interrupt(),
                "cycles":self.cycles - before.cycles,"next_pc":self.deck.bus().cpu.pc}));
        }
        Ok(Value::Array(rows))
    }

    pub fn evaluate(&self, condition: &str) -> Result<i32, String> {
        Ok(parse(condition)?.eval(self.deck.bus()))
    }

    /// Append a data watch. The first matching read or write stops at the end
    /// of its instruction when the driver checks hit(). DMA, fetches and
    /// internal dummy reads are outside the core's logical watchpoint API.
    pub fn watch(
        &mut self,
        start: u16,
        end: u16,
        access: &str,
        condition: Option<&str>,
    ) -> Result<(), String> {
        if self.watch_specs.len() >= Breakpoints::MAX {
            return Err("at most 64 data watchpoints are supported".into());
        }
        // Validate the borrowed strings before copying retained settings.
        let compiled = compile_watch(start, end, access, condition)?;
        let watch = Watchpoint {
            start,
            end,
            access: access.into(),
            enabled: true,
            condition: condition.map(str::to_owned),
        };
        self.watches.push(compiled);
        self.watch_specs.push(watch);
        self.deck.set_breakpoints(self.watches.iter().cloned());
        Ok(())
    }

    pub fn watchpoints(&self) -> &[Watchpoint] {
        &self.watch_specs
    }

    /// Replace watches atomically. Any invalid entry leaves the previous
    /// watchpoints, including a pending hit, intact.
    pub fn set_watchpoints(&mut self, specs: &[Watchpoint]) -> Result<(), String> {
        if specs.len() > Breakpoints::MAX {
            return Err("at most 64 data watchpoints are supported".into());
        }
        let mut active = Vec::with_capacity(specs.len());
        for spec in specs {
            let compiled = compile_watch(
                spec.start,
                spec.end,
                &spec.access,
                spec.condition.as_deref(),
            )?;
            if spec.enabled {
                active.push(compiled);
            }
        }
        self.deck.set_breakpoints(active.iter().cloned());
        self.deck.take_access_hit();
        self.watches = active;
        self.watch_specs = specs.to_vec();
        Ok(())
    }

    pub fn clear_watches(&mut self) {
        self.watches.clear();
        self.watch_specs.clear();
        self.deck.set_breakpoints([]);
        self.deck.take_access_hit();
    }

    pub fn hit(&mut self) -> Option<Value> {
        self.deck.take_access_hit().map(|hit| {
            json!({
                "pc":hit.pc,"addr":hit.addr,"value":hit.value,
                "access":if hit.access == Access::WRITE {"write"} else {"read"}
            })
        })
    }

    pub fn run_to_pc(&mut self, pc: u16, max_cycles: u64) -> Result<bool, String> {
        let start = self.cycles;
        while self.deck.bus().cpu.pc != pc {
            if self.cycles - start >= max_cycles {
                return Ok(false);
            }
            self.step()?;
        }
        Ok(true)
    }

    pub fn run_to_scanline(&mut self, scanline: u16, max_cycles: u64) -> Result<bool, String> {
        if scanline > self.deck.bus().ppu.prerender_scanline {
            return Err("scanline is outside the active video region".into());
        }
        let start = self.cycles;
        while self.deck.bus().ppu.scanline != scanline {
            if self.cycles - start >= max_cycles {
                return Ok(false);
            }
            self.step()?;
        }
        Ok(true)
    }
}

fn parse(src: &str) -> Result<Expr, String> {
    if src.len() > 1024 {
        return Err("condition exceeds 1024 bytes".into());
    }
    Expr::parse(src).map_err(|err| err.to_string())
}
