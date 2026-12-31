use super::*;
pub use crate::testing::tests;
pub(crate) mod ntsc;
pub(super) fn is_rom(p: &Path) -> bool {
    p.extension().is_some_and(|v| v.eq_ignore_ascii_case("nes"))
}
pub struct Game {
    pub rom: Vec<u8>,
    pub map: Value,
    pub path: PathBuf,
    pub protected: Vec<PathBuf>,
}
impl Game {
    pub fn load(p: &Path, a: &Args) -> R<Self> {
        if a.has("cc65-lines") && !a.has("cc65-dbg") {
            return Err("E8003 --cc65-lines requires --cc65-dbg".into());
        }
        if is_rom(p) {
            if a.has("profile-use") {
                return Err("E0210 --profile-use requires an AXIOM source input".into());
            }
            let rom = read_bounded(p, forge_emulator::MAX_ROM_BYTES)?;
            let m = p.with_extension("debug.json");
            let mut protected = vec![p.to_owned(), m.clone()];
            let map = if let Some(dbg) = a.val("cc65-dbg") {
                protected.push(dbg.into());
                cc65::import(dbg.as_ref(), &rom, a.val("cc65-lines"))
                    .map_err(|e| format!("E8003 {e}"))?
            } else if m.exists() {
                let v = json_file(&m)?;
                if v["crc32"] == crc32fast::hash(&rom) {
                    v
                } else {
                    Value::Null
                }
            } else {
                Value::Null
            };
            Ok(Self {
                rom,
                map,
                path: p.into(),
                protected,
            })
        } else {
            if a.has("cc65-dbg") {
                return Err("E8003 --cc65-dbg needs a .nes ROM".into());
            }
            let b = project::build(p, a, &read(p)?)?;
            let map = b.debug_info();
            Ok(Self {
                map,
                rom: b.image.rom,
                path: project::out_path(p, "nes"),
                protected: project::inputs(p, &b.unit),
            })
        }
    }
    pub fn addr(&self, name: &str) -> R<u16> {
        if let Some(x) = self.map["symbols"][name].as_u64() {
            return Ok(x.try_into()?);
        }
        Ok(num(name)
            .map_err(|_| format!("bad address or unknown symbol {name}"))?
            .try_into()?)
    }
}
pub fn pad(s: &str) -> R<u8> {
    if let Ok(v) = num(s) {
        return Ok(v.try_into()?);
    }
    let mut bits = 0;
    for v in s.to_ascii_lowercase().split(['+', ',']) {
        bits |= match v {
            "a" => 1,
            "b" => 2,
            "select" => 4,
            "start" => 8,
            "up" => 16,
            "down" => 32,
            "left" => 64,
            "right" => 128,
            "none" | "" | "idle" => 0,
            _ => return Err(format!("unknown button {v}").into()),
        }
    }
    Ok(bits)
}
pub fn screenshot(m: &mut Machine, p: &Path) -> R<()> {
    let mut data = vec![];
    {
        let mut enc = png::Encoder::new(&mut data, 256, 240);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(m.rgba())?
    }
    write(p, &data)
}
/// Common power-on options for all emulation paths, including replay passes.
pub fn power_on(rom: &[u8], a: &Args) -> R<Machine> {
    let mut m = Machine::with_timing(
        rom,
        a.val("region").unwrap_or("auto"),
        a.num("phase", 0, 15)? as u8,
        a.val("startup-origin").unwrap_or("native"),
    )?;
    m.set_nmi_polling(a.val("nmi-polling").unwrap_or("native"))?;
    m.set_ppu_warmup(a.has("ppu-warmup"))?;
    if let Some(wiring) = a.val("pad-wiring") {
        m.set_pad_wiring(wiring)?;
    }
    if let Some(mode) = a.val("pal-oam") {
        m.set_pal_oam(mode)?;
    }
    if let Some(revision) = a.val("mmc3-revision") {
        m.set_mmc3_revision(revision)?
    }
    if let Some(mask) = a.val("lxa-mask") {
        m.set_unstable_lxa_mask(u8::from_str_radix(mask.trim_start_matches("0x"), 16)?)?
    }
    Ok(m)
}

pub fn tag_timing(report: &mut Value, m: &Machine) {
    report["phase"] = json!(m.phase());
    report["phase_period"] = json!(m.phase_period());
    report["startup_origin"] = json!(m.origin());
    report["nmi_polling"] = json!(m.nmi_polling());
    report["ppu_warmup"] = json!(m.ppu_warmup());
    report["pad_wiring"] = json!(m.pad_wiring());
    if let Some(mode) = m.pal_oam() {
        report["pal_oam"] = json!(mode);
    }
    report["mmc3_revision"] = json!(m.mmc3_revision());
    if let Some(board) = m.mmc3_board() {
        report["mmc3_board"] = board;
    }
    if report.get("region").is_none() {
        report["region"] = m.info()["region"].take();
    }
}

pub fn prepare(game: &Game, a: &Args) -> R<Machine> {
    let mut m = power_on(&game.rom, a)?;
    if let Some(file) = a.val("sram")
        && Path::new(file).exists()
    {
        m.set_sram(&read_bounded(file, forge_emulator::MAX_SRAM_BYTES)?)?
    }
    if let Some(file) = a.val("load-state") {
        m.load_state(&read_bounded(file, forge_emulator::MAX_STATE_BYTES)?)?
    }
    if a.has("soft-reset") {
        m.soft_reset();
    }
    if let Some(s) = a.val("pad") {
        m.pad(0, pad(s)?)
    }
    Ok(m)
}
fn replay_inputs(a: &Args) -> R<Vec<[u8; 2]>> {
    if let Some(path) = a.val("replay") {
        Ok(serde_json::from_str(&read(path.as_ref())?)?)
    } else {
        Ok(vec![])
    }
}

fn finish(a: &Args, value: Value) -> R<Value> {
    if let Some(out) = a.val("out") {
        write_json(out.as_ref(), &value)?;
        let mut status = json!({"output":out,"nmi":value.get("nmi"),"passed":value.get("passed"),"phase":value.get("phase")});
        if let Some(summary) = value.get("ntsc_vblank") {
            status["ntsc_vblank"] = summary.clone();
            status["counterexample"] = summary["first_failure"].clone();
        }
        Ok(status)
    } else {
        Ok(value)
    }
}

pub fn execute(a: &Args) -> R<Value> {
    let p = project::source(a)?;
    let outputs = [
        "out",
        "screenshot",
        "save-state",
        "sram",
        "record-av",
        "html",
    ]
    .into_iter()
    .filter_map(|k| a.val(k).map(PathBuf::from))
    .collect::<Vec<_>>();
    let mut game = Game::load(&p, a)?;
    let test_path = match a.val("tests") {
        Some(path) => PathBuf::from(path),
        None if a.cmd == "test" && p.with_extension("tests.json").try_exists()? => {
            p.with_extension("tests.json")
        }
        None => p.with_file_name("tests.json"),
    };
    if a.cmd == "test" {
        game.protected.push(test_path.clone());
    }
    game.protected.extend(
        ["load-state", "replay", "bus-config", "verify-av"]
            .into_iter()
            .filter_map(|k| a.val(k).map(PathBuf::from)),
    );
    output::preflight(game.protected.iter().map(PathBuf::as_path), &outputs)?;
    game.protected.extend(outputs);
    let frames = a.num("frames", if a.cmd == "profile" { 60 } else { 1 }, 36000)? as u32;
    if a.cmd == "profile" && a.val("phase") == Some("all") {
        return finish(a, ntsc::sweep(&game, a, frames)?);
    }
    let mut m = prepare(&game, a)?;
    if a.cmd == "profile" && a.has("strict") {
        if a.has("collect-branches") {
            return Err("E0210 --strict needs a timing profile without --collect-branches".into());
        }
        ntsc::require_ntsc(&m)?;
    }
    let mut value = match a.cmd.as_str() {
        "run" if a.has("record-av") || a.has("verify-av") => av::movie(&mut m, a, frames)?,
        "test" => testing::run(
            &game,
            &json_file(&test_path)?,
            test_path.parent().unwrap(),
            a,
            &mut m,
        )?,
        "inspect" => {
            let mut info = m.info();
            info["rom_bytes"] = json!(game.rom.len());
            info["header"] = json!(&game.rom[..16]);
            info["crc32"] = json!(format!("{:08x}", crc32fast::hash(&game.rom)));
            if a.has("memory-map") || a.has("symbols") {
                info["memory"] = game.map["memory"].clone();
                info["symbols"] = game.map["symbols"].clone();
                info["banks"] = game.map["banks"].clone()
            }
            if a.has("locals") {
                info["locals"] = game.map["locals"].clone();
            }
            info
        }
        "disasm" => {
            if a.has("offset") {
                let offset = a.num("offset", 16, game.rom.len())?;
                let len = a.num("length", 128, 65536)?.min(game.rom.len() - offset);
                json!(forge_asm::disassemble(
                    &game.rom[offset..offset + len],
                    a.num("origin", 32768, 65535)? as u16
                ))
            } else {
                m.disasm(
                    if let Some(n) = a.val("address") {
                        game.addr(n)?
                    } else {
                        m.cpu().pc
                    },
                    a.num("count", 32, 4096)? as u16,
                )
            }
        }
        "profile" if a.has("collect-branches") => {
            let inputs = replay_inputs(a)?;
            let mut profile = m.branch_profile(frames, &inputs)?;
            tag_timing(&mut profile, &m);
            profile
        }
        "profile" => {
            let markers = a
                .val("markers")
                .map(|s| s.split(',').map(|v| game.addr(v)).collect::<R<Vec<_>>>())
                .transpose()?
                .unwrap_or_default();
            let inputs = replay_inputs(a)?;
            let mut profile = if a.has("nmi-costs") {
                costs::replay(
                    &mut m,
                    frames,
                    &markers,
                    &inputs,
                    &game.map,
                    costs::pair_limit(a)?,
                )?
            } else {
                m.profile_replay(frames, &markers, &inputs)?
            };
            tag_timing(&mut profile, &m);
            ntsc::assess(&mut profile, &game.map, a.has("strict"), 1)?;
            analysis::attribute(&mut profile, &game.map);
            profile
        }
        "trace" if a.has("bus") || a.has("bus-config") => bus::trace(&game, &mut m, a)?,
        "trace" => m.trace(a.num("steps", 32, 65536)? as u32)?,
        _ => {
            if let Some(s) = a.val("watch") {
                let x = game.addr(s)?;
                m.watch(x, x, "rw", None)?
            }
            if let Some(n) = a.val("until").or(a.val("break")) {
                if !m.run_to_pc(
                    game.addr(n)?,
                    a.num("cycles", 30_000_000, 1_000_000_000)? as u64,
                )? {
                    return Err("execution budget exhausted".into());
                }
            } else if a.has("cycles") {
                m.run_cycles(a.num("cycles", 0, 1_000_000_000)? as u64)?
            } else if a.has("steps") || a.has("watch") {
                for _ in 0..a.num("steps", if a.has("watch") { 100000 } else { 1 }, 10_000_000)? {
                    m.step()?;
                    if let Some(hit) = m.hit() {
                        return Ok(json!({"watch":hit,"cpu":m.cpu()}));
                    }
                }
            } else if let Some(path) = a.val("replay") {
                let inputs: Vec<[u8; 2]> = serde_json::from_str(&read(path.as_ref())?)?;
                for [l, r] in inputs {
                    m.pad(0, l);
                    m.pad(1, r);
                    m.frames(1)?
                }
            } else if a.has("gui")
                || ![
                    "headless",
                    "json",
                    "jsonl",
                    "compact",
                    "ai",
                    "screenshot",
                    "frames",
                    "save-state",
                    "out",
                ]
                .iter()
                .any(|k| a.has(k))
            {
                let auto = game.rom[6] & 2 != 0 && !a.has("sram") && !a.has("load-state");
                let save = game.path.with_extension("sav");
                if auto {
                    output::preflight(
                        game.protected.iter().map(PathBuf::as_path),
                        std::slice::from_ref(&save),
                    )?;
                }
                if auto && save.is_file() {
                    m.set_sram(&read_bounded(&save, forge_emulator::MAX_SRAM_BYTES)?)?
                }
                let mut map = game.map.clone();
                if map.is_object() {
                    map["rom_path"] = json!(game.path)
                }
                crate::gui::show(&mut m, a.cmd == "debug", &map)?;
                if auto && !m.sram().is_empty() {
                    write(&save, m.sram())?
                }
            } else {
                m.frames(frames)?
            }
            let mut v = m.info();
            if a.cmd == "debug" {
                v["disassembly"] = m.disasm(m.cpu().pc, 16);
                v["history"] = m.history();
                v["calls"] = m.calls();
                v["call_frames"] = json!(m.call_frames());
            }
            v["frame_crc32"] = json!(format!("{:08x}", crc32fast::hash(m.rgba())));
            v["audio"] = json!(m.audio_stats());
            v
        }
    };
    if let Some(file) = a.val("html") {
        report::profile(file.as_ref(), &p, &value)?;
    }
    if let Some(meta) = game.map.get("cc65")
        && value.is_object()
    {
        value["cc65"] = meta.clone();
    }
    if let Some(path) = a.val("screenshot") {
        screenshot(&mut m, path.as_ref())?
    }
    if let Some(path) = a.val("save-state") {
        write(path.as_ref(), &m.state()?)?
    }
    if let Some(path) = a.val("sram")
        && a.cmd != "test"
        && value.get("passed") != Some(&Value::Bool(false))
    {
        write(path.as_ref(), m.sram())?
    }
    finish(a, value)
}
