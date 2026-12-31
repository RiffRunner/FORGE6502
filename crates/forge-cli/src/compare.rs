use super::*;
mod bus;
mod stats;
mod sweep;
use serde::Deserialize;
use stats::{savings, stats};
pub use sweep::compare;
#[derive(Deserialize)]
struct Plan {
    reference: Pair,
    candidate: Pair,
    max_frames: u32,
    #[serde(default)]
    samples: Vec<u16>,
    #[serde(default)]
    fields: Vec<Field>,
    #[serde(default)]
    active_markers: Vec<u16>,
    #[serde(default)]
    transitions: Vec<usize>,
    segments: Vec<(String, u8, usize)>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Field {
    name: String,
    reference: Value,
    candidate: Value,
}
#[derive(Deserialize)]
struct Pair {
    wait: Value,
    resume: Value,
}
fn execute(
    path: &Path,
    m: &Pair,
    plan: &Plan,
    pad: &[[u8; 2]],
    args: &Args,
    candidate: bool,
) -> R<(Value, Option<bus::Audit>)> {
    let (rom, map) = if args.has("nmi-costs") {
        let mut options = args.clone();
        if candidate {
            if let Some(input) = args.val("candidate-dbg") {
                options.flags.insert("cc65-dbg".into(), input.into());
            } else {
                options.flags.remove("cc65-dbg");
                options.flags.remove("cc65-lines");
            }
        } else if !args.has("cc65-dbg") {
            options.flags.remove("cc65-lines");
        }
        let game = runtime::Game::load(path, &options)?;
        (game.rom, game.map)
    } else {
        (
            read_bounded(path, forge_emulator::MAX_ROM_BYTES)?,
            Value::Null,
        )
    };
    let mut emu = runtime::power_on(&rom, args)?;
    let mut fallback = None::<Value>;
    let mut address = |v: &Value| -> R<u16> {
        if let Some(i) = v.as_u64() {
            return Ok(i.try_into()?);
        }
        if let Some(name) = v.as_str()
            && let Some(n) = map["symbols"][name].as_u64()
        {
            return Ok(n.try_into()?);
        }
        let name = v.as_str().ok_or("expected a CPU address or symbol")?;
        if fallback.is_none() {
            fallback = Some(json_file(&path.with_extension("map.json"))?);
        }
        Ok(fallback
            .as_ref()
            .and_then(|m| m.get(name))
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("missing symbol {v}"))?
            .try_into()?)
    };
    let markers = [address(&m.wait)?, address(&m.resume)?];
    let mut samples = plan.samples.clone();
    for f in &plan.fields {
        samples.push(address(if candidate {
            &f.candidate
        } else {
            &f.reference
        })?);
    }
    let mut report = if args.has("nmi-costs") {
        let mut costs = costs::Charges::new(&map, costs::pair_limit(args)?)?;
        let mut r = emu.profile_ticks_observed(
            markers,
            pad,
            plan.max_frames,
            &samples,
            &plan.active_markers,
            Some(&mut |start, _pc, off, cycles, dma| costs.charge(start, off, cycles, dma)),
        )?;
        costs.finish(&mut r)?;
        if let Some(meta) = map.get("cc65") {
            r["cc65"] = meta.clone();
        }
        r
    } else {
        emu.profile_ticks_counted(
            markers[0],
            markers[1],
            pad,
            plan.max_frames,
            &samples,
            &plan.active_markers,
        )?
    };
    report["rom_crc32"] = json!(format!("{:08x}", crc32fast::hash(&rom)));
    runtime::tag_timing(&mut report, &emu);
    let bus = args
        .has("bus")
        .then(|| bus::record(&rom, markers, &samples, pad, &report, args))
        .transpose()?;
    Ok((report, bus))
}
fn pair(
    reference: &Path,
    candidate: &Path,
    schedule: &Path,
    dir: &Path,
    args: &Args,
) -> R<(Value, Option<report::Capture>)> {
    let schedule_bytes = read_bounded(schedule, 1 << 20)?;
    let plan: Plan = serde_json::from_slice(&schedule_bytes)?;
    if plan.samples.len() + plan.fields.len() > 256 {
        return Err("compare accepts a total of up to 256 shared samples and named fields".into());
    }
    let mut names = std::collections::BTreeSet::new();
    for f in &plan.fields {
        if f.name.trim().is_empty()
            || f.name.len() > 128
            || f.name.chars().any(char::is_control)
            || !names.insert(&f.name)
        {
            return Err("choose a unique nonempty field name of at most 128 bytes".into());
        }
    }
    let mut pad = vec![];
    for (_, p, n) in &plan.segments {
        if *n == 0 || *n > 36000 - pad.len() {
            return Err("invalid replay segment".into());
        }
        pad.extend(std::iter::repeat_n([*p, 0], *n))
    }
    if pad.is_empty() {
        return Err("empty replay".into());
    }
    let mut transition = vec![false; pad.len()];
    for &tick in &plan.transitions {
        if tick == 0 || tick > pad.len() || transition[tick - 1] {
            return Err(format!(
                "transition {tick} must be a unique update in 1..={}",
                pad.len()
            )
            .into());
        }
        transition[tick - 1] = true;
    }
    let (mut a, ref_bus) = execute(reference, &plan.reference, &plan, &pad, args, false)?;
    let (mut b, cand_bus) = execute(candidate, &plan.candidate, &plan, &pad, args, true)?;
    for report in [&mut a, &mut b] {
        for tick in report["ticks"].as_array_mut().ok_or("no ticks recorded")? {
            let nested = tick["nmi_cycles"]
                .as_u64()
                .unwrap()
                .saturating_sub(tick["wait_nmi_cycles"].as_u64().unwrap());
            tick["foreground"] = json!(
                tick["active_cycles"]
                    .as_u64()
                    .unwrap()
                    .saturating_sub(nested)
            );
        }
    }
    for (n, v) in [("reference", &a), ("candidate", &b)] {
        if args.has("nmi-costs") {
            costs::save(dir, n, v)?;
        }
        write(&dir.join(format!("{n}.json")), &serde_json::to_vec(v)?)?;
        let mut rows="frame,start_cycle,entry_cycle,exit_cycle,cycles,handler_cycles,rendering,oam_dmas,ppu_writes,end_scanline,end_dot,overrun,ppu_overrun\n".to_owned();
        for nmi in v["nmis"].as_array().unwrap() {
            rows += &[
                "frame",
                "start",
                "entry",
                "exit",
                "cycles",
                "handler_cycles",
                "rendering",
                "oam_dmas",
                "ppu_writes",
                "end_scanline",
                "end_dot",
                "overrun",
                "ppu_overrun",
            ]
            .map(|k| nmi[k].to_string())
            .join(",");
            rows.push('\n')
        }
        write(&dir.join(format!("{n}-nmi.csv")), rows.as_bytes())?
    }
    let x = a["ticks"].as_array().ok_or("missing ticks")?;
    let y = b["ticks"].as_array().ok_or("missing ticks")?;
    if x.len() != pad.len() || y.len() != pad.len() {
        return Err(format!(
            "incomplete replay, got {}/{} of {} ticks",
            x.len(),
            y.len(),
            pad.len()
        )
        .into());
    }
    let mut mismatches = vec![];
    let mut segments = vec![];
    let mut i = 0;
    let mut csv="tick,pad,reference_frame,candidate_frame,reference_nmi,candidate_nmi,reference_active,candidate_active,memory_match,oam_match,video_match,reference_foreground,candidate_foreground,transition,nmi_saved,foreground_saved,active_saved,reference_nmis,candidate_nmis,reference_wait_nmis,candidate_wait_nmis\n".to_owned();
    for (name, _, n) in &plan.segments {
        let start = i;
        for _ in 0..*n {
            let (l, r) = (&x[i], &y[i]);
            let mut eq = ["memory", "oam_crc32", "frame_crc32"].map(|k| l[k] == r[k]);
            if l["frame_sample"].is_null() || r["frame_sample"].is_null() {
                eq[2] = false
            }
            if !eq.iter().all(|b| *b) {
                mismatches.push(json!({"tick":i+1,"memory":eq[0],"oam":eq[1],"video":eq[2]}))
            }
            csv += &format!(
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
                i + 1,
                pad[i][0],
                l["frame"],
                r["frame"],
                l["wait_nmi_cycles"],
                r["wait_nmi_cycles"],
                l["active_cycles"],
                r["active_cycles"],
                eq[0],
                eq[1],
                eq[2],
                l["foreground"],
                r["foreground"],
                transition[i],
                l["wait_nmi_cycles"].as_i64().unwrap() - r["wait_nmi_cycles"].as_i64().unwrap(),
                if transition[i] {
                    String::new()
                } else {
                    (l["foreground"].as_i64().unwrap() - r["foreground"].as_i64().unwrap())
                        .to_string()
                },
                l["active_cycles"].as_i64().unwrap() - r["active_cycles"].as_i64().unwrap(),
                l["nmi_count"],
                r["nmi_count"],
                l["wait_nmi_count"],
                r["wait_nmi_count"]
            );
            i += 1
        }
        let summarize = |ticks: &[Value]| {
            let normal = ticks.iter().filter(|t| t["nmi_count"] == 1);
            let ordinary = ticks
                .iter()
                .enumerate()
                .filter(|(j, _)| !transition[start + *j])
                .map(|(_, t)| t);
            json!({"wait_nmi":stats(ticks.iter(),"wait_nmi_cycles"),"active":stats(ticks.iter(),"active_cycles"),"single_nmi_active":stats(normal,"active_cycles"),"foreground":stats(ordinary,"foreground")})
        };
        let paired = x[start..i].iter().zip(&y[start..i]);
        let ordinary = paired
            .clone()
            .enumerate()
            .filter(|(j, _)| !transition[start + *j])
            .map(|(_, t)| t);
        segments.push(json!({"name":name,"start":start+1,"count":n,"reference":summarize(&x[start..i]),"candidate":summarize(&y[start..i]),
            "paired_savings":savings(paired,"wait_nmi_cycles"),"foreground_savings":savings(ordinary,"foreground")}))
    }
    write(&dir.join("ticks.csv"), csv.as_bytes())?;
    let summary_for = |ticks: &[Value]| {
        let ordinary = ticks
            .iter()
            .enumerate()
            .filter(|(i, _)| !transition[*i])
            .map(|(_, t)| t);
        json!({"wait_nmi":stats(ticks.iter(),"wait_nmi_cycles"),"foreground":stats(ordinary,"foreground")})
    };
    let mut summary = json!({"ticks":i,"reference":summary_for(x),"candidate":summary_for(y),"excluded_foreground_ticks":plan.transitions,"mismatch_count":mismatches.len(),"first_mismatch":mismatches.first(),"reference_nmi":a["nmi"],"candidate_nmi":b["nmi"],"segments":segments,
        "reference_crc32":a["rom_crc32"],"candidate_crc32":b["rom_crc32"]});
    for key in [
        "phase",
        "phase_period",
        "region",
        "startup_origin",
        "nmi_polling",
        "ppu_warmup",
        "pad_wiring",
    ] {
        if a[key] != b[key] {
            return Err("comparison requires a common phase and region".into());
        }
        summary[key] = a[key].clone();
    }
    if a.get("pal_oam") != b.get("pal_oam") {
        return Err("comparison requires a common PAL OAM mode".into());
    }
    if let Some(value) = a.get("pal_oam") {
        summary["pal_oam"] = value.clone();
    }
    for (role, profile) in [("reference", &a), ("candidate", &b)] {
        for k in ["nmi_costs", "cc65", "pal_oam_dma", "pal_oam_cpu"] {
            if let Some(value) = profile.get(k) {
                summary[role][k] = value.clone();
            }
        }
        summary[role]["mmc3_revision"] = profile["mmc3_revision"].clone();
        if let Some(board) = profile.get("mmc3_board") {
            summary[role]["mmc3_board"] = board.clone();
        }
    }
    let paired = x.iter().zip(y);
    let ordinary = paired
        .clone()
        .enumerate()
        .filter(|(j, _)| !transition[*j])
        .map(|(_, t)| t);
    summary["schedule_crc32"] = json!(format!("{:08x}", crc32fast::hash(&schedule_bytes)));
    summary["paired_savings"] = savings(paired, "wait_nmi_cycles");
    summary["foreground_savings"] = savings(ordinary, "foreground");
    for k in ["memory", "oam", "video"] {
        summary["differences"][k] = json!(mismatches.iter().filter(|t| t[k] == false).count());
    }
    if !plan.fields.is_empty() {
        let fields = plan
            .fields
            .iter()
            .enumerate()
            .map(|(index, field)| {
                let column = plan.samples.len() + index;
                let mut mismatched =
                    x.iter().zip(y).enumerate().filter(|(_, (left, right))| {
                        left["memory"][column] != right["memory"][column]
                    });
                let first = mismatched.next().map(|(tick, _)| tick + 1);
                let count = mismatched.count() + usize::from(first.is_some());
                json!({"name":field.name,"column":column,
                "reference":a["sample_addresses"][column],
                "candidate":b["sample_addresses"][column],
                "mismatches":count,"first_mismatch":first})
            })
            .collect::<Vec<_>>();
        summary["fields"] = json!(fields);
    }
    let mut bus_diffs = vec![];
    if let (Some(left), Some(right)) = (ref_bus, cand_bus) {
        let (stats, detail) = bus::compare(left, right, dir)?;
        summary["bus"] = stats;
        bus_diffs = detail;
    }
    let panel = report::capture(
        args,
        reference,
        candidate,
        [&a, &b],
        &summary,
        &mismatches,
        &bus_diffs,
    )?;
    write(
        &dir.join("differences.json"),
        &serde_json::to_vec_pretty(&mismatches)?,
    )?;
    write(
        &dir.join("summary.json"),
        &serde_json::to_vec_pretty(&summary)?,
    )?;
    Ok((summary, panel))
}
