//! FORGE6502 single-file offline driver.
use forge_emulator::Machine;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};
mod analysis;
mod av;
mod bus;
mod cart;
mod cc65;
mod cloudwake;
mod commands;
mod compare;
mod constraints;
mod costs;
mod gui;
mod native;
mod navigation;
mod output;
mod project;
mod report;
mod retired;
use output::write;
mod runtime;
mod server;
mod starter;
#[cfg(windows)]
mod studio;
mod testing;
type R<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const VERSION: &str = env!("CARGO_PKG_VERSION");
#[derive(Clone, Debug, Default)]
struct Args {
    cmd: String,
    pos: Vec<String>,
    flags: BTreeMap<String, String>,
}
impl Args {
    fn parse(mut args: impl Iterator<Item = String>) -> R<Self> {
        let mut out = Self {
            cmd: args.next().unwrap_or_else(|| "help".into()),
            ..Default::default()
        };
        // Windows Explorer passes a dropped cartridge as the first argument.
        // Preserve the spelling of the path, even if it starts with a dash.
        let cartridge = runtime::is_rom(Path::new(&out.cmd));
        if cartridge {
            out.pos.push(std::mem::replace(&mut out.cmd, "run".into()));
        }
        while let Some(arg) = args.next() {
            if arg == "--" {
                out.pos.extend(args);
                break;
            }
            if !arg.starts_with('-') {
                out.pos.push(arg);
                continue;
            }
            if arg.starts_with("-O") {
                project::opt(&arg)?;
                if out.flags.insert("opt".into(), arg).is_some() {
                    return Err("duplicate optimization level".into());
                }
                continue;
            }
            let (name, v) = arg
                .split_once('=')
                .map_or((arg.as_str(), None), |(n, v)| (n, Some(v)));
            let name = match name {
                "-o" => "out",
                "-h" => "help",
                n => n
                    .strip_prefix("--")
                    .ok_or_else(|| format!("unknown flag {n}"))?,
            };
            let val = match name {
                "json" | "jsonl" | "compact" | "ai" | "report" | "headless" | "release"
                | "allow-sensitive" | "allow-jam" | "battery" | "nes2" | "checks" | "all"
                | "help" | "stdio" | "memory-map" | "check" | "ast" | "ir" | "assembly"
                | "symbols" | "strict" | "gui" | "call-graph" | "cfg" | "dependencies"
                | "write" | "no-cache" | "collect-branches" | "locals" | "bus" | "soft-reset"
                | "native" | "deny-assumptions" | "effects" | "ppu-warmup" | "verify"
                | "nmi-costs" => {
                    if v.is_some() {
                        return Err(format!("unexpected value for --{name}").into());
                    }
                    String::new()
                }
                "out" | "html" | "mapper" | "submapper" | "region" | "prg" | "chr"
                | "mirroring" | "opcodes" | "opt" | "superopt" | "work" | "frames" | "cycles"
                | "steps" | "pad" | "until" | "watch" | "count" | "offset" | "limit"
                | "max-tokens" | "replay" | "markers" | "address" | "origin" | "length"
                | "screenshot" | "load-state" | "save-state" | "sram" | "artifacts" | "tests"
                | "options" | "symbol" | "emit" | "library" | "break" | "iterations" | "cache"
                | "window" | "max-length" | "lxa-mask" | "max-zp" | "max-ram" | "max-sram"
                | "max-prg" | "max-chr" | "max-prg-bank" | "max-chr-bank" | "memory-kib"
                | "time-ms" | "workers" | "verify-strategy" | "goal" | "profile-use"
                | "bus-config" | "cc65-dbg" | "cc65-lines" | "candidate-dbg" | "bus-capacity"
                | "bus-kind" | "access" | "phase" | "startup-origin" | "nmi-polling"
                | "mmc3-revision" | "record-av" | "verify-av" | "placement-search" | "pal-oam"
                | "pad-wiring" | "placement-profile" | "max-nmi-pairs" | "example" | "tab" => {
                    match v {
                        Some(s) => s.into(),
                        None => args
                            .next()
                            .ok_or_else(|| format!("--{name} needs a value"))?,
                    }
                }
                _ => return Err(format!("unknown option --{name}").into()),
            };
            if name == "emit" {
                if !matches!(
                    val.as_str(),
                    "ir" | "assembly" | "ast" | "cfg" | "call-graph" | "symbols" | "effects"
                ) {
                    return Err("unsupported --emit format".into());
                }
                out.flags.insert(val, String::new());
                continue;
            }
            if out.flags.insert(name.to_owned(), val).is_some() {
                return Err(format!("duplicate --{name}").into());
            }
        }
        if cartridge && out.pos.len() != 1 {
            return Err("Open one NES cartridge at a time".into());
        }
        Ok(out)
    }
    fn has(&self, k: &str) -> bool {
        self.flags.contains_key(k)
    }
    fn val(&self, k: &str) -> Option<&str> {
        self.flags.get(k).map(String::as_str)
    }
    fn num(&self, k: &str, default: usize, max: usize) -> R<usize> {
        let n = if let Some(s) = self.val(k) {
            num(s)?
        } else {
            default
        };
        if n > max {
            return Err(format!("--{k} exceeds {max}").into());
        }
        Ok(n)
    }
    fn arg(&self, i: usize) -> R<&str> {
        self.pos
            .get(i)
            .map(String::as_str)
            .ok_or_else(|| format!("{} needs argument {}", self.cmd, i + 1).into())
    }
    fn out(&self, default: PathBuf) -> PathBuf {
        self.val("out").map_or(default, PathBuf::from)
    }
}
fn num(s: &str) -> R<usize> {
    Ok(
        if let Some(h) = s.strip_prefix('$').or_else(|| s.strip_prefix("0x")) {
            usize::from_str_radix(h, 16)?
        } else {
            s.parse()?
        },
    )
}
fn write_json(p: &Path, v: &impl serde::Serialize) -> R<()> {
    write(p, &serde_json::to_vec_pretty(v)?)
}
fn read_bounded(p: impl AsRef<Path>, max: usize) -> R<Vec<u8>> {
    use std::io::Read;
    let p = p.as_ref();
    let info = fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
    if !info.is_file() || info.len() > max as u64 {
        return Err(format!("{} must be a regular file up to {max} bytes", p.display()).into());
    }
    let mut bytes = Vec::with_capacity(info.len() as usize);
    fs::File::open(p)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(format!("{} exceeds {max} bytes", p.display()).into());
    }
    Ok(bytes)
}
fn read(p: &Path) -> R<String> {
    Ok(String::from_utf8(read_bounded(p, 16 << 20)?)?)
}
fn json_file(p: &Path) -> R<Value> {
    Ok(serde_json::from_slice(&read_bounded(p, 64 << 20)?)?)
}
fn machine_error(e: &dyn std::error::Error) -> Value {
    json!({"code":"E9000","message":e.to_string(),"certainty":"error"})
}
fn diagnostic(e: &(dyn std::error::Error + 'static)) -> Value {
    if let Some(d) = e.downcast_ref::<project::SourceError>() {
        let mut v = json!(d);
        let s = d.diagnostic.span;
        if d.diagnostic.code == "E0010"
            && let Some(token) = d
                .diagnostic
                .message
                .strip_prefix("expected '")
                .and_then(|m| m.split_once('\''))
                .map(|p| p.0)
            && matches!(token, ")" | "]" | "}" | "{" | "(" | ":" | ";")
        {
            v["suggestion"] = json!(format!("insert {token} before this token"));
            v["edits"] = json!([{"file":d.file,"start":s.start,"end":s.start,"text":token}]);
        }
        return v;
    }
    if let Some(d) = e.downcast_ref::<forge_axiom::Diagnostic>() {
        return json!(d);
    }
    if let Some(d) = e.downcast_ref::<forge_asm::Error>() {
        return json!(d);
    }
    let mut d = machine_error(e);
    let msg = e.to_string();
    if let Some(code) = msg.split_whitespace().next()
        && code.len() == 5
        && code.starts_with('E')
        && code[1..].bytes().all(|x| x.is_ascii_digit())
    {
        d["code"] = json!(code)
    }
    d
}
fn driver(a: &Args) -> R<Value> {
    report::validate(a)?;
    if a.has("placement-profile") && !a.has("placement-search") {
        return Err("E3115 --placement-profile requires --placement-search".into());
    }
    if a.has("placement-search") {
        if !matches!(
            a.cmd.as_str(),
            "build"
                | "link"
                | "check"
                | "optimize"
                | "lint"
                | "analyze"
                | "context"
                | "bench"
                | "verify"
        ) || a.has("effects")
            || a.has("ast")
            || a.has("all")
        {
            return Err(
                "E3113 --placement-search requires a complete source build or object link".into(),
            );
        }
        project::placement_limit(a)?;
    }
    if a.has("native") && a.cmd != "disasm" {
        return Err("--native requires disasm".into());
    }
    let filters = ["bus-kind", "bus-capacity", "access"]
        .iter()
        .any(|k| a.has(k));
    if a.has("bus") && a.cmd == "compare" {
        if filters || a.has("bus-config") {
            return Err("compare --bus uses its own fixed transfer selection".into());
        }
    } else if a.has("bus") || a.has("bus-config") {
        if a.cmd != "trace" {
            return Err("use trace --bus to record physical transfers".into());
        }
    } else if filters {
        return Err("bus filters require trace --bus".into());
    }
    if a.has("record-av") || a.has("verify-av") {
        av::validate(a)?;
    }
    if a.has("tab") && a.cmd != "studio" {
        return Err("--tab requires studio".into());
    }
    if a.has("example") && !matches!(a.cmd.as_str(), "new" | "init") {
        return Err("--example requires new or init".into());
    }
    if a.has("verify") && a.cmd != "assets" {
        return Err("--verify requires assets, use forge verify for program verification".into());
    }
    if a.has("nmi-costs")
        && (!matches!(a.cmd.as_str(), "compare" | "profile") || a.has("collect-branches"))
    {
        return Err("E0210 --nmi-costs requires compare or a timing profile".into());
    }
    if a.has("max-nmi-pairs") {
        if !a.has("nmi-costs") {
            return Err("E0210 --max-nmi-pairs requires --nmi-costs".into());
        }
        costs::pair_limit(a)?;
    }
    if a.has("candidate-dbg") && a.cmd != "compare" {
        return Err("E8003 --candidate-dbg requires compare".into());
    }
    if a.cmd == "compare"
        && (a.has("cc65-dbg") || a.has("cc65-lines") || a.has("candidate-dbg"))
        && !a.has("nmi-costs")
    {
        return Err("E8003 use compare --nmi-costs with ld65 debug files".into());
    }
    if a.has("cc65-lines") && !a.has("cc65-dbg") && !a.has("candidate-dbg") {
        return Err("E8003 --cc65-lines requires a debug input".into());
    }
    if (a.has("cc65-dbg") || a.has("cc65-lines"))
        && !matches!(
            a.cmd.as_str(),
            "run" | "debug" | "test" | "profile" | "trace" | "inspect" | "disasm" | "compare"
        )
    {
        return Err("E8003 use --cc65-dbg when loading a .nes ROM".into());
    }
    if a.has("collect-branches") && (a.cmd != "profile" || a.has("markers")) {
        return Err("E0210 --collect-branches requires profile without --markers".into());
    }
    if a.has("profile-use") && matches!(a.cmd.as_str(), "compile" | "asm" | "lib" | "link") {
        return Err("E0210 --profile-use requires a whole AXIOM executable".into());
    }
    if a.has("help") {
        return Ok(json!(include_str!("../../../docs/cli.md")));
    }
    match a.cmd.as_str() {
        "--version" | "version" => Ok(
            json!({"name":"FORGE6502","version":VERSION,"arch":std::env::consts::ARCH,"protocol":1}),
        ),
        "help" | "-h" | "--help" => Ok(json!(include_str!("../../../docs/cli.md"))),
        #[cfg(windows)]
        "studio" => studio::launch(a),
        #[cfg(not(windows))]
        "studio" => Err(
            "Studio uses Windows. Use forge doc start for the portable command-line workflow."
                .into(),
        ),
        "serve" => {
            if !a.has("stdio") {
                return Err("use serve --stdio".into());
            }
            server::serve()?;
            Ok(Value::Null)
        }
        "assets" => {
            let input = Path::new(a.arg(0)?);
            let opts = a
                .val("options")
                .map(|p| json_file(p.as_ref()))
                .transpose()?
                .unwrap_or(json!({}));
            let protected = a.val("options").map(Path::new);
            assets(
                input,
                &a.out(input.with_file_name("build")),
                &opts,
                protected,
                a.has("verify"),
            )
        }
        "cart" => cart::cli(a),
        "compare" => compare::compare(
            a.arg(0)?.as_ref(),
            a.arg(1)?.as_ref(),
            a.arg(2)?.as_ref(),
            &a.out(
                a.pos
                    .get(3)
                    .map_or_else(|| PathBuf::from("build/comparison"), PathBuf::from),
            ),
            a,
        ),
        "disasm" if a.has("native") => native::export(a),
        "run" | "debug" | "test" | "profile" | "trace" | "inspect" | "disasm" => {
            runtime::execute(a)
        }
        _ => commands::execute(a),
    }
}

fn assets(
    input: &Path,
    destination: &Path,
    options: &Value,
    settings: Option<&Path>,
    verify: bool,
) -> R<Value> {
    if verify {
        Ok(forge_assets::verify(input, destination, options).map_err(|e| format!("E8002 {e}"))?)
    } else {
        Ok(
            forge_assets::run_protected(input, destination, options, settings.as_slice())
                .map_err(|e| format!("E8001 {e}"))?,
        )
    }
}
fn main() {
    let raw = std::env::args().skip(1).collect::<Vec<_>>();
    #[cfg(windows)]
    let mut raw = raw;
    #[cfg(windows)]
    if std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        if raw.is_empty() {
            raw.push("studio".into());
        } else if raw.len() == 1 && studio::is_project(&raw[0]) {
            raw.insert(0, "studio".into());
        }
    }
    let structured = raw.first().is_some_and(|s| s == "context")
        || raw
            .iter()
            .any(|s| matches!(s.as_str(), "--json" | "--jsonl" | "--ai" | "--compact"));
    let result = Args::parse(raw.into_iter()).and_then(|a| Ok((driver(&a)?, a)));
    let mut stdout = std::io::stdout().lock();
    match result {
        Ok((v, a)) => {
            let failed = v.get("passed") == Some(&Value::Bool(false))
                || a.has("strict")
                    && (v["mismatch_count"].as_u64().unwrap_or(0) > 0
                        || v["bus"]["mismatch_count"].as_u64().unwrap_or(0) > 0);
            if a.has("jsonl") && v.is_array() {
                for item in v.as_array().unwrap() {
                    if writeln!(stdout, "{item}").is_err() {
                        break;
                    }
                }
            } else if !v.is_null() {
                if !structured && v.is_string() {
                    let _ = writeln!(stdout, "{}", v.as_str().unwrap());
                } else if structured || a.cmd == "context" || a.has("max-tokens") {
                    let _ = writeln!(stdout, "{v}");
                } else {
                    let _ = writeln!(stdout, "{v:#}");
                }
            }
            if failed {
                std::process::exit(1)
            }
        }
        Err(e) => {
            if structured {
                let _ = writeln!(
                    stdout,
                    "{}",
                    json!({"ok":false,"diagnostics":[diagnostic(&*e)]})
                );
            } else {
                eprintln!("forge: {e}")
            }
            std::process::exit(1)
        }
    }
}
