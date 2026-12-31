//! Cycle accounting shared by the graphical and the headless Probe.
//! Observations are taken between retired opcodes, separating each vector.
use crate::navigation::Site;
use forge_emulator::{CpuState, Machine};
use std::collections::{HashMap, VecDeque};

pub(crate) const HISTORY: usize = 148;
#[derive(Default)]
pub(crate) struct Timing {
    pub(crate) costs: HashMap<Site, (u64, u64)>,
    pub(crate) completed: u64,
    history_capacity: Option<usize>,
    last_frame: Option<u64>,
    pub(crate) frame_cycles: u64,
    pending: Vec<Active>,
    pub(crate) services: VecDeque<Service>,
    pub(crate) max_nmi: u64,
    pub(crate) min_sp: Option<u8>,
    pub(crate) offset: Option<usize>,
}

struct Active {
    site: Site,
    start: u64,
    sp: u8,
    frame: u64,
    entry_at: u64,
    child_cycles: u64,
    dma: u64,
    reads: u32,
    hijack: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Service {
    pub(crate) site: Site,
    pub(crate) entry_at: u64,
    pub(crate) exit_at: u64,
    pub(crate) frame: u64,
    pub(crate) start: u64,
    pub(crate) cycles: u64,
    pub(crate) exclusive: u64,
    pub(crate) depth: usize,
    pub(crate) dma: u64,
    pub(crate) reads: u32,
    pub(crate) line: u16,
    pub(crate) dot: u16,
    pub(crate) late: bool,
    pub(crate) hijack: bool,
}

impl Timing {
    pub(crate) fn for_replay(capacity: usize) -> Self {
        Self {
            history_capacity: Some(capacity.max(1)),
            ..Default::default()
        }
    }
    pub(crate) fn in_nmi(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) fn last_cycles(&self) -> u64 {
        self.services.back().map_or(0, |row| row.cycles)
    }
    pub(crate) fn last_late(&self) -> bool {
        self.services.back().is_some_and(|row| row.late)
    }

    pub(crate) fn count(
        &mut self,
        m: &Machine,
        before: CpuState,
        site: Site,
        rti: bool,
    ) -> Result<(), String> {
        let after = m.cpu();
        let interrupt = m.interrupt();
        let observed = (self.in_nmi() || interrupt.is_some()).then(|| m.step_timing());
        let end = observed.map_or(after.cycles, |s| s.end);
        if self.history_capacity.is_none()
            && (self.costs.len() < 65_536 || self.costs.contains_key(&site))
        {
            let cost = self.costs.entry(site).or_default();
            cost.0 += end - before.cycles;
            cost.1 += 1;
        }
        if before.frame != after.frame {
            self.frame_cycles = self.last_frame.map_or(0, |last| after.cycles - last);
            self.last_frame = Some(after.cycles);
        }
        self.min_sp = Some(self.min_sp.unwrap_or(after.sp).min(after.sp));
        let Some(step) = observed else { return Ok(()) };
        if let Some(t) = self.pending.last_mut() {
            t.dma += step.oam_dma_cycles;
            t.reads = t.reads.saturating_add(u32::from(step.oam_dmc_reads));
        }
        // An IRQ or BRK inside an NMI can return to the handler. Match
        // this RTI by its pre-pop SP before starting any new interrupt.
        if rti && self.pending.last().is_some_and(|t| t.sp == before.sp) {
            let t = self.pending.pop().unwrap();
            let cycles = end - t.start;
            if let Some(outer) = self.pending.last_mut() {
                outer.child_cycles += cycles;
            }
            self.completed += 1;
            if self.services.len() == self.history_capacity.unwrap_or(HISTORY) {
                self.services.pop_front();
            }
            self.services.push_back(Service {
                site: t.site,
                entry_at: t.entry_at,
                exit_at: m.instructions(),
                frame: t.frame,
                start: t.start,
                cycles,
                exclusive: cycles - t.child_cycles,
                depth: self.pending.len(),
                dma: t.dma,
                reads: t.reads,
                line: step.scanline,
                dot: step.dot,
                late: t.frame != step.frame || !step.in_vblank,
                hijack: t.hijack,
            });
            self.max_nmi = self.max_nmi.max(cycles);
        }
        if interrupt == Some("nmi") {
            // Three stack bytes per entry. A further NMI would overwrite
            // an earlier interrupt frame, so its pairing is ambiguous.
            if self.pending.len() >= 85 {
                self.pending.clear();
                return Err("NMI nesting exceeded the stack. Discarded unmatched entries.".into());
            }
            self.start(m, end, step.brk_hijacked);
        }
        Ok(())
    }

    pub(crate) fn start(&mut self, m: &Machine, start: u64, hijack: bool) {
        let entry = m.cpu();
        self.pending.push(Active {
            site: Site::here(m),
            start,
            sp: entry.sp,
            frame: entry.frame,
            entry_at: m.instructions(),
            child_cycles: 0,
            dma: 0,
            reads: 0,
            hijack,
        });
    }
}
