//! Exact NTSC time remaining in the 20-line interval, measured in PPU
//! dots. A video timestamp is the end of its bus cycle. In particular an
//! OAM write can be later than every direct CPU access to a PPU port.
use super::{Active, ENTRY, Nmi};
use crate::NTSC_VBLANK_DOTS;
use serde::Serialize;
use serde_json::{Value, json};

const DOTS: i64 = NTSC_VBLANK_DOTS as i64;
const LINE: i64 = 341;

#[derive(Serialize, Clone, Copy)]
pub(super) struct NtscWindow {
    pub(super) entry_delay_dots: i64,
    pub(super) entry_in_vblank: bool,
    pub(super) rti_slack_dots: Option<i64>,
    pub(super) last_video_cycle: Option<u64>,
    pub(super) video_slack_dots: Option<i64>,
    pub(super) dma_halt_cycles: u64,
    pub(super) extra_dma_cycles: u64,
    pub(super) dmc_reads: u64,
    pub(super) nested: bool,
    pub(super) irq_count: u64,
}

impl NtscWindow {
    pub(super) fn measure(event: &Active, cycles: u64) -> Self {
        // The core reports the end of the 7-cycle vector. A stall during
        // entry is included in this latency, never in both terms.
        let s = event.state;
        let delay = (i64::from(s.scanline) - 241) * LINE + i64::from(s.dot) - 1 - 3 * ENTRY as i64;
        let start = s.cycles - ENTRY;
        let last = event
            .last_sprite_cycle
            .max(event.last_write.map(|w| w.cycles))
            .map(|stamp| stamp - start);
        let inside = (0..DOTS).contains(&delay);
        let slack = |duration: u64| inside.then_some(DOTS - delay - 3 * duration as i64);
        Self {
            entry_delay_dots: delay,
            entry_in_vblank: inside,
            rti_slack_dots: slack(cycles),
            last_video_cycle: last,
            video_slack_dots: last.and_then(slack),
            dma_halt_cycles: event.halt_cycles,
            extra_dma_cycles: event.extra_dma_cycles,
            dmc_reads: event.samples,
            nested: event.child_cycles != 0,
            irq_count: event.irq_count,
        }
    }
}

pub(super) fn summary(nmis: &[Nmi], incomplete: usize) -> Value {
    let timing = || nmis.iter().filter_map(|r| r.ntsc);
    let min_rti = timing().filter_map(|t| t.rti_slack_dots).min();
    let min_video = timing().filter_map(|t| t.video_slack_dots).min();
    let outside = timing().filter(|t| !t.entry_in_vblank).count();
    let interrupted = nmis
        .iter()
        .filter(|r| {
            r.brk_hijacked
                || r.irq_hijacked
                || r.depth != 0
                || r.ntsc.is_some_and(|t| t.nested || t.irq_count != 0)
        })
        .count();
    let rti_misses = timing()
        .filter(|t| t.rti_slack_dots.is_some_and(|d| d <= 0))
        .count();
    let video_misses = timing()
        .filter(|t| t.video_slack_dots.is_some_and(|d| d <= 0))
        .count();
    let worst = |video: bool| {
        nmis.iter()
            .filter_map(|r| {
                let t = r.ntsc?;
                let slack = if video {
                    t.video_slack_dots?
                } else {
                    t.rti_slack_dots?
                };
                Some((slack, r.frame, r.start))
            })
            .min()
            .map(|(dots, frame, start)| json!({"frame":frame,"start":start,"slack_dots":dots}))
    };
    json!({
        "schema":"forge.ntsc-vblank/1",
        "window_dots":DOTS,
        "completed":nmis.len(),
        "incomplete":incomplete,
        "outside_vblank":outside,
        "interrupt_conflicts":interrupted,
        "rti_misses":rti_misses,
        "video_misses":video_misses,
        "max_entry_delay_dots":timing().filter(|t|t.entry_in_vblank).map(|t|t.entry_delay_dots).max(),
        "min_rti_slack_dots":min_rti,
        "min_video_slack_dots":min_video,
        "worst_return":worst(false),
        "worst_video":worst(true),
        "max_extra_dma_cycles":timing().map(|t|t.extra_dma_cycles).max(),
        "dmc_reads":timing().map(|t|t.dmc_reads).sum::<u64>(),
        "oam_dmc_reads":nmis.iter().map(|t|u64::from(t.oam_dmc_reads)).sum::<u64>(),
        "passed": !nmis.is_empty() && incomplete == 0 && outside == 0 && interrupted == 0
            && rti_misses == 0 && video_misses == 0,
    })
}
