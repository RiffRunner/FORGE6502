//! PRG-aware source lookup and replay of active calls and interrupt frames.
use super::*;

pub(super) struct Checkpoint {
    pub data: forge_emulator::DebugCheckpoint,
    pub at: u64,
    pub replayable: bool,
}
pub(super) struct ReplayWindow {
    pub start: u64,
    pub boundary: &'static str,
}
impl Probe {
    pub(super) fn replay_window(&self, budget: u64) -> ReplayWindow {
        let now = self.m.instructions();
        let mut start = now;
        let mut boundary = "retention";
        for point in self.checkpoints.iter().rev() {
            if !point.replayable {
                boundary = "state_change";
                break;
            }
            if point.at > now || now - point.at > budget {
                boundary = "budget";
                break;
            }
            start = point.at;
        }
        if start == 0 && boundary != "state_change" {
            boundary = "start";
        }
        ReplayWindow { start, boundary }
    }
    pub(super) fn past_machine(&self, target: u64, budget: u64) -> R<Machine> {
        let point = self
            .checkpoints
            .iter()
            .rev()
            .take_while(|c| c.replayable)
            .find(|c| c.at <= target)
            .ok_or("no prior execution checkpoint")?;
        if target - point.at > budget {
            return Err("replay budget exhausted".into());
        }
        let mut m = runtime::power_on(&self.game.rom, &self.startup)?;
        m.restore_debug_checkpoint(&point.data)?;
        while m.instructions() < target {
            m.step()?;
        }
        Ok(m)
    }
    pub(super) fn check_replay(&self, m: &Machine) -> R<()> {
        if m.cpu() != self.m.cpu() || navigation::Site::here(m) != navigation::Site::here(&self.m) {
            return Err("replay diverged, machine left unchanged".into());
        }
        Ok(())
    }
    pub(super) fn call_frames(&self, v: &Value) -> R<Value> {
        let location = |offset: Option<usize>| self.listing.get(&offset?.checked_add(16)?);
        let mut rows = Vec::new();
        for frame in self.m.call_frames() {
            let mut data = json!(frame);
            data["caller_location"] = json!(location(frame.caller_offset));
            data["entry_location"] = json!(location(frame.entry_offset));
            data["return_location"] = json!(location(frame.return_offset));
            data["current_return_location"] = json!(location(frame.current_return_offset));
            rows.push(data);
        }
        page(v, rows)
    }

    pub(super) fn rewind(&mut self, v: &Value, by_frame: bool) -> R<()> {
        let now = self.m.instructions();
        let target = if by_frame {
            let index = count(v, "index", 0, 127)?;
            self.m
                .call_frames()
                .get(index)
                .ok_or("no such active call frame")?
                .entry_instruction
        } else {
            let amount = count(v, "count", 1, 1_000_000)? as u64;
            now.checked_sub(amount)
                .ok_or("cannot step before startup")?
        };
        let budget = count(v, "budget", 10_000_000, 100_000_000)? as u64;
        self.rewind_to(target, by_frame, budget)
    }

    pub(super) fn rewind_to(&mut self, target: u64, multi: bool, budget: u64) -> R<()> {
        if target == self.m.instructions() {
            return Ok(());
        }
        let mut candidates = self.checkpoints.iter().enumerate().rev();
        let (index, point) = loop {
            let (index, point) = candidates.next().ok_or("no earlier checkpoint")?;
            if !point.replayable {
                return Err("command changed state or input, use reverse first".into());
            }
            if point.at <= target {
                break (index, point);
            }
            if !multi {
                return Err("cannot step beyond this checkpoint, use reverse".into());
            }
        };
        if target - point.at > budget {
            return Err("reverse replay instruction budget exhausted".into());
        }

        // Run on a throwaway machine so watches, tracing and failed replays
        // cannot change the current session before a complete reconstruction.
        if point.at == target {
            self.m.restore_debug_checkpoint(&point.data)?;
        } else {
            let m = self.past_machine(target, budget)?;
            self.m.restore_debug_checkpoint(&m.debug_checkpoint()?)?;
        }
        self.checkpoints
            .truncate(index + usize::from(point.at < target));
        Ok(())
    }
}
