//! Probe protocol. One client, ordered requests and bounded history.
use super::*;
use project::Build;
use runtime::Game;
use std::{
    collections::VecDeque,
    io::{BufRead, Read},
};
const LIMIT: usize = 1_048_576;
mod cache;
#[cfg(test)]
mod cache_checks;
mod documents;
mod frames;
mod nmi;
mod stepping;
struct Cache {
    documents: project::Overlays,
    virtual_source: bool,
    path: PathBuf,
    text: String,
    args: BTreeMap<String, String>,
    inputs: Option<cache::Inputs>,
    build: Build,
}
impl Cache {
    fn valid(&self, p: &Path, s: &str, args: &Args) -> bool {
        self.path.as_os_str() == p.as_os_str()
            && self.text == s
            && self.args == args.flags
            && self.inputs.as_ref().is_some_and(|inputs| inputs.valid(p))
    }
}
#[derive(Default)]
struct Session {
    cache: Option<Cache>,
    frontend: forge_axiom::Frontend,
    machine: Option<Probe>,
}
struct Probe {
    startup: Args,
    game: Game,
    m: Machine,
    checkpoints: VecDeque<frames::Checkpoint>,
    stops: BTreeMap<u16, String>,
    snapshots: BTreeMap<String, forge_emulator::Snapshot>,
    listing: BTreeMap<usize, Value>,
}
fn count(v: &Value, key: &str, default: usize, max: usize) -> R<usize> {
    if let Some(x) = v.get(key) {
        let n = x.as_u64().ok_or("expected unsigned integer")?;
        if n > max as u64 {
            return Err(format!("{key} exceeds {max}").into());
        }
        Ok(n as usize)
    } else {
        Ok(default)
    }
}
fn field<'a>(v: &'a Value, k: &str) -> R<&'a str> {
    v[k].as_str()
        .ok_or_else(|| format!("expected string '{k}'").into())
}
fn revision(src: &str) -> String {
    format!("{:08x}", crc32fast::hash(src.as_bytes()))
}
fn apply_edits(src: &str, v: &Value) -> R<String> {
    if field(v, "revision")? != revision(src) {
        return Err("E9002 source revision changed, request source again".into());
    }
    let mut out = String::new();
    let mut last = 0;
    let changes = v["edits"].as_array().ok_or("edits array required")?;
    if changes.is_empty() || changes.len() > 1024 {
        return Err("expected 1 through 1024 edits".into());
    }
    for change in changes {
        let start = count(change, "start", usize::MAX, src.len())?;
        let end = count(change, "end", usize::MAX, src.len())?;
        if last > start || start > end || !src.is_char_boundary(start) || !src.is_char_boundary(end)
        {
            return Err("E9003 edits require ordered nonoverlapping UTF-8 byte ranges".into());
        }
        out.push_str(&src[last..start]);
        out.push_str(field(change, "text")?);
        last = end;
    }
    out.push_str(&src[last..]);
    if out.len() > 4 * LIMIT {
        return Err("edited source exceeds 4 MiB".into());
    }
    Ok(out)
}
fn page(v: &Value, rows: Vec<Value>) -> R<Value> {
    let offset = count(v, "offset", 0, usize::MAX)?;
    let n = count(v, "limit", 32, 2048)?;
    let total = rows.len();
    Ok(
        json!({"total":total,"offset":offset,"items":rows.into_iter().skip(offset).take(n).collect::<Vec<_>>()}),
    )
}
impl Probe {
    fn new(game: Game, startup: Args) -> R<Self> {
        let m = runtime::power_on(&game.rom, &startup)?;
        let mut listing = BTreeMap::new();
        if let Some(lines) = game.map["instructions"].as_array() {
            for l in lines {
                if let Some(offset) = l[0].as_u64() {
                    listing.insert(offset as usize, l.clone());
                }
            }
        }
        Ok(Self {
            startup,
            game,
            m,
            listing,
            checkpoints: VecDeque::new(),
            stops: BTreeMap::new(),
            snapshots: BTreeMap::new(),
        })
    }
    fn address(&self, v: &Value) -> R<u16> {
        if let Some(n) = v["address"].as_u64() {
            Ok(n.try_into()?)
        } else {
            self.game.addr(field(v, "address")?)
        }
    }
    fn here(&self) -> Option<&Value> {
        self.listing
            .get(&(self.m.prg_offset(self.m.cpu().pc)? + 16))
    }
    fn checkpoint(&mut self, replayable: bool) -> R<()> {
        let data = self.m.debug_checkpoint()?;
        if data.retained_bytes() > 32 * LIMIT {
            return Err("checkpoint exceeds 32 MiB".into());
        }
        while self.checkpoints.len() >= 32
            || self
                .checkpoints
                .iter()
                .map(|c| c.data.retained_bytes())
                .sum::<usize>()
                + data.retained_bytes()
                > 32 * LIMIT
        {
            self.checkpoints.pop_front();
        }
        self.checkpoints.push_back(frames::Checkpoint {
            data,
            at: self.m.instructions(),
            replayable,
        });
        Ok(())
    }
    fn status(&self) -> Value {
        json!({"startup_origin":self.m.origin(),"pal_oam":self.m.pal_oam(),"pad_wiring":self.m.pad_wiring(),"ppu_warmup":self.m.ppu_warmup(),"ppu_write_inhibit":self.m.ppu_write_inhibit(),"nmi_polling":self.m.nmi_polling(),"mmc3_revision":self.m.mmc3_revision(),"mmc3_board":self.m.mmc3_board(),"phase":self.m.phase(),"phase_period":self.m.phase_period(),"cpu":self.m.cpu(),"location":self.here(),"checkpoints":self.checkpoints.len(),"pads":self.m.pads()})
    }
    fn watch_hit(&mut self) -> Option<(&'static str, Value)> {
        let logical = self.m.hit();
        if let Some(bus) = self.m.bus_hit() {
            let mut event = json!(bus);
            if let Some(other) = logical {
                event["logical"] = other;
            }
            Some(("bus", event))
        } else {
            logical.map(|x| ("watch", x))
        }
    }
    fn stop_row(&mut self) -> Option<Value> {
        let (reason, hit) = self.watch_hit()?;
        let mut row = self.status();
        row["reason"] = json!(reason);
        row["hit"] = hit;
        Some(row)
    }
    fn watching(&self) -> bool {
        !self.m.watchpoints().is_empty()
            || self
                .m
                .bus_config()
                .is_some_and(|c| c.filters.iter().any(|f| f.stop))
    }
    fn advance(&mut self, frames: Option<u32>, cycles: u64) -> R<Option<Value>> {
        if !self.watching() {
            if let Some(n) = frames {
                self.m.frames(n)?
            } else {
                self.m.run_cycles(cycles)?
            }
        } else {
            let start = self.m.cpu();
            loop {
                let now = self.m.cpu();
                if frames.map_or_else(
                    || now.cycles - start.cycles >= cycles,
                    |n| now.frame - start.frame >= u64::from(n),
                ) {
                    break;
                }
                self.m.step()?;
                if let Some(stop) = self.stop_row() {
                    return Ok(Some(stop));
                }
            }
        }
        Ok(None)
    }
    fn run(&mut self, v: &Value, method: &str) -> R<Value> {
        let start = self.m.cpu();
        let start_depth = self.m.call_depth();
        let budget = count(v, "budget", 1_000_000, 100_000_000)? as u64;
        let mut source = (method == "source_step")
            .then(|| stepping::SourceGoal::new(self, v))
            .transpose()?;
        let target = if method == "until" {
            Some(self.address(v)?)
        } else {
            None
        };
        let cursor = if method == "cursor" {
            let file = field(v, "file")?;
            let line = count(v, "line", usize::MAX, 4 * LIMIT)?;
            let pcs = self
                .listing
                .iter()
                .filter_map(|(off, l)| {
                    (l[4] == line
                        && l[3]
                            .as_str()
                            .is_some_and(|f| navigation::same_document(f, file)))
                    .then_some(*off)
                })
                .collect::<std::collections::BTreeSet<_>>();
            if pcs.is_empty() {
                return Err("unavailable source line or optimized-away instructions".into());
            }
            Some(pcs)
        } else {
            None
        };
        let mut reason = "budget";
        let mut hit = Value::Null;
        let scanline = if method == "scanline" {
            Some(count(v, "line", usize::MAX, 311)? as u64)
        } else {
            None
        };
        self.checkpoint(true)?;
        while self.m.cpu().cycles - start.cycles < budget {
            let before = source.as_ref().map(|_| navigation::Site::here(&self.m));
            self.m.step()?;
            let c = self.m.cpu();
            if let Some((stop, x)) = self.watch_hit() {
                hit = x;
                reason = stop;
                break;
            }
            if let Some(cond) = self.stops.get(&c.pc)
                && (cond.is_empty() || self.m.evaluate(cond)? != 0)
            {
                reason = "breakpoint";
                break;
            }
            if match method {
                "source_step" => source.as_mut().unwrap().reached(self, before.unwrap()),
                "over" => self.m.call_depth() <= start_depth,
                "out" if start_depth > 0 => self.m.call_depth() < start_depth,
                "out" => c.sp == start.sp.wrapping_add(2),
                "cursor" => self
                    .m
                    .prg_offset(c.pc)
                    .is_some_and(|offset| cursor.as_ref().unwrap().contains(&(offset + 16))),
                "until" => {
                    Some(c.pc) == target
                        && v["bank"]
                            .as_u64()
                            .is_none_or(|n| self.here().is_some_and(|l| l[1] == n))
                }
                "scanline" => Some(c.scanline as u64) == scanline,
                _ => false,
            } {
                reason = "target";
                break;
            }
        }
        let mut row = self.status();
        row["reason"] = json!(reason);
        row["hit"] = hit;
        Ok(row)
    }
    fn request(&mut self, v: &Value, method: &str) -> R<Value> {
        match method {
            "cpu" => return Ok(self.status()),
            "info" => return Ok(self.m.info()),
            "frame_digest" => return Ok(json!(self.m.frame_digest())),
            "audio_stats" => return Ok(json!(self.m.audio_stats())),
            "mapper" => return Ok(self.m.mapper_info()),
            "stops" => {
                return Ok(
                    json!({"breakpoints":self.stops,"watchpoints":self.m.watchpoints(),"bus":self.m.bus_config()}),
                );
            }
            "bus_config" => {
                if let Some(value) = v.get("config") {
                    let cfg = if value.is_null() {
                        None
                    } else {
                        Some(bus::config(&self.game, value.clone())?)
                    };
                    self.m.set_bus_trace(cfg)?;
                }
                return Ok(json!(self.m.bus_config()));
            }
            "bus_clear" => {
                self.m.clear_bus_events();
                return Ok(self.m.bus_events(0, 0));
            }
            "bus_events" => {
                return Ok(self.m.bus_events(
                    count(v, "after", 0, usize::MAX)? as u64,
                    count(v, "limit", 256, 4096)?,
                ));
            }
            "watches" => {
                if let Some(specs) = v.get("items") {
                    self.m.set_watchpoints(&serde_json::from_value::<
                        Vec<forge_emulator::Watchpoint>,
                    >(specs.clone())?)?;
                }
                return Ok(json!(self.m.watchpoints()));
            }
            "history" => return Ok(self.m.history()),
            "source_listing" => {
                let offset = count(v, "offset", 0, usize::MAX)?;
                let n = count(v, "limit", 32, 2048)?;
                let items = self
                    .listing
                    .values()
                    .skip(offset)
                    .take(n)
                    .cloned()
                    .collect::<Vec<_>>();
                return Ok(json!({"offset":offset,"total":self.listing.len(),"items":items}));
            }
            "nmi_history" | "nmi_costs" | "reverse_nmi" => return self.nmi_request(method, v),
            "source_history" | "reverse_source" => {
                return self.source_history(v, method == "reverse_source");
            }
            "calls" => return Ok(self.m.calls()),
            "call_frames" => return self.call_frames(v),
            "disasm" => {
                return Ok(self.m.disasm(
                    if v.get("address").is_some() {
                        self.address(v)?
                    } else {
                        self.m.cpu().pc
                    },
                    count(v, "count", 16, 1024)? as u16,
                ));
            }
            "memory" => {
                let addr = self.address(v)?;
                let n = count(v, "count", 1, 4096)?;
                let space = v["space"].as_str().unwrap_or("cpu");
                let size = match space {
                    "cpu" => 65536,
                    "ppu" => 16384,
                    "oam" => 256,
                    _ => return Err("unknown memory space".into()),
                };
                if addr as usize + n > size {
                    return Err("memory request out of bounds".into());
                }
                return Ok(json!(
                    (0..n)
                        .map(|i| {
                            let x = addr + i as u16;
                            match space {
                                "ppu" => self.m.ppu_peek(x),
                                "oam" => self.m.oam(x as u8),
                                _ => self.m.peek(x),
                            }
                        })
                        .collect::<Vec<_>>()
                ));
            }
            "breakpoint" => {
                let addr = self.address(v)?;
                let cond = v["condition"].as_str().unwrap_or("");
                if cond.len() > 256 || (self.stops.len() >= 512 && !self.stops.contains_key(&addr))
                {
                    return Err("breakpoints limited to 512 entries and 256-byte conditions".into());
                }
                if !cond.is_empty() {
                    self.m.evaluate(cond)?;
                }
                if v["remove"] == true {
                    self.stops.remove(&addr);
                } else {
                    self.stops.insert(addr, cond.to_string());
                }
                return Ok(json!(self.stops));
            }
            "watch" => {
                let x = self.address(v)?;
                self.m.watch(
                    x,
                    count(v, "end", x as usize, 65535)? as u16,
                    v["access"].as_str().unwrap_or("rw"),
                    v["condition"].as_str(),
                )?;
            }
            "clear" => {
                self.stops.clear();
                self.m.clear_watches();
                self.m.set_bus_trace(None)?;
            }
            "snapshot" => {
                let key = field(v, "name")?.to_string();
                if key.len() > 256 {
                    return Err("snapshot name exceeds 256 bytes".into());
                }
                if self.snapshots.len() >= 16 && !self.snapshots.contains_key(&key) {
                    return Err("16 snapshots maximum".into());
                }
                self.snapshots.insert(key, self.m.snapshot());
            }
            "diff" => {
                let before = self
                    .snapshots
                    .get(field(v, "name")?)
                    .ok_or("unknown snapshot")?;
                return Ok(self.m.diff_snapshot(
                    before,
                    count(v, "offset", 0, usize::MAX)?,
                    count(v, "limit", 32, 4096)?,
                )?);
            }
            "screenshot" => {
                runtime::screenshot(&mut self.m, field(v, "path")?.as_ref())?;
                return Ok(json!({"path":v["path"],"frame":self.m.cpu().frame}));
            }
            "save" => write(field(v, "path")?.as_ref(), &self.m.state()?)?,
            "reverse" => {
                let point = self.checkpoints.back().ok_or("no earlier checkpoint")?;
                self.m.restore_debug_checkpoint(&point.data)?;
                self.checkpoints.pop_back();
            }
            "reverse_step" | "reverse_call" => self.rewind(v, method == "reverse_call")?,
            "eval" => return Ok(json!(self.m.evaluate(field(v, "condition")?)?)),
            "run" | "until" | "over" | "out" | "cursor" | "source_step" | "scanline" => {
                return self.run(v, method);
            }
            _ => {
                self.checkpoint(matches!(
                    method,
                    "step" | "frames" | "cycles" | "trace" | "profile"
                ))?;
                match method {
                    "restore" => self.m.load_state(&read_bounded(
                        field(v, "path")?,
                        forge_emulator::MAX_STATE_BYTES,
                    )?)?,
                    "reset" => self.m.reset(),
                    "soft_reset" => self.m.soft_reset(),
                    "pad" => self.m.pad(
                        count(v, "port", 0, 1)? as u8,
                        runtime::pad(field(v, "buttons")?)?,
                    ),
                    "poke" => self
                        .m
                        .poke_ram(self.address(v)?, count(v, "value", 0, 255)? as u8)?,
                    "step" => {
                        for _ in 0..count(v, "count", 1, 1_000_000)? {
                            self.m.step()?;
                            if let Some(row) = self.stop_row() {
                                return Ok(row);
                            }
                        }
                    }
                    "replay" => {
                        let inputs: Vec<[u8; 2]> = serde_json::from_value(v["inputs"].clone())?;
                        if inputs.len() > 3600 {
                            return Err("3600 replay frames maximum".into());
                        }
                        for [a, b] in inputs {
                            self.m.pad(0, a);
                            self.m.pad(1, b);
                            if let Some(stop) = self.advance(Some(1), 0)? {
                                return Ok(stop);
                            }
                        }
                    }
                    "frames" => {
                        if let Some(stop) =
                            self.advance(Some(count(v, "count", 1, 3600)? as u32), 0)?
                        {
                            return Ok(stop);
                        }
                    }
                    "cycles" => {
                        if let Some(stop) =
                            self.advance(None, count(v, "count", 1, 100_000_000)? as u64)?
                        {
                            return Ok(stop);
                        }
                    }
                    "trace" => {
                        let n = count(v, "count", 32, 1024)? as u32;
                        if !self.watching() {
                            return Ok(self.m.trace(n)?);
                        }
                        let mut rows = vec![];
                        for _ in 0..n {
                            let mut row = self.m.trace(1)?[0].take();
                            if let Some((reason, hit)) = self.watch_hit() {
                                row["reason"] = json!(reason);
                                row["hit"] = hit;
                                rows.push(row);
                                break;
                            }
                            rows.push(row);
                        }
                        return Ok(Value::Array(rows));
                    }
                    "profile" => {
                        let frames = count(v, "frames", 60, 3600)? as u32;
                        let strict = v
                            .get("strict")
                            .map(|flag| flag.as_bool().ok_or("strict requires a boolean"))
                            .transpose()?
                            .unwrap_or(false);
                        if strict {
                            runtime::ntsc::require_ntsc(&self.m)?;
                        }
                        let attributed = v
                            .get("nmi-costs")
                            .map(|flag| flag.as_bool().ok_or("nmi-costs requires a boolean"))
                            .transpose()?
                            .unwrap_or(false);
                        if !attributed && v.get("max-nmi-pairs").is_some() {
                            return Err("max-nmi-pairs requires nmi-costs".into());
                        }
                        let mut p = if attributed {
                            let limit =
                                count(v, "max-nmi-pairs", costs::DEFAULT_PAIRS, costs::MAX_PAIRS)?;
                            costs::replay(&mut self.m, frames, &[], &[], &self.game.map, limit)?
                        } else {
                            self.m.profile(frames, &[])?
                        };
                        runtime::tag_timing(&mut p, &self.m);
                        runtime::ntsc::assess(&mut p, &self.game.map, strict, 1)?;
                        analysis::attribute(&mut p, &self.game.map);
                        if let Some((reason, hit)) = self.watch_hit() {
                            p["observed_hit"] = json!({"reason":reason,"hit":hit});
                        }
                        for k in ["frames", "nmis", "hotspots", "functions"] {
                            let rows = p[k].take();
                            if let Value::Array(arr) = rows {
                                p[k] = page(v, arr)?
                            }
                        }
                        if attributed {
                            // A response contains only the source IDs referenced
                            // on this page. Indexing is unchanged across pages.
                            let all = p["nmi_sources"].take();
                            let mut used = BTreeMap::new();
                            for n in p["nmis"]["items"].as_array().unwrap() {
                                for charge in n["line_costs"].as_array().unwrap() {
                                    let id = charge[0].as_u64().unwrap() as usize;
                                    used.insert(id, &all[id]);
                                }
                            }
                            p["nmi_sources"] = json!(used);
                        }
                        return Ok(p);
                    }
                    _ => {
                        self.checkpoints.pop_back();
                        return Err("unknown method".into());
                    }
                }
            }
        }
        Ok(self.status())
    }
}
impl Session {
    fn request(&mut self, v: &Value) -> R<Value> {
        if v["version"] != 1 {
            return Err("expected protocol version 1".into());
        }
        let method = field(v, "method")?;
        if method == "explain" {
            return commands::explain(field(v, "code")?);
        }
        if method == "cart" {
            return cart::protocol(v);
        }
        if method == "assets" {
            let input = Path::new(field(v, "path")?);
            let out = Path::new(field(v, "out")?);
            let verify = match field(v, "action")? {
                "verify" => true,
                "convert" => false,
                _ => return Err("assets action must be convert or verify".into()),
            };
            let file = v["options"].as_str().map(Path::new);
            let options = match v.get("options") {
                None => json!({}),
                Some(x) if x.is_object() => x.clone(),
                Some(Value::String(path)) => json_file(path.as_ref())?,
                _ => return Err("asset options must be a JSON object or a settings path".into()),
            };
            return assets(input, out, &options, file, verify);
        }
        if method == "version" {
            return driver(&Args {
                cmd: "version".into(),
                ..Default::default()
            });
        }
        if matches!(
            method,
            "build"
                | "check"
                | "compile"
                | "load"
                | "ast"
                | "ir"
                | "symbols"
                | "locals"
                | "type"
                | "analyze"
                | "test"
                | "context"
                | "optimizations"
                | "source"
                | "documents"
                | "locations"
                | "dependencies"
                | "effects"
                | "call_graph"
                | "listing"
                | "cfg"
                | "assembly"
                | "lint"
                | "symbol"
                | "edit"
                | "format"
        ) {
            // Debugger power-on settings are independent of the build cache.
            let mut startup = Args::default();
            if let Some(phase) = v.get("phase") {
                startup.flags.insert(
                    "phase".into(),
                    phase
                        .as_u64()
                        .ok_or("phase requires a nonnegative integer")?
                        .to_string(),
                );
            }
            if let Some(warmup) = v.get("ppu-warmup")
                && warmup.as_bool().ok_or("ppu-warmup requires a boolean")?
            {
                startup.flags.insert("ppu-warmup".into(), String::new());
            }
            for k in [
                "region",
                "lxa-mask",
                "startup-origin",
                "nmi-polling",
                "mmc3-revision",
                "pal-oam",
                "pad-wiring",
            ] {
                if let Some(option) = v.get(k) {
                    startup.flags.insert(
                        k.into(),
                        option
                            .as_str()
                            .ok_or_else(|| format!("{k} requires a string"))?
                            .to_owned(),
                    );
                }
            }
            let mut args = Args {
                cmd: method.into(),
                ..Default::default()
            };
            if v.get("path").is_none()
                && let Some(old) = &self.cache
            {
                args.flags = old.args.clone();
            }
            for k in [
                "opcodes",
                "opt",
                "superopt",
                "work",
                "workers",
                "memory-kib",
                "time-ms",
                "max-length",
                "window",
                "verify-strategy",
                "goal",
                "profile-use",
                "placement-search",
                "placement-profile",
                "max-zp",
                "max-ram",
                "max-sram",
                "max-prg",
                "max-chr",
                "max-prg-bank",
                "max-chr-bank",
            ] {
                if v.get(k).is_some_and(Value::is_null) {
                    args.flags.remove(k);
                } else if let Some(s) = v[k].as_str() {
                    args.flags.insert(k.into(), s.into());
                } else if let Some(n) = v[k].as_u64() {
                    args.flags.insert(k.into(), n.to_string());
                } else if v.get(k).is_some() {
                    return Err(format!("expected a string or number for {k}").into());
                }
            }
            if v.get("checks")
                .is_some_and(|x| !x.is_boolean() && !x.is_null())
            {
                return Err("checks requires a boolean".into());
            }
            if v["checks"] == false || v.get("checks").is_some_and(Value::is_null) {
                args.flags.remove("checks");
            }
            if v["checks"] == true {
                args.flags.insert("checks".into(), String::new());
            }
            if let Some(option) = v.get("deny-assumptions") {
                if option.is_null() || option == false {
                    args.flags.remove("deny-assumptions");
                } else if option == true {
                    args.flags.insert("deny-assumptions".into(), String::new());
                } else {
                    return Err("deny-assumptions needs a boolean".into());
                }
            }
            if v.get("path").is_some_and(|p| !p.is_string())
                || v.get("source").is_some_and(|s| !s.is_string())
            {
                return Err("E9004 path and source require strings".into());
            }
            if v.get("document").is_some() && !matches!(method, "source" | "format") {
                return Err("E9004 document requires source or format".into());
            }
            let path = v["path"]
                .as_str()
                .map(PathBuf::from)
                .or_else(|| self.cache.as_ref().map(|c| c.path.clone()))
                .unwrap_or_else(|| "main.ax".into());
            let old = self.cache.as_ref().filter(|_| v.get("path").is_none());
            let documents = documents::prepare(old, &path, method, v)?;
            if v.get("cc65-dbg").is_some() || v.get("cc65-lines").is_some() {
                if method != "load" || path.extension().is_none_or(|s| s != "nes") {
                    return Err("E8003 use cc65-dbg only on load with a .nes ROM".into());
                }
                for k in ["cc65-dbg", "cc65-lines"] {
                    if v.get(k).is_some() {
                        args.flags.insert(k.into(), field(v, k)?.into());
                    }
                }
            }
            if method == "load" && path.extension().is_some_and(|x| x == "nes") {
                let p = Probe::new(Game::load(&path, &args)?, startup)?;
                let mut info = p.status();
                if let Some(meta) = p.game.map.get("cc65") {
                    info["cc65"] = meta.clone();
                }
                self.machine = Some(p);
                return Ok(info);
            }
            let mut virtual_source = v["source"].is_string();
            let mut src = if v.get("document").is_some() {
                if v.get("source").is_some() {
                    return Err("E9004 omit source when reading a document".into());
                }
                documents::body(&path, field(v, "document")?, &documents)?
            } else if let Some(t) = v["source"].as_str() {
                t.to_string()
            } else if method == "source"
                && let Some(t) = path.to_str().and_then(project::embedded)
            {
                t.to_string()
            } else if v.get("path").is_none()
                && let Some(old) = self.cache.as_ref()
            {
                virtual_source = old.virtual_source;
                if virtual_source {
                    old.text.clone()
                } else {
                    read(&path)?
                }
            } else {
                read(&path)?
            };
            if method == "edit" {
                if v.get("source").is_some() {
                    return Err("edit applies to the current entry, omit source".into());
                }
                if v.get("edits").is_some() || v.get("documents").is_none() {
                    src = apply_edits(&src, v)?;
                    virtual_source = true;
                } else if v.get("revision").is_some() && field(v, "revision")? != revision(&src) {
                    return Err("E9002 entry revision changed, request source again".into());
                }
            }
            if method == "source" || method == "format" {
                let revision = revision(&src);
                if method == "format" {
                    src = forge_axiom::format_source(&src)?;
                }
                let mut result = documents::lines(v, &src)?;
                result["revision"] = json!(revision);
                result["bytes"] = json!(src.len());
                return Ok(result);
            }
            if method == "compile" {
                if args.has("placement-profile") {
                    return Err(
                        "E3115 clear placement-profile before compiling a relocatable object"
                            .into(),
                    );
                }
                let (unit, _) = project::unit_with(&path, &args, &src, &documents)?;
                let file = project::out_path(&path, "fobj");
                output::object(&path, &file, &unit)?;
                return Ok(
                    json!({"object":file,"exports":unit.object.exports(),"imports":unit.object.imports(),"relocations":unit.object.relocation_count(),"assumptions":unit.meta.assumptions()}),
                );
            }
            if method == "ast" {
                return Ok(json!(forge_axiom::parse(&project::expanded_with(
                    &path, &src, &documents
                )?)?));
            }
            let reused = self.cache.as_ref().is_some_and(|c| {
                c.virtual_source == virtual_source
                    && c.documents == documents
                    && c.valid(&path, &src, &args)
            });
            if !reused {
                let b = match project::build_parsed(
                    &path,
                    &args,
                    &src,
                    &documents,
                    Some(&mut self.frontend),
                ) {
                    Ok(b) => b,
                    Err(e) => {
                        // Never retain uncommitted edits after semantic or
                        // linker errors. The previous successful Build stays.
                        self.frontend = forge_axiom::Frontend::default();
                        return Err(e);
                    }
                };
                let inputs = cache::Inputs::capture(&path, &args, &documents, &b).ok();
                self.cache = Some(Cache {
                    documents,
                    virtual_source,
                    path: path.clone(),
                    text: src,
                    args: args.flags,
                    inputs,
                    build: b,
                });
            }
            let cache = self.cache.as_ref().unwrap();
            let b = &cache.build;
            let ax = || b.ax.as_ref().ok_or("requires AXIOM");
            match method {
                "load" | "test" => {
                    let map = b.debug_info();
                    let game = Game {
                        rom: b.image.rom.clone(),
                        map,
                        path: project::out_path(&path, "nes"),
                        protected: project::inputs(&path, &b.unit),
                    };
                    if method == "test" {
                        let mut m = runtime::power_on(&game.rom, &startup)?;
                        return testing::run(
                            &game,
                            &v["tests"],
                            path.parent().unwrap_or(Path::new(".")),
                            &startup,
                            &mut m,
                        );
                    }
                    let probe = Probe::new(game, startup)?;
                    let result = probe.status();
                    self.machine = Some(probe);
                    return Ok(result);
                }
                "lint" => return page(v, analysis::inspect(b)),
                "symbol" => {
                    let name = field(v, "name")?;
                    let address = b.image.symbols.get(name);
                    let bank = b.image.symbol_banks.get(name);
                    let decl = b.ax.as_ref().and_then(|o| o.ir.symbols.get(name));
                    let routine=b.ax.as_ref().and_then(|o|o.ir.routines.iter().find(|r|r.name==name)).map(|r|json!({"params":r.args,"return":r.ret,"context":r.context,"attributes":r.attrs,"location":r.span}));
                    let native = b.ax.as_ref().and_then(|o| o.ir.imports.get(name));
                    if address.is_none() && decl.is_none() && native.is_none() && routine.is_none()
                    {
                        return Err("symbol not found".into());
                    }
                    return Ok(
                        json!({"address":address,"bank":bank,"declaration":decl,"function":routine,"native":native,
                            "source_location":b.symbol_location(name),
                            "inlined_into":b.ax.as_ref().and_then(|o|o.ir.flow.inlined_into.get(name))}),
                    );
                }
                "cfg" => return page(v, constraints::cfg(&b.image).as_array().unwrap().clone()),
                "assembly" => return page(v, ax()?.assembly.lines().map(|l| json!(l)).collect()),
                "listing" => {
                    return page(
                        v,
                        project::debug_map(&b.image)["instructions"]
                            .as_array()
                            .unwrap()
                            .clone(),
                    );
                }
                "type" => {
                    return Ok(json!(
                        ax()?
                            .ir
                            .symbols
                            .get(field(v, "name")?)
                            .ok_or("unknown name")?
                    ));
                }
                "locals" => return page(v, b.locals()),
                "locations" => {
                    return Ok(b.locations(
                        count(v, "offset", 0, usize::MAX)?,
                        count(v, "limit", 32, 2048)?,
                    ));
                }
                "symbols" => {
                    return page(
                        v,
                        b.image
                            .symbols
                            .iter()
                            .filter(|(n, _)| !n.starts_with("__"))
                            .map(|(k, x)| json!([k, x]))
                            .collect(),
                    );
                }
                "ir" => return page(v, ax()?.ir.routines.iter().map(|r| json!(r)).collect()),
                "optimizations" => {
                    return page(v, ax()?.changes.iter().map(|c| json!(c)).collect());
                }
                "dependencies" => return Ok(json!(b.unit.object.dependencies)),
                "effects" => {
                    let ir = &ax()?.ir;
                    if v.get("name").is_some() {
                        let name = field(v, "name")?;
                        return Ok(json!(ir.effects(name).ok_or("unknown routine")?));
                    }
                    return page(
                        v,
                        ir.resources
                            .iter()
                            .map(|(name, direct)| json!({"name":name,"direct":direct}))
                            .collect(),
                    );
                }
                "documents" => return documents::list(cache, v),
                "call_graph" => return Ok(json!(ax()?.ir.call_graph)),
                _ => {
                    let mut result = if method == "build" {
                        b.save(&project::out_path(&path, "nes"))?
                    } else {
                        b.report()
                    };
                    result["cache_hit"] = json!(reused);
                    if !reused && b.ax.is_some() {
                        result["parse"] = json!(self.frontend.stats());
                    }
                    if cache.documents.buffers().next().is_some() {
                        result["include_buffers"] = json!(cache.documents.buffers().count());
                    }
                    result["revision"] = json!(revision(&self.cache.as_ref().unwrap().text));
                    if method == "analyze" {
                        let warnings = analysis::inspect(b);
                        result["diagnostic_count"] = json!(warnings.len());
                        result["diagnostic_counts"] = analysis::brief::histogram(&warnings);
                        result["diagnostics"] = page(v, warnings)?;
                        let frames = count(v, "frames", 0, 3600)? as u32;
                        if frames > 0 {
                            analysis::measure(
                                b,
                                frames,
                                count(v, "limit", 10, 256)?,
                                &mut result,
                                &startup,
                            )?;
                        }
                    }
                    if method == "context" {
                        let offset = count(v, "offset", 0, usize::MAX)?;
                        let limit = count(v, "limit", 32, 2048)?;
                        analysis::brief::context(b, &mut result, offset, limit, true);
                        let frames = count(v, "frames", 0, 3600)? as u32;
                        if frames > 0 {
                            analysis::measure(b, frames, limit.min(8), &mut result, &startup)?;
                        }
                    }
                    if method == "context"
                        || method == "analyze"
                            && (v["compact"] == true || v.get("max-tokens").is_some())
                    {
                        analysis::brief::fit(
                            &mut result,
                            count(v, "max-tokens", 4000, 64000)?,
                            v["compact"] == true,
                        )?;
                    }
                    return Ok(result);
                }
            }
        }
        self.machine
            .as_mut()
            .ok_or("load a game first")?
            .request(v, method)
    }
}
pub fn serve() -> R<()> {
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    let mut session = Session::default();
    loop {
        let mut bytes = vec![];
        if stdin
            .by_ref()
            .take(LIMIT as u64 + 1)
            .read_until(b'\n', &mut bytes)?
            == 0
        {
            break;
        }
        if bytes.len() > LIMIT && bytes.last() != Some(&b'\n') {
            stdin.skip_until(b'\n')?;
        }
        let mut id = Value::Null;
        let res = (|| -> R<Value> {
            if bytes.len() > LIMIT {
                return Err("request exceeds 1 MiB".into());
            }
            let v: Value = serde_json::from_slice(&bytes)?;
            if v["id"].to_string().len() > 256 {
                return Err("id too long".into());
            }
            id = v["id"].clone();
            session.request(&v)
        })();
        let msg = match res {
            Ok(r) => json!({"version":1,"id":id,"result":r}),
            Err(e) => json!({"version":1,"id":id,"error":diagnostic(&*e)}),
        };
        let mut encoded = serde_json::to_vec(&msg)?;
        if encoded.len() > LIMIT {
            encoded = serde_json::to_vec(
                &json!({"version":1,"id":id,"error":{"code":"E9001","message":"response exceeds 1 MiB, reduce limit"}}),
            )?
        }
        stdout.write_all(&encoded)?;
        stdout.write_all(b"\n")?;
        stdout.flush()?
    }
    Ok(())
}
