//! Declarative console tests. Read-only assertions never perform a mapped
//! bus read. Every case starts with a freshly configured machine.
use super::*;
mod bus_checks;
use runtime::{Game, pad, screenshot};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Region {
    #[serde(default)]
    space: String,
    start: Value,
    count: Option<usize>,
    bytes: Option<Vec<u8>>,
}
impl Region {
    fn address(&self, game: &Game, len: usize) -> R<u16> {
        let start = match &self.start {
            Value::String(s) => game.addr(s)?,
            v => u16::try_from(v.as_u64().ok_or("memory start must be a name or address")?)?,
        };
        let end = match self.space.as_str() {
            "" | "cpu" => 65536,
            "ppu" => 16384,
            "oam" => 256,
            _ => return Err("memory space must be cpu, ppu or oam".into()),
        };
        if !(1..=4096).contains(&len) || start as usize + len > end {
            return Err("invalid memory range or count outside 1..4096".into());
        }
        Ok(start)
    }
    fn read(&self, m: &Machine, addr: u16) -> u8 {
        match self.space.as_str() {
            "oam" => m.oam(addr as u8),
            "ppu" => m.ppu_peek(addr),
            _ => m.peek(addr),
        }
    }
}
struct Expectation {
    region: Region,
    addr: u16,
    expected: Vec<u8>,
}
fn ranges(m: &Machine, game: &Game, step: &Value) -> R<Vec<Expectation>> {
    let mut list = vec![];
    for key in ["unchanged", "expect_memory"] {
        let Some(value) = step.get(key) else { continue };
        let entries = value
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 64)
            .ok_or("use 1..64 memory ranges per assertion")?;
        for item in entries {
            let mut region: Region = serde_json::from_value(item.clone())?;
            let (addr, expected) = match (key, region.count, region.bytes.take()) {
                ("unchanged", Some(n), None) => {
                    let addr = region.address(game, n)?;
                    let current = (0..n).map(|i| region.read(m, addr + i as u16)).collect();
                    (addr, current)
                }
                ("expect_memory", None, Some(bytes)) => (region.address(game, bytes.len())?, bytes),
                _ => return Err("unchanged requires count, expect_memory requires bytes".into()),
            };
            list.push(Expectation {
                region,
                addr,
                expected,
            })
        }
    }
    Ok(list)
}
impl Expectation {
    fn check(&self, m: &Machine) -> R<()> {
        for (i, &x) in self.expected.iter().enumerate() {
            let addr = self.addr + i as u16;
            let actual = self.region.read(m, addr);
            if x != actual {
                let space = if self.region.space.is_empty() {
                    "cpu"
                } else {
                    &self.region.space
                };
                return Err(format!("memory mismatch in {space} at ${addr:04X}, expected ${x:02X}, got ${actual:02X}").into());
            }
        }
        Ok(())
    }
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct Start {
    region: Option<String>,
    phase: Option<u8>,
    startup_origin: Option<String>,
    nmi_polling: Option<String>,
    lxa_mask: Option<String>,
    mmc3_revision: Option<String>,
    pal_oam: Option<String>,
    pad_wiring: Option<String>,
    ppu_warmup: Option<bool>,
    load: Option<String>,
}
impl Start {
    fn settings(&self, args: &Args, base: &Path) -> R<Args> {
        let mut result = args.clone();
        for (key, val) in [
            ("region", &self.region),
            ("lxa-mask", &self.lxa_mask),
            ("mmc3-revision", &self.mmc3_revision),
            ("pal-oam", &self.pal_oam),
            ("pad-wiring", &self.pad_wiring),
            ("nmi-polling", &self.nmi_polling),
        ] {
            if let Some(v) = val {
                result.flags.insert(key.into(), v.clone());
            }
        }
        if let Some(enabled) = self.ppu_warmup {
            if enabled {
                result.flags.insert("ppu-warmup".into(), String::new());
            } else {
                result.flags.remove("ppu-warmup");
            }
        }
        if let Some(phase) = self.phase {
            result.flags.insert("phase".into(), phase.to_string());
        }
        if let Some(origin) = &self.startup_origin {
            result.flags.insert("startup-origin".into(), origin.clone());
        }
        if let Some(p) = &self.load {
            result.flags.insert(
                "load-state".into(),
                base.join(p)
                    .to_str()
                    .ok_or("non-UTF8 checkpoint path")?
                    .into(),
            );
        }
        Ok(result)
    }
}
struct Capture<'a> {
    base: &'a Path,
    folder: &'a Path,
    args: &'a Args,
    initial: Vec<u8>,
}
fn artifacts(
    m: &mut Machine,
    game: &Game,
    capture: Capture<'_>,
    case: usize,
    name: &Value,
    failure: &Value,
) -> R<Value> {
    let Capture {
        base,
        folder,
        args,
        initial,
    } = capture;
    let stem = format!("failure-{:08x}-{case:04}", crc32fast::hash(&game.rom));
    let p = folder.join(&stem);
    let state = p.with_extension("state");
    let seed = p.with_extension("initial.state");
    let png = p.with_extension("png");
    let replay = p.with_extension("json");
    let context = p.with_extension("trace.json");
    output::preflight(
        game.protected.iter().map(PathBuf::as_path),
        &[
            state.clone(),
            png.clone(),
            replay.clone(),
            context.clone(),
            seed.clone(),
        ],
    )?;
    write(&seed, &initial)?;
    write(&state, &m.state()?)?;
    screenshot(m, &png)?;
    let mut steps = failure["replay"].clone();
    // A replay never writes back into the original suite. Redirect saves
    // and each subsequent load of those states into the artifact folder.
    let mut slots = BTreeMap::new();
    for step in steps.as_array_mut().ok_or("missing failed step")? {
        for key in ["load", "save"] {
            if let Some(file) = step[key].as_str() {
                let path = std::path::absolute(base.join(file))?;
                if key == "save" {
                    let n = slots.len();
                    slots
                        .entry(path.clone())
                        .or_insert_with(|| format!("{stem}.slot-{n}.state"));
                }
                step[key] = slots
                    .get(&path)
                    .map_or_else(|| json!(path), |slot| json!(slot));
            }
        }
    }
    let start = Start {
        region: args.val("region").map(str::to_owned),
        phase: Some(m.phase()),
        startup_origin: Some(m.origin().to_string()),
        nmi_polling: Some(m.nmi_polling().to_string()),
        lxa_mask: args.val("lxa-mask").map(str::to_owned),
        mmc3_revision: m.mmc3_revision().map(str::to_owned),
        pal_oam: m.pal_oam().map(str::to_owned),
        pad_wiring: Some(m.pad_wiring().to_owned()),
        ppu_warmup: Some(m.ppu_warmup()),
        load: Some(format!("{stem}.initial.state")),
    };
    write_json(&replay, &json!([{"name":name,"start":start,"steps":steps}]))?;
    write_json(
        &context,
        &json!({"cpu":m.cpu(),"mapper":m.mapper_info(),"rom_crc32":format!("{:08x}",crc32fast::hash(&game.rom)),"failure":failure}),
    )?;
    Ok(json!({"initial":seed,"state":state,"frame":png,"replay":replay,"trace":context}))
}

fn eval(m: &Machine, g: &Game, k: &str) -> R<i64> {
    if let Ok(n) = k.parse::<i64>() {
        return Ok(n);
    }
    if let Ok(n) = num(k) {
        return Ok(i64::try_from(n)?);
    }
    if let Some((a, b)) = k.strip_suffix(']').and_then(|s| s.split_once('[')) {
        match a {
            "chr_bank" => {
                let addr = u16::try_from(num(b)?)?;
                let n = m
                    .chr_page(addr)
                    .ok_or("expected a mapped CHR address $0000..$1FFF")?;
                return Ok(i64::try_from(n)?);
            }
            "ciram_bank" => {
                let addr = u16::try_from(num(b)?)?;
                let n = m
                    .ciram_page(addr)
                    .ok_or("expected a mapped CIRAM address $2000..$2FFF")?;
                return Ok(i64::try_from(n)?);
            }
            "bank" => {
                return Ok(i64::try_from(
                    m.prg_offset(g.addr(b)?)
                        .ok_or("address is not mapped to PRG ROM")?
                        / 8192,
                )?);
            }
            "i8" => return Ok(i64::from(m.peek(g.addr(b)?) as i8)),
            "u16" | "i16" => {
                let addr = g.addr(b)?;
                let word = u16::from_le_bytes([
                    m.peek(addr),
                    m.peek(addr.checked_add(1).ok_or("address overflow")?),
                ]);
                return Ok(if a == "i16" {
                    i64::from(word as i16)
                } else {
                    i64::from(word)
                });
            }
            _ => {}
        }
        return Ok(match a {
            "oam" => m.oam(num(b)?.try_into()?),
            "ppu" => m.ppu_peek(num(b)?.try_into()?),
            "ram" => m.peek(g.addr(b)?),
            _ => m.peek(
                g.addr(a)?
                    .checked_add(num(b)?.try_into()?)
                    .ok_or("address overflow")?,
            ),
        } as i64);
    }
    let c = m.cpu();
    Ok(match k {
        "timing.phase" => i64::from(m.phase()),
        "timing.ppu_warmup" => i64::from(m.ppu_warmup()),
        "timing.mesen_pal_oam" => i64::from(m.pal_oam() == Some("mesen")),
        "timing.pad.nes001" | "timing.pad.nes101" | "timing.pad.famicom" | "timing.pad.hvc001" => {
            i64::from(k.strip_prefix("timing.pad.") == Some(m.pad_wiring()))
        }
        "ppu.write_inhibit" => i64::from(m.ppu_write_inhibit()),
        "timing.period" => i64::from(m.phase_period()),
        "cpu.halted" => c.halted as i64,
        "cpu.cycles" => c.cycles as i64,
        "cpu.frame" => c.frame as i64,
        "cpu.sp" => c.sp as i64,
        "cpu.pc" => c.pc as i64,
        "cpu.a" => c.a as i64,
        "cpu.x" => c.x as i64,
        "cpu.y" => c.y as i64,
        "cpu.p" => c.p as i64,
        "ppu.scanline" => c.scanline as i64,
        "ppu.dot" => c.dot as i64,
        "false" => 0,
        "true" => 1,
        _ => m.peek(g.addr(k)?) as i64,
    })
}
pub fn tests(g: &Game, v: &Value, dir: &Path) -> R<Value> {
    let args = Args::default();
    run(g, v, dir, &args, &mut runtime::prepare(g, &args)?)
}
pub fn run(g: &Game, v: &Value, dir: &Path, args: &Args, m: &mut Machine) -> R<Value> {
    let cases = v.as_array().ok_or("expected JSON test array")?;
    if cases.is_empty() {
        return Err("no tests".into());
    }
    let mut rows = vec![];
    let mut passed = true;
    if cases.len() > 4096 {
        return Err("test suite exceeds 4096 cases".into());
    }
    let mut remaining = 65536usize;
    for (case_id, case) in cases.iter().enumerate() {
        let start: Start = case
            .get("start")
            .cloned()
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        let settings = start.settings(args, dir)?;
        if case_id > 0 || case.get("start").is_some() {
            *m = runtime::prepare(g, &settings)?;
        }
        let capture = args
            .val("artifacts")
            .map(|folder| -> R<_> {
                Ok(Capture {
                    base: dir,
                    folder: Path::new(folder),
                    args: &settings,
                    initial: m.state()?,
                })
            })
            .transpose()?;
        let mut marks = BTreeMap::<String, i64>::new();
        let mut checks = 0;
        let mut bus_reports = Vec::new();
        let mut vblank = None;
        let mut failure = Value::Null;
        for (i, step) in case["steps"]
            .as_array()
            .ok_or("steps required")?
            .iter()
            .enumerate()
        {
            remaining = remaining
                .checked_sub(1)
                .ok_or("test suite exceeds 65536 steps")?;
            let res = (|| -> R<()> {
                let keys = step.as_object().ok_or("test step must be an object")?;
                for key in keys.keys() {
                    if !matches!(
                        key.as_str(),
                        "reset"
                            | "soft_reset"
                            | "hold"
                            | "frames"
                            | "until"
                            | "cycles"
                            | "expect"
                            | "frame_crc32"
                            | "pcm_crc32"
                            | "save"
                            | "load"
                            | "let"
                            | "max_cycles"
                            | "min_sp"
                            | "max_nmi"
                            | "min_vblank_dots"
                            | "no_late_ppu"
                            | "no_pal_oam_overlap"
                            | "no_pal_oam_cpu_overlap"
                            | "hold2"
                            | "unchanged"
                            | "expect_memory"
                            | "expect_bus"
                    ) {
                        return Err(format!("unknown test verb {key}").into());
                    }
                }
                for k in [
                    "frames",
                    "cycles",
                    "max_cycles",
                    "min_sp",
                    "max_nmi",
                    "min_vblank_dots",
                ] {
                    if keys.contains_key(k) && !step[k].is_u64() {
                        return Err(format!("{k} must be unsigned").into());
                    }
                }
                for k in [
                    "expect",
                    "hold",
                    "hold2",
                    "load",
                    "save",
                    "until",
                    "frame_crc32",
                    "pcm_crc32",
                ] {
                    if keys.contains_key(k) && !step[k].is_string() {
                        return Err(format!("{k} must be a string").into());
                    }
                }
                for k in [
                    "reset",
                    "soft_reset",
                    "no_late_ppu",
                    "no_pal_oam_overlap",
                    "no_pal_oam_cpu_overlap",
                ] {
                    if keys.contains_key(k) && !step[k].is_boolean() {
                        return Err(format!("{k} must be a boolean").into());
                    }
                }
                if step["soft_reset"] == true
                    && (step["reset"] == true || step.get("load").is_some())
                {
                    return Err("use soft_reset in a separate step from reset or load".into());
                }
                if step["soft_reset"] == true {
                    m.soft_reset()
                } else if step["reset"] == true {
                    m.reset()
                }
                if let Some(file) = step["load"].as_str() {
                    m.load_state(&read_bounded(
                        dir.join(file),
                        forge_emulator::MAX_STATE_BYTES,
                    )?)?
                }
                if let Some(file) = step["save"].as_str() {
                    let p = dir.join(file);
                    output::preflight(
                        g.protected.iter().map(PathBuf::as_path),
                        std::slice::from_ref(&p),
                    )?;
                    write(&p, &m.state()?)?
                }
                m.pad(0, pad(step["hold"].as_str().unwrap_or(""))?);
                m.pad(1, pad(step["hold2"].as_str().unwrap_or(""))?);
                let memory = ranges(m, g, step)?;
                let probe = step
                    .get("expect_bus")
                    .map(|rows| bus_checks::Probe::start(g, m, rows))
                    .transpose()?;
                let start = m.cpu().cycles;
                let margin = step["min_vblank_dots"].as_u64();
                if let Some(bound) = margin {
                    runtime::ntsc::require_ntsc(m)?;
                    if bound > forge_emulator::NTSC_VBLANK_DOTS {
                        return Err("min_vblank_dots exceeds the entire NTSC interval".into());
                    }
                }
                let measure = margin.is_some()
                    || step.get("max_nmi").is_some()
                    || step.get("min_sp").is_some()
                    || step["no_late_ppu"] == true
                    || step["no_pal_oam_overlap"] == true
                    || step["no_pal_oam_cpu_overlap"] == true;
                if m.pal_oam().is_none() {
                    for key in ["no_pal_oam_overlap", "no_pal_oam_cpu_overlap"] {
                        if step[key] == true {
                            return Err(format!("{key} requires PAL timing").into());
                        }
                    }
                }
                if measure && step["frames"].as_u64().unwrap_or(0) == 0 {
                    return Err("NMI and stack checks require a positive frame count".into());
                }
                if let Some(n) = step["frames"].as_u64() {
                    if n > 36000 {
                        return Err("frame budget exceeded".into());
                    }
                    if measure {
                        let inputs = vec![m.pads(); n as usize];
                        let mut report = m.profile_replay(n as u32, &[], &inputs)?;
                        if let Some(bound) = margin {
                            checks += 1;
                            report["phase"] = json!(m.phase());
                            runtime::ntsc::assess(&mut report, &g.map, true, bound)?;
                            let summary = report["ntsc_vblank"].take();
                            let failed = !summary["passed"].as_bool().unwrap_or(false);
                            let reason = summary["first_failure"]["reason"]
                                .as_str()
                                .unwrap_or("unavailable")
                                .to_owned();
                            vblank = Some(summary);
                            if failed {
                                return Err(
                                    format!("min_vblank_dots {bound} failed ({reason})").into()
                                );
                            }
                        }
                        if let Some(bound) = step["max_nmi"].as_u64() {
                            checks += 1;
                            let peak = report["nmi"]["max"].as_u64().ok_or("no NMI in interval")?;
                            if report["nmi"]["count"] == 0 || peak > bound {
                                return Err(format!(
                                    "no NMI or NMI exceeded {bound}, observed {peak}"
                                )
                                .into());
                            }
                        }
                        if let Some(limit) = step["min_sp"].as_u64() {
                            checks += 1;
                            if report["min_sp"].as_u64().ok_or("stack sample missing")? < limit {
                                return Err(format!("stack dropped below {limit}").into());
                            }
                        }
                        if step["no_late_ppu"] == true {
                            checks += 1;
                            if report["nmi"]["ppu_overruns"] != 0 {
                                return Err("late PPU writes".into());
                            }
                        }
                        if step["no_pal_oam_cpu_overlap"] == true {
                            checks += 1;
                            let cpu = &report["pal_oam_cpu"];
                            if cpu["writes"].as_u64().unwrap_or_default() == 0 {
                                return Err("no PAL OAMDATA CPU writes in interval".into());
                            }
                            if cpu["refresh_writes"] != 0 {
                                let first = &cpu["first_overlap"];
                                return Err(format!(
                                    "{} CPU writes during PAL OAM refresh. First write at ${:04X}, scanline {} dot {} (CPU cycle {}, dummy {})",
                                    cpu["refresh_writes"], first["addr"].as_u64().unwrap_or_default(),first["scanline"], first["dot"], first["cycle"],first["dummy"]
                                ).into());
                            }
                        }
                        if step["no_pal_oam_overlap"] == true {
                            checks += 1;
                            let dma = &report["pal_oam_dma"];
                            if dma["transfers"] == 0 {
                                return Err("no PAL OAM DMA in interval".into());
                            }
                            if dma["overlaps"] != 0 {
                                let end = &dma["first_overlap"];
                                return Err(format!(
                                    "{} DMA writes during PAL OAM refresh. First affected upload ended at scanline {} dot {} (CPU cycle {})",
                                    dma["refresh_writes"], end["scanline"], end["dot"], end["last_write"]
                                ).into());
                            }
                        }
                    } else {
                        m.frames(n as u32)?
                    }
                }
                if let Some(n) = step["cycles"].as_u64() {
                    if n > 1_000_000_000 {
                        return Err("cycle budget exceeded".into());
                    }
                    m.run_cycles(n)?
                }
                if let Some(s) = step["until"].as_str() {
                    let remaining = step["max_cycles"].as_u64().map_or(30_000_000, |n| {
                        n.saturating_sub(m.cpu().cycles - start).min(30_000_000)
                    });
                    if !m.run_to_pc(g.addr(s)?, remaining)? {
                        return Err(format!(
                            "timeout reaching {s} within {remaining} remaining cycles"
                        )
                        .into());
                    }
                }
                if let Some(limit) = step["max_cycles"].as_u64() {
                    checks += 1;
                    let used = m.cpu().cycles - start;
                    if used > limit {
                        return Err(format!("used {used} cycles, allowed {limit}").into());
                    }
                }
                if let Some(bus) = probe {
                    checks += bus.check(m, start, i, &mut bus_reports)?;
                }
                for exp in memory {
                    checks += 1;
                    exp.check(m)?;
                }
                if let Some(entries) = step.get("let") {
                    for (k, v) in entries
                        .as_object()
                        .ok_or("let requires a name to expression map")?
                    {
                        marks.insert(
                            k.clone(),
                            eval(m, g, v.as_str().ok_or("let value must be a string")?)?,
                        );
                    }
                }
                if let Some(want) = step["frame_crc32"].as_str() {
                    checks += 1;
                    let got = format!("{:08x}", crc32fast::hash(m.rgba()));
                    if got != want {
                        return Err(format!("expected frame {want}, got {got}").into());
                    }
                }
                if let Some(want) = step["pcm_crc32"].as_str() {
                    checks += 1;
                    let got = format!("{:08x}", m.audio_stats().pcm_crc32);
                    if got != want {
                        return Err(format!("expected audio {want}, got {got}").into());
                    }
                }
                if let Some(s) = step["expect"].as_str() {
                    let terms = s.split_whitespace().collect::<Vec<_>>();
                    if terms.len() != 3 {
                        return Err("use expect: symbol == value".into());
                    }
                    let lookup = |s: &str| -> R<i64> {
                        if let Some(n) = s.strip_prefix('@') {
                            return marks
                                .get(n)
                                .copied()
                                .ok_or_else(|| format!("unknown capture {n}").into());
                        }
                        eval(m, g, s)
                    };
                    let x = lookup(terms[0])?;
                    let y = lookup(terms[2])?;
                    checks += 1;
                    if !match terms[1] {
                        "==" => x == y,
                        "!=" => x != y,
                        ">" => x > y,
                        "<" => x < y,
                        ">=" => x >= y,
                        "<=" => x <= y,
                        _ => return Err("unknown comparator".into()),
                    } {
                        return Err(format!("expected {s}, observed {x} and {y}").into());
                    }
                }
                Ok(())
            })();
            if let Err(e) = res {
                passed = false;
                let pc = m.cpu().pc;
                let location = m.prg_offset(pc).and_then(|x| {
                    g.map["instructions"]
                        .as_array()?
                        .iter()
                        .find(|row| row[0] == x + 16)
                });
                failure = json!({"location":location,"step":i,"error":e.to_string(),"history":m.history(),"replay":&case["steps"].as_array().unwrap()[..=i]});
                if m.bus_config().is_some() {
                    failure["bus"] = m.bus_events(0, 64);
                    failure["bus_tail"] = json!(m.bus_tail(16).collect::<Vec<_>>());
                }
                if let Some(record) = capture {
                    let files = artifacts(m, g, record, case_id, &case["name"], &failure)?;
                    failure["artifacts"] = files;
                }
                break;
            }
        }
        if checks == 0 && failure.is_null() {
            return Err("test requires an expectation".into());
        }
        let mut row = json!({"name":case["name"],"passed":failure.is_null(),"checks":checks,"cpu":m.cpu(),"failure":failure});
        if let Some(summary) = vblank {
            row["ntsc_vblank"] = summary;
        }
        if !bus_reports.is_empty() {
            row["bus"] = Value::Array(bus_reports);
        }
        runtime::tag_timing(&mut row, m);
        rows.push(row)
    }
    Ok(json!({"passed":passed,"tests":rows}))
}
