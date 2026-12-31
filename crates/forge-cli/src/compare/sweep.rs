//! Repeat a comparison on each master-clock alignment. Independent runs
//! use separate directories and share immutable input paths. Collect in
//! phase order even if a later worker finishes first.
use super::*;

fn outputs(dir: &Path, trace: bool, source: bool) -> Vec<PathBuf> {
    let mut files = [
        "reference.json",
        "candidate.json",
        "reference-nmi.csv",
        "candidate-nmi.csv",
        "ticks.csv",
        "differences.json",
        "summary.json",
    ]
    .map(|n| dir.join(n))
    .to_vec();
    if trace {
        files.extend(["bus.csv", "bus-differences.json"].map(|n| dir.join(n)));
    }
    if source {
        for role in ["reference", "candidate"] {
            files.extend(
                ["costs", "sources", "lines"].map(|part| dir.join(format!("{role}-{part}.csv"))),
            );
        }
    }
    files
}

pub fn compare(
    reference: &Path,
    candidate: &Path,
    schedule: &Path,
    dir: &Path,
    args: &Args,
) -> R<Value> {
    let trace = args.has("bus");
    let ref_map = reference.with_extension("map.json");
    let cand_map = candidate.with_extension("map.json");
    let source = args.has("nmi-costs");
    let ref_debug = reference.with_extension("debug.json");
    let cand_debug = candidate.with_extension("debug.json");
    let mut protected = vec![reference, candidate, schedule, &ref_map, &cand_map];
    if source {
        protected.extend([ref_debug.as_path(), cand_debug.as_path()]);
        protected.extend(
            ["cc65-dbg", "candidate-dbg"]
                .iter()
                .filter_map(|k| args.val(k).map(Path::new)),
        );
    }
    let html = args.val("html").map(PathBuf::from);
    let mut viewer = report::Page::default();
    if args.val("phase") != Some("all") {
        let mut files = outputs(dir, trace, source);
        files.extend(html.iter().cloned());
        output::preflight(protected, &files)?;
        let (summary, panel) = pair(reference, candidate, schedule, dir, args)?;
        viewer.add(panel)?;
        if let Some(file) = html {
            viewer.save(&file)?;
        }
        return Ok(summary);
    }
    let workers = args.num("workers", 1, 8)?;
    if workers == 0 {
        return Err("phase sweep requires 1..8 workers".into());
    }
    let mut base = args.clone();
    base.flags.remove("phase");
    let period = |p: &Path| -> R<u8> {
        let bytes = read_bounded(p, forge_emulator::MAX_ROM_BYTES)?;
        Ok(runtime::power_on(&bytes, &base)?.phase_period())
    };
    let n = period(reference)?;
    if period(candidate)? != n {
        return Err("timing profiles differ, specify a common --region to sweep".into());
    }
    let index = dir.join("phases.json");
    let csv = dir.join("phases.csv");
    let folder = |i: u8| dir.join(format!("phase-{i:02}"));
    let mut files = vec![index.clone(), csv.clone()];
    for i in 0..n {
        files.extend(outputs(&folder(i), trace, source));
    }
    files.extend(html.iter().cloned());
    output::preflight(protected, &files)?;
    let mut rows = Vec::with_capacity(n as usize);
    for start in (0..n).step_by(workers) {
        let batch = std::thread::scope(|scope| -> R<Vec<Value>> {
            let mut jobs = vec![];
            for i in start..n.min(start + workers as u8) {
                let out = folder(i);
                let mut a = base.clone();
                a.flags.insert("phase".into(), i.to_string());
                jobs.push(scope.spawn(move || {
                    pair(reference, candidate, schedule, &out, &a)
                        .map_err(|e| format!("phase {i}: {e}"))
                }));
            }
            jobs.into_iter()
                .map(|job| {
                    let (mut item, panel) =
                        job.join().map_err(|_| "comparison worker failed")??;
                    viewer.add(panel)?;
                    // Full segment and mismatch detail remains in each summary.
                    if let Some(map) = item.as_object_mut() {
                        map.remove("segments");
                    }
                    Ok(item)
                })
                .collect()
        })?;
        rows.extend(batch);
    }
    if rows.iter().any(|r| {
        [
            "reference_crc32",
            "candidate_crc32",
            "schedule_crc32",
            "ticks",
            "region",
        ]
        .iter()
        .any(|k| r[k] != rows[0][k])
    }) {
        return Err("comparison inputs changed during phase sweep".into());
    }
    let mut text="phase,updates,reference_mean_nmi,candidate_mean_nmi,reference_peak_nmi,candidate_peak_nmi,min_saving,max_saving,reference_mean_foreground,candidate_mean_foreground,memory_differences,oam_differences,video_differences,bus_matches,bus_mismatches\n".to_string();
    for r in &rows {
        let vals = [
            &r["phase"],
            &r["ticks"],
            &r["reference"]["wait_nmi"]["mean"],
            &r["candidate"]["wait_nmi"]["mean"],
            &r["reference"]["wait_nmi"]["max"],
            &r["candidate"]["wait_nmi"]["max"],
            &r["paired_savings"]["min"],
            &r["paired_savings"]["max"],
            &r["reference"]["foreground"]["mean"],
            &r["candidate"]["foreground"]["mean"],
            &r["differences"]["memory"],
            &r["differences"]["oam"],
            &r["differences"]["video"],
            &r["bus"]["matches"],
            &r["bus"]["mismatch_count"],
        ];
        text += &vals
            .map(|v| {
                if v.is_null() {
                    String::new()
                } else {
                    v.to_string()
                }
            })
            .join(",");
        text.push('\n');
    }
    let mut summary = json!({"schema":"forge.phase-sweep/1","region":rows[0]["region"],"phase_period":n, "schedule_crc32":rows[0]["schedule_crc32"],
        "reference_crc32":rows[0]["reference_crc32"],"candidate_crc32":rows[0]["candidate_crc32"],
        "mismatch_count":rows.iter().filter_map(|p|p["mismatch_count"].as_u64()).sum::<u64>(),
        "startup_origin":rows[0]["startup_origin"],"nmi_polling":rows[0]["nmi_polling"],"ppu_warmup":rows[0]["ppu_warmup"],"ticks_per_phase":rows[0]["ticks"],"phases":rows});
    summary["pad_wiring"] = rows[0]["pad_wiring"].clone();
    if trace {
        for k in ["services", "matches", "mismatch_count", "waits_without_nmi"] {
            summary["bus"][k] = json!(
                rows.iter()
                    .filter_map(|p| p["bus"][k].as_u64())
                    .sum::<u64>()
            );
        }
    }
    if let Some(value) = rows[0].get("pal_oam") {
        summary["pal_oam"] = value.clone();
    }
    write(&csv, text.as_bytes())?;
    write_json(&index, &summary)?;
    if let Some(file) = html {
        viewer.save(&file)?;
    }
    Ok(summary)
}
