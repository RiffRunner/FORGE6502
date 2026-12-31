//! NTSC profile contracts and independent cold-boot phase runs.
//! All deadlines are exclusive. Keep the entry latency in dots so a
//! fractional CPU cycle cannot disappear when checking a reserve.
use super::*;

const PERIOD: u8 = 12;
const WINDOW: u64 = forge_emulator::NTSC_VBLANK_DOTS;

struct Contract {
    pc: u16,
    reserve: u64,
    upper: u64,
}

fn contract(map: &Value) -> R<Option<Contract>> {
    let Some(c) = map.get("ntsc_vblank") else {
        return Ok(None);
    };
    let invalid = "E0210 invalid NTSC VBlank contract in debug information";
    let get = |k: &str| c[k].as_u64().ok_or(invalid);
    let pc = u16::try_from(get("pc")?).map_err(|_| invalid)?;
    let reserve = get("reserve_cycles")?;
    let upper = get("service_upper_cycles")?;
    if get("window_dots")? != WINDOW
        || upper == 0
        || upper > (WINDOW - 1) / 3
        || reserve > (WINDOW - 1) / 3 - upper
    {
        return Err(invalid.into());
    }
    Ok(Some(Contract { pc, reserve, upper }))
}

pub(crate) fn require_ntsc(m: &Machine) -> R<()> {
    if m.phase_period() != PERIOD {
        return Err("E0210 VBlank deadline checks require NTSC timing".into());
    }
    Ok(())
}

fn conflict(row: &Value) -> bool {
    row["brk_hijacked"] == true
        || row["irq_hijacked"] == true
        || row["depth"] != 0
        || row["ntsc"]["nested"] == true
        || row["ntsc"]["irq_count"] != 0
}

fn example(row: &Value, reason: &str, phase: &Value) -> Value {
    let mut failed = json!({"reason":reason,"phase":phase});
    for key in [
        "frame",
        "start",
        "pc",
        "cycles",
        "brk_hijacked",
        "irq_hijacked",
        "depth",
        "oam_dmc_reads",
    ] {
        if let Some(val) = row.get(key) {
            failed[key] = val.clone();
        }
    }
    if let Some(fields) = row["ntsc"].as_object() {
        for (k, val) in fields {
            failed[k] = val.clone();
        }
    }
    failed
}

/// Inspect each completed service in start order before pagination. A
/// missing video write has no deadline of its own. RTI is always required.
pub(crate) fn assess(p: &mut Value, map: &Value, strict: bool, minimum: u64) -> R<()> {
    if p.get("ntsc_vblank").is_none() {
        if strict {
            return Err("E0210 VBlank deadline checks require NTSC timing".into());
        }
        return Ok(());
    }
    let cap = contract(map)?;
    let mut first = None;
    let mut peak = None;
    let mut overruns = 0u64;
    let mut wrong_handler = 0u64;
    let mut bound_misses = 0u64;
    let mut slack_misses = 0u64;
    let mut conflicts = 0u64;
    let mut minimum_reserve = None;
    let rows = p["nmis"].as_array().ok_or("missing NTSC event records")?;
    let min = minimum.clamp(1, WINDOW + 1) as i64;
    for row in rows {
        let t = &row["ntsc"];
        let valid = t["entry_in_vblank"] == true;
        let delay = t["entry_delay_dots"].as_u64();
        let extra = t["extra_dma_cycles"].as_u64().ok_or("missing DMA sample")?;
        let used = delay.filter(|_| valid).map(|d| d + 3 * extra);
        peak = peak.max(used);
        let budget = cap.as_ref().map(|v| v.reserve * 3);
        let excess = matches!((used,budget), (Some(n),Some(b)) if n>b);
        if let (Some(n), Some(b)) = (used, budget) {
            let margin = b as i64 - n as i64;
            minimum_reserve = Some(minimum_reserve.map_or(margin, |old: i64| old.min(margin)));
        }
        let wrong = cap.as_ref().is_some_and(|v| row["pc"] != v.pc);
        let high = cap.as_ref().is_some_and(|v| {
            row["cycles"]
                .as_u64()
                .is_none_or(|cycles| cycles.checked_sub(extra).is_none_or(|n| n > v.upper))
        });
        let interrupted = conflict(row);
        let rti = t["rti_slack_dots"].as_i64();
        let video = t["video_slack_dots"].as_i64();
        let short = valid && (rti.is_none_or(|n| n < min) || video.is_some_and(|n| n < min));
        overruns += u64::from(excess);
        wrong_handler += u64::from(wrong);
        bound_misses += u64::from(high);
        slack_misses += u64::from(short);
        conflicts += u64::from(interrupted);
        if first.is_some() {
            continue;
        }
        let reason = if !valid {
            "outside_vblank"
        } else if interrupted {
            "interrupt_conflict"
        } else if wrong {
            "handler_mismatch"
        } else if video.is_some_and(|n| n <= 0) || row["ppu_overrun"] == true {
            "late_video"
        } else if rti.is_none_or(|n| n <= 0) || row["overrun"] == true {
            "late_rti"
        } else if excess {
            "reserve_exceeded"
        } else if high {
            "service_bound_exceeded"
        } else if short {
            "insufficient_slack"
        } else {
            continue;
        };
        let mut bad = example(row, reason, &p["phase"]);
        bad["reserve_dots"] = json!(budget);
        bad["reserve_used_dots"] = json!(used);
        bad["required_slack_dots"] = json!(min);
        first = Some(bad);
    }
    let s = &p["ntsc_vblank"];
    let fallback = if s["incomplete"] != 0 {
        Some("incomplete_nmi")
    } else if rows.is_empty() {
        Some("no_nmi")
    } else if s["passed"] != true || s["completed"] != rows.len() {
        Some("invalid_measurement")
    } else {
        None
    };
    if let Some(reason) = fallback {
        first.get_or_insert_with(|| {
            json!({
                "phase":p["phase"],"reason":reason,"incomplete":s["incomplete"],
                "end_frame":p["end"]["frame"],"end_cycle":p["end"]["cycles"],"end_pc":p["end"]["pc"]
            })
        });
    }
    let passed = first.is_none();
    let s = &mut p["ntsc_vblank"];
    s["reserve_cycles"] = json!(cap.as_ref().map(|v| v.reserve));
    s["service_upper_cycles"] = json!(cap.as_ref().map(|v| v.upper));
    s["max_reserve_used_dots"] = json!(peak);
    s["min_reserve_slack_dots"] = json!(minimum_reserve);
    s["reserve_misses"] = json!(overruns);
    s["handler_mismatches"] = json!(wrong_handler);
    s["service_bound_misses"] = json!(bound_misses);
    s["interrupt_conflicts"] = json!(conflicts);
    s["required_slack_dots"] = json!(min);
    s["slack_misses"] = json!(slack_misses);
    s["first_failure"] = json!(first);
    s["passed"] = json!(passed);
    if strict {
        p["passed"] = json!(passed);
        p["counterexample"] = json!(first);
    }
    Ok(())
}

fn aggregate(rows: &[Value]) -> Value {
    let summaries = || rows.iter().map(|r| &r["ntsc_vblank"]);
    let mut total = json!({
        "schema":"forge.ntsc-vblank/1","window_dots":WINDOW,
        "reserve_cycles":rows[0]["ntsc_vblank"]["reserve_cycles"],
        "service_upper_cycles":rows[0]["ntsc_vblank"]["service_upper_cycles"],
        "required_slack_dots":1,
        "passed":rows.iter().all(|r|r["passed"]==true),
        "failed_phases":rows.iter().filter(|r|r["passed"]!=true).count(),
        "first_failure":summaries().find_map(|s|s["first_failure"].as_object()),
    });
    for key in [
        "completed",
        "incomplete",
        "outside_vblank",
        "interrupt_conflicts",
        "rti_misses",
        "video_misses",
        "reserve_misses",
        "service_bound_misses",
        "handler_mismatches",
        "slack_misses",
        "dmc_reads",
        "oam_dmc_reads",
    ] {
        total[key] = json!(summaries().filter_map(|s| s[key].as_u64()).sum::<u64>());
    }
    for key in [
        "min_rti_slack_dots",
        "min_video_slack_dots",
        "min_reserve_slack_dots",
    ] {
        total[key] = json!(summaries().filter_map(|s| s[key].as_i64()).min());
    }
    for key in [
        "max_reserve_used_dots",
        "max_entry_delay_dots",
        "max_extra_dma_cycles",
    ] {
        total[key] = json!(summaries().filter_map(|s| s[key].as_u64()).max());
    }
    for key in ["worst_video", "worst_return"] {
        let worst = rows
            .iter()
            .filter_map(|row| {
                let sample = &row["ntsc_vblank"][key];
                Some((sample["slack_dots"].as_i64()?, &row["phase"], sample))
            })
            .min_by_key(|(dots, _, _)| *dots);
        if let Some((_, phase, sample)) = worst {
            total[key] = sample.clone();
            total[key]["phase"] = phase.clone();
        } else {
            total[key] = Value::Null;
        }
    }
    total
}

/// Retain one fixed-size record per phase. Release each full profile
/// before constructing the next machine. A failed run is still a result.
pub(super) fn sweep(game: &Game, args: &Args, frames: u32) -> R<Value> {
    for flag in [
        "collect-branches",
        "nmi-costs",
        "markers",
        "html",
        "screenshot",
        "save-state",
        "load-state",
        "sram",
        "record-av",
        "verify-av",
    ] {
        if args.has(flag) {
            return Err(format!("E0210 --{flag} needs a single numeric phase").into());
        }
    }
    let inputs = replay_inputs(args)?;
    let proof = contract(&game.map)?;
    let mut settings = args.clone();
    let mut out = json!({"schema":"forge.ntsc-phases/1","frames_per_phase":frames,
        "rom_crc32":format!("{:08x}",crc32fast::hash(&game.rom))});
    let mut rows = Vec::with_capacity(usize::from(PERIOD));
    for phase in 0..PERIOD {
        settings.flags.insert("phase".into(), phase.to_string());
        let mut m = prepare(game, &settings)?;
        require_ntsc(&m)?;
        if phase == 0 {
            tag_timing(&mut out, &m);
            out["phase"] = json!("all");
        }
        let row = match m.profile_replay(frames, &[], &inputs) {
            Ok(mut p) => {
                p["phase"] = json!(phase);
                assess(&mut p, &game.map, false, 1)?;
                json!({"phase":phase,"nmi":p["nmi"],"ntsc_vblank":p["ntsc_vblank"],
                       "passed":p["ntsc_vblank"]["passed"],"total_cycles":p["total_cycles"],
                       "dmc_reads":p["dmc_reads"],"extra_dma_cycles":p["extra_dma_cycles"]})
            }
            Err(e) => {
                let message = e.chars().take(240).collect::<String>();
                json!({"phase":phase,"passed":false,"ntsc_vblank":{
                    "reserve_cycles":proof.as_ref().map(|c| c.reserve),
                    "service_upper_cycles":proof.as_ref().map(|c| c.upper),
                    "passed":false,"first_failure":{"phase":phase,"reason":"execution_error",
                    "end_frame":m.cpu().frame,"end_cycle":m.cpu().cycles,"end_pc":m.cpu().pc,
                    "message":message}
                }})
            }
        };
        rows.push(row);
    }
    let summary = aggregate(&rows);
    out["counterexample"] = summary["first_failure"].clone();
    if args.has("strict") {
        out["passed"] = summary["passed"].clone();
    }
    out["ntsc_vblank"] = summary;
    out["phases"] = Value::Array(rows);
    Ok(out)
}
