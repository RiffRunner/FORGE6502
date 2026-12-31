//! Reverse execution keeps a bounded set of instruction-boundary saves.
//! A movie may change the controllers several times in one video frame.
//! Reapply those exact changes while seeking within a checkpoint interval.
use super::*;

const SAVES: usize = 64;
const BYTES: usize = 16 * 1024 * 1024;
const ENTRIES: usize = 65_536;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Rewind {
    Instructions(u64),
    Source,
    Frame,
}

#[derive(Clone)]
pub(super) struct Checkpoint {
    pub(super) count: u64,
    pub(super) data: forge_emulator::DebugCheckpoint,
    frame: u64,
    pub(super) path: SourcePath,
    inputs: Vec<(u64, [u8; 2])>,
}
impl Checkpoint {
    fn retained_bytes(&self) -> usize {
        self.data.retained_bytes() + self.path.retained_bytes()
    }
    pub(super) fn now(m: &Machine, path: &SourcePath) -> Result<Self, String> {
        Ok(Self {
            count: m.instructions(),
            frame: m.cpu().frame,
            data: m.debug_checkpoint()?,
            path: path.clone(),
            inputs: Vec::new(),
        })
    }
}

/// Stored before an observed mapped instruction. A complete ring adds
/// at most two MiB, without retaining source strings or complete frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Visit {
    pub(super) count: u64,
    pub(super) cycles: u64,
    pub(super) frame: u64,
    offset: u32,
    pc: u16,
    pub(super) depth: u16,
}
impl Visit {
    pub(super) fn site(self) -> Site {
        Site {
            pc: self.pc,
            offset: Some(self.offset as usize),
        }
    }
}

#[derive(Default)]
pub(super) struct TimeTravel {
    pub(super) past: VecDeque<Checkpoint>,
    pub(super) saved: Option<(Checkpoint, Snapshot)>,
    bytes: usize,
    statements: VecDeque<Visit>,
}
impl TimeTravel {
    pub(super) fn clear(&mut self) {
        self.past.clear();
        self.statements.clear();
        self.bytes = 0;
    }
    pub(super) fn remember(&mut self, m: &Machine, path: &SourcePath) -> Result<(), String> {
        let cp = Checkpoint::now(m, path)?;
        if let Some(old) = self.past.pop_back_if(|p| p.count == cp.count) {
            self.bytes -= old.retained_bytes();
        }
        self.bytes += cp.retained_bytes();
        self.past.push_back(cp);
        while self.past.len() > SAVES || self.bytes > BYTES {
            self.bytes -= self.past.pop_front().unwrap().retained_bytes();
        }
        let floor = self.past.front().map_or(u64::MAX, |p| p.count);
        while self
            .statements
            .pop_front_if(|step| step.count < floor)
            .is_some()
        {}
        Ok(())
    }

    pub(super) fn statement(&mut self, count: u64, before: CpuState, site: Site, depth: usize) {
        // Only mapped PRG addresses are indexed. Supported cartridge sizes
        // fit well within 32 bits, observed call depth in one stack page.
        let Some(offset) = site.offset.and_then(|v| u32::try_from(v).ok()) else {
            return;
        };
        if self.statements.back().is_none_or(|last| last.count < count) {
            if self.statements.len() >= ENTRIES {
                self.statements.pop_front();
            }
            self.statements.push_back(Visit {
                count,
                cycles: before.cycles,
                frame: before.frame,
                offset,
                pc: before.pc,
                depth: depth as u16,
            });
        }
    }

    pub(super) fn visits(&self) -> usize {
        self.statements.len()
    }
    pub(super) fn visit(&self, index: usize) -> Option<Visit> {
        let i = self.statements.len().checked_sub(index)?.checked_sub(1)?;
        self.statements.get(i).copied()
    }

    pub(super) fn movie_input(&mut self, m: &Machine) {
        // The total number across the timeline is bounded by MOVIE_LIMIT.
        // Starting another replay discards the previous timeline.
        if let Some(cp) = self.past.back_mut() {
            cp.inputs.push((m.instructions(), m.pads()));
        }
    }

    fn target(&self, m: &Machine, by: Rewind) -> Result<u64, String> {
        let n = m.instructions();
        match by {
            Rewind::Instructions(0) => Err("Reverse count must be positive".into()),
            Rewind::Instructions(count) => n
                .checked_sub(count)
                .ok_or_else(|| "Cannot reverse before reset".into()),
            Rewind::Source => self
                .statements
                .iter()
                .rev()
                .find(|step| step.count < n)
                .map(|step| step.count)
                .ok_or_else(|| "No previous mapped source statement in retained history".into()),
            Rewind::Frame => {
                let frame = m
                    .cpu()
                    .frame
                    .checked_sub(1)
                    .ok_or("Already at the first frame")?;
                self.past
                    .iter()
                    .find(|p| p.frame == frame)
                    .map(|p| p.count)
                    .ok_or_else(|| "No previous frame retained".into())
            }
        }
    }

    fn seek(&mut self, m: &mut Machine, by: Rewind) -> Result<SourcePath, String> {
        let target = self.target(m, by)?;
        let index = self
            .past
            .iter()
            .rposition(|p| p.count <= target)
            .ok_or("No older checkpoint. Rewind is limited to retained history.")?;
        let cp = &self.past[index];
        let mut path = cp.path.clone();
        m.restore_debug_checkpoint(&cp.data)?;
        let mut inputs = cp.inputs.iter().peekable();
        loop {
            while let Some(&(_, pads)) = inputs.next_if(|(at, _)| *at == m.instructions()) {
                m.pad(0, pads[0]);
                m.pad(1, pads[1]);
            }
            if m.instructions() >= target {
                break;
            }
            let site = Site::here(m);
            m.step()?;
            path.retired(m, site);
        }
        // Watches and bus capture remain enabled. Replayed transfers are
        // observable in the bus pane but cannot pause the next live step.
        m.hit();
        m.bus_hit();
        while self.past.len() > index + 1 {
            self.bytes -= self.past.pop_back().unwrap().retained_bytes();
        }
        self.past[index].inputs.retain(|(at, _)| *at <= target);
        while self
            .statements
            .pop_back_if(|step| step.count >= target)
            .is_some()
        {}
        Ok(path)
    }
}

impl Probe {
    pub(super) fn reverse(&mut self, m: &mut Machine, by: Rewind) -> Result<(), String> {
        let before = m.instructions();
        self.path = self.timeline.seek(m, by)?;
        if matches!(self.page, SOURCE_PAGE | HISTORY_PAGE) {
            self.select_pane(0);
        }
        self.stopped_break = None;
        self.bus_offset = 0;
        self.bus_stop = None;
        self.movie = None;
        self.timing = Timing::default();
        let delta = before - m.instructions();
        let where_at = self.listing.location(Site::here(m)).map_or_else(
            || format!("PC {:04X}", m.cpu().pc),
            |pos| self.listing.line_name(pos),
        );
        self.pause(format!(
            "Reversed {delta} op(s) to {where_at}. Timing counters restarted."
        ));
        Ok(())
    }
}
