use super::*;
mod locals;
mod locations;
pub use locals::linked_locals;
use locations::SourceMap;
#[derive(Debug, Serialize)]
pub struct SourceError {
    pub file: String,
    pub revision: Option<String>,
    #[serde(flatten)]
    pub diagnostic: forge_axiom::Diagnostic,
}
impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.file, self.diagnostic)
    }
}
impl std::error::Error for SourceError {}
use forge_asm::{Config, Image, Object, Policy};
use forge_axiom::{Opt, Options, Output};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Manifest {
    limits: BTreeMap<String, usize>,
    source: Option<String>,
    opcodes: Option<String>,
    opt: Option<String>,
    checks: Option<bool>,
    mapper: Option<String>,
    submapper: Option<u8>,
    prg: Option<usize>,
    chr: Option<usize>,
    region: Option<String>,
    mirroring: Option<String>,
    battery: Option<bool>,
    nes2: Option<bool>,
}
#[derive(Serialize, Deserialize)]
pub struct Unit {
    #[serde(skip)]
    sources: SourceMap,
    pub config: Config,
    pub object: Object,
    #[serde(default)]
    pub meta: Metadata,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Metadata {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub source_crc32: BTreeMap<String, String>,
    #[serde(default)]
    pub limits: BTreeMap<String, usize>,
    pub routines: Vec<constraints::Contract>,
    pub externs: BTreeMap<String, (Vec<forge_axiom::Ty>, Option<forge_axiom::Ty>)>,
    pub storage: BTreeMap<String, (u16, u16)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    local_debug: Vec<locals::Binding>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stack_views: BTreeMap<String, (u16, u16, forge_axiom::Span)>,
    pub needs_reset: bool,
}
impl Metadata {
    pub fn has_layout_checks(&self) -> bool {
        !self.limits.is_empty()
            || self.routines.iter().any(|r| {
                [
                    "stack",
                    "budget",
                    "cycles",
                    "ppu_by",
                    "oam_by",
                    "vblank",
                    "preserve",
                    "clobber",
                    "static_return",
                ]
                .iter()
                .any(|name| r.attrs.contains_key(*name))
            })
    }
    pub fn assumptions(&self) -> Vec<forge_axiom::Diagnostic> {
        self.routines
            .iter()
            .filter(|r| r.attrs.contains_key("assume"))
            .map(|r| forge_axiom::private_locals_warning(&r.name, r.span))
            .chain(
                self.stack_views
                    .iter()
                    .map(|(n, &(a, len, s))| forge_axiom::stack_reserved_warning(n, a, len, s)),
            )
            .collect()
    }
    pub fn check_assumptions(&self, a: &Args) -> R<()> {
        if a.has("deny-assumptions")
            && let Some(d) = self.assumptions().first()
        {
            return Err(format!("E0225 --deny-assumptions rejected {}", d.message).into());
        }
        Ok(())
    }
    fn collect(o: &Output) -> Self {
        let ir = &o.ir;
        let routines = ir
            .routines
            .iter()
            .filter(|r| !ir.flow.inlined_into.contains_key(&r.name))
            .map(|r| constraints::Contract {
                name: r.name.clone(),
                attrs: r.attrs.clone(),
                span: r.span,
                parameters: r.args.iter().map(|n| ir.symbols[n].ty).collect(),
                ret: r.ret,
                context: r.context,
            })
            .collect();
        let externs = ir
            .imports
            .values()
            .map(|f| {
                (
                    f.symbol.clone(),
                    (f.args.iter().map(|a| a.1).collect(), f.ret),
                )
            })
            .collect();
        let mut storage = BTreeMap::new();
        let mut stack_views = BTreeMap::new();
        let mut needs_reset = false;
        for slot in &ir.slots {
            let first = &ir.locals[slot.bindings[0]];
            storage.insert(first.symbol.clone(), (slot.addr, slot.bytes));
        }
        for (n, s) in &ir.symbols {
            if s.kind == "reg"
                && let Some(a @ 0x100..=0x1ff) = s.addr
            {
                stack_views.insert(n.clone(), (a, s.count.unwrap_or(1) * s.stride, s.span));
            }
            if matches!(s.kind.as_str(), "zp" | "ram" | "sram" | "param" | "packed") {
                storage.insert(
                    n.clone(),
                    (s.addr.unwrap(), s.count.unwrap_or(1) * s.stride),
                );
                needs_reset |= !s.init.is_empty();
            }
        }
        Self {
            source_crc32: BTreeMap::new(),
            local_debug: Vec::new(),
            limits: ir.limits.clone(),
            routines,
            externs,
            storage,
            stack_views,
            needs_reset,
        }
    }
}
pub struct Build {
    pub memory: forge_asm::MemoryMap,
    pub source: PathBuf,
    pub unit: Unit,
    pub ax: Option<Output>,
    pub image: Image,
    pub budgets: Vec<Value>,
    pub link: Option<Box<forge_asm::LinkAudit>>,
}

pub fn placement_profile(args: &Args) -> R<Option<forge_asm::PlacementProfile>> {
    let Some(file) = args.val("placement-profile") else {
        return Ok(None);
    };
    let data = read_bounded(file, 32 << 20)
        .map_err(|e| format!("E3115 cannot read placement profile {e}"))?;
    Ok(Some(serde_json::from_slice(&data).map_err(|e| {
        format!("E3115 invalid placement profile {e}")
    })?))
}

pub fn placement_limit(a: &Args) -> R<Option<usize>> {
    let Some(value) = a.val("placement-search") else {
        if a.has("placement-profile") {
            return Err("E3115 --placement-profile requires --placement-search".into());
        }
        return Ok(None);
    };
    let limit = num(value)
        .ok()
        .filter(|v| (1..=1_000_000).contains(v))
        .ok_or("E3113 --placement-search requires 1..1000000 gap probes")?;
    Ok(Some(limit))
}

// Preserve the original diagnostic code in placement rejection counts.
pub fn placement_error(err: Box<dyn std::error::Error>) -> forge_asm::Error {
    if let Some(e) = err.downcast_ref::<forge_asm::Error>() {
        return e.clone();
    }
    let info = diagnostic(err.as_ref());
    let code = info["code"].as_str().unwrap_or("E3113");
    let message = info["message"]
        .as_str()
        .unwrap_or("layout failed a source constraint");
    forge_asm::Error {
        code: code.into(),
        file: info["file"].as_str().unwrap_or("<link>").into(),
        line: info["span"]["line"].as_u64().unwrap_or(1) as usize,
        column: info["span"]["column"].as_u64().unwrap_or(1) as usize,
        message: message
            .strip_prefix(code)
            .unwrap_or(message)
            .trim_start()
            .to_owned(),
    }
}

/// Both the branch profile checksum and the final link use the same placement
/// rules. In particular neither may relax the executable fallthrough check.
fn link_source(
    obj: &Object,
    cfg: &Config,
    args: &Args,
    meta: &Metadata,
) -> R<(Image, Option<Box<forge_asm::LinkAudit>>)> {
    let objects = std::slice::from_ref(obj);
    if let Some(limit) = placement_limit(args)? {
        let check = |image: &Image, _: &[(usize, usize)]| {
            if !meta.limits.is_empty() {
                memory(image, cfg, &meta.limits, false).map_err(placement_error)?;
            }
            constraints::analyze(&meta.routines, image, &cfg.region).map_err(placement_error)?;
            Ok(())
        };
        let (image, audit) = if let Some(profile) = placement_profile(args)? {
            forge_asm::link_executable_with_search_profiled(objects, cfg, limit, &profile, check)?
        } else if meta.has_layout_checks() {
            forge_asm::link_executable_with_search_checked(objects, cfg, limit, check)?
        } else {
            forge_asm::link_executable_with_search(objects, cfg, limit)?
        };
        Ok((image, Some(Box::new(audit))))
    } else {
        Ok((forge_asm::link_executable(objects, cfg)?, None))
    }
}
/// A hardware budget is a hard constraint. A project or library requiring
/// a smaller budget cannot be silently weakened by a command-line override.
fn merge_budget(out: &mut BTreeMap<String, usize>, input: &BTreeMap<String, usize>) -> R<()> {
    for (k, &n) in input {
        if !forge_axiom::MEMORY_RESOURCES.contains(&k.as_str()) {
            return Err(format!("E0200 unknown memory limit {k}").into());
        }
        out.entry(k.clone())
            .and_modify(|x| *x = (*x).min(n))
            .or_insert(n);
    }
    Ok(())
}
pub fn budgets<'a>(
    args: &Args,
    sources: impl IntoIterator<Item = &'a BTreeMap<String, usize>>,
) -> R<BTreeMap<String, usize>> {
    let mut out = BTreeMap::new();
    for k in forge_axiom::MEMORY_RESOURCES {
        let flag = format!("max-{}", k.replace('_', "-"));
        if let Some(value) = args.val(&flag) {
            out.insert(
                k.to_owned(),
                num(value).map_err(|_| format!("E0200 expected byte count for --{flag}"))?,
            );
        }
    }
    for m in sources {
        merge_budget(&mut out, m)?;
    }
    Ok(out)
}
pub fn memory(
    image: &Image,
    cfg: &Config,
    limits: &BTreeMap<String, usize>,
    detail: bool,
) -> R<forge_asm::MemoryMap> {
    let map = if detail {
        image.memory_map(cfg)?
    } else {
        image.memory_summary(cfg)?
    };
    for (k, n) in [
        ("zp", map.zp.used),
        ("ram", map.ram.used),
        ("sram", map.sram.used),
        ("prg", map.prg.used),
        ("chr", map.chr.used),
        ("prg_bank", map.prg.max_bank_used),
        ("chr_bank", map.chr.max_bank_used),
    ] {
        if let Some(&limit) = limits.get(k)
            && n > limit
        {
            return Err(format!("E0201 {k} uses {n} bytes, exceeding the {limit}-byte limit by {}. Inspect the linked memory map or reduce allocation",n-limit).into());
        }
    }
    Ok(map)
}
pub const STDLIB: [(&str, &str); 10] = [
    ("std/frame.ax", include_str!("../../../stdlib/frame.ax")),
    ("std/nes.ax", include_str!("../../../stdlib/nes.ax")),
    ("std/sprites.ax", include_str!("../../../stdlib/sprites.ax")),
    ("std/vram.ax", include_str!("../../../stdlib/vram.ax")),
    (
        "std/vram_burst.ax",
        include_str!("../../../stdlib/vram_burst.ax"),
    ),
    ("std/mmc3.ax", include_str!("../../../stdlib/mmc3.ax")),
    ("std/sl5020b.ax", include_str!("../../../stdlib/sl5020b.ax")),
    ("std/vrc4a.ax", include_str!("../../../stdlib/vrc4a.ax")),
    (
        "std/mmc3_pages.ax",
        include_str!("../../../stdlib/mmc3_pages.ax"),
    ),
    (
        "std/mmc3_irq.ax",
        include_str!("../../../stdlib/mmc3_irq.ax"),
    ),
];
pub fn embedded(name: &str) -> Option<&'static str> {
    STDLIB
        .iter()
        .find_map(|(n, src)| (*n == name).then_some(*src))
}
pub fn out_path(path: &Path, ext: &str) -> PathBuf {
    path.parent()
        .unwrap_or(Path::new("."))
        .join("build")
        .join(path.file_name().unwrap_or_default())
        .with_extension(ext)
}
/// Paths read to build this program. Include a project manifest even when
/// implicit so an output name can never replace the build configuration.
pub fn inputs(path: &Path, unit: &Unit) -> Vec<PathBuf> {
    let mut dir = path.parent().unwrap_or(Path::new("."));
    if dir.ends_with("src") && !dir.join("Forge.toml").exists() {
        dir = dir.parent().unwrap_or(dir)
    }
    [path.to_owned(), dir.join("Forge.toml")]
        .into_iter()
        .chain(
            unit.object
                .dependencies
                .iter()
                .filter(|n| embedded(n).is_none())
                .map(PathBuf::from),
        )
        .collect()
}
fn mapper(s: &str) -> R<u16> {
    Ok(forge_asm::MAPPERS
        .iter()
        .find(|m| m.name == s || m.id.to_string() == s)
        .ok_or("invalid mapper")?
        .id)
}
pub fn opt(v: &str) -> R<Opt> {
    Ok(match v.trim_start_matches('-') {
        "O0" => Opt::O0,
        "O1" => Opt::O1,
        "O2" => Opt::O2,
        "O3" => Opt::O3,
        "Os" => Opt::Os,
        "Oz" => Opt::Oz,
        "Omax" => Opt::Omax,
        _ => return Err("expected -O0, -O1, -O2, -O3, -Os, -Oz or -Omax".into()),
    })
}
pub fn source(a: &Args) -> R<PathBuf> {
    let p = PathBuf::from(a.pos.first().map_or(".", String::as_str));
    if p.is_dir() {
        let m = manifest(&p)?;
        let path = p.join(
            m.source
                .as_deref()
                .unwrap_or(if p.join("src/main.ax").exists() {
                    "src/main.ax"
                } else {
                    "main.ax"
                }),
        );
        Ok(path)
    } else {
        Ok(p)
    }
}
fn manifest(p: &Path) -> R<Manifest> {
    let path = p.join("Forge.toml");
    if path.exists() {
        Ok(toml::from_str(std::str::from_utf8(&read_bounded(
            path,
            1 << 20,
        )?)?)?)
    } else {
        Ok(Manifest::default())
    }
}
pub fn flags(config: &mut Config, a: &Args) -> R<()> {
    if let Some(p) = a.val("opcodes") {
        config.policy = p.parse()?
    }
    for k in ["mapper", "submapper", "prg", "chr", "region", "mirroring"] {
        if let Some(v) = a.val(k) {
            match k {
                "mapper" => config.mapper = mapper(v)?,
                "submapper" => {
                    config.submapper = v.parse().map_err(|_| "E0239 expected a submapper number")?
                }
                "prg" => config.prg_kib = v.parse()?,
                "chr" => config.chr_kib = v.parse()?,
                "region" => config.region = v.into(),
                _ => config.mirroring = v.into(),
            }
        }
    }
    config.allow_sensitive = a.has("allow-sensitive");
    config.allow_jam = a.has("allow-jam");
    if a.has("nes2") {
        config.nes2 = true
    }
    if a.has("battery") {
        config.battery = true
    }
    Ok(())
}
mod overlays;
pub use overlays::Overlays;

/// A linked unit owns its generated branch targets and trap handler even
/// when it has a fixed cartridge address. Leave explicit assembly (including
/// embedded strings and bank changes) and AXIOM export names alone.
fn isolate_member(assembly: &str, name: &str, relocatable: bool) -> String {
    let prefix = format!("__member_{name}_ax");
    let mut native = false;
    let mut output = String::with_capacity(assembly.len());
    for line in assembly.lines() {
        match line {
            ".explicit" => native = true,
            ".endexplicit" => native = false,
            _ => {}
        }
        if native {
            output.push_str(line);
        } else if relocatable && line.starts_with(".bank ") {
            output.push_str(".segment CODE");
        } else if let Some((before, after)) = line.split_once("__ax")
            && (before.is_empty() || before.ends_with(' '))
            && {
                let symbol = after.trim_end_matches(':');
                matches!(symbol, "_fault" | "_rti")
                    || (!symbol.is_empty() && symbol.bytes().all(|b| b.is_ascii_digit()))
            }
        {
            output.push_str(before);
            output.push_str(&prefix);
            output.push_str(after);
        } else {
            output.push_str(line);
        }
        output.push('\n');
    }
    output
}

pub fn unit(path: &Path, a: &Args, src: &str) -> R<(Unit, Option<Output>)> {
    unit_with(path, a, src, &Overlays::default())
}
pub fn unit_with(
    path: &Path,
    a: &Args,
    src: &str,
    documents: &Overlays,
) -> R<(Unit, Option<Output>)> {
    unit_parsed(path, a, src, documents, None, &mut BuildTimer::default())
}
mod timings;
pub use timings::{BuildTimer, StageSamples, median_ns};
fn unit_parsed(
    path: &Path,
    a: &Args,
    src: &str,
    documents: &Overlays,
    frontend: Option<&mut forge_axiom::Frontend>,
    stages: &mut BuildTimer,
) -> R<(Unit, Option<Output>)> {
    let mut dir = path.parent().unwrap_or(Path::new("."));
    if dir.ends_with("src") && !dir.join("Forge.toml").exists() {
        dir = dir.parent().unwrap_or(dir)
    }
    let m = if a.cmd == "selftest" {
        Manifest::default()
    } else {
        manifest(dir)?
    };
    let name = path.to_str().ok_or("source path must be UTF-8")?;
    let policy = a
        .val("opcodes")
        .or(m.opcodes.as_deref())
        .map(str::parse::<Policy>)
        .transpose()?;
    let opt = opt(a
        .val("opt")
        .or(m.opt.as_deref())
        .unwrap_or(if a.has("release") { "O3" } else { "O2" }))?;
    let search = match a.val("superopt") {
        None => None,
        Some("off") => Some(0),
        Some("fast") => Some(128),
        Some("balanced") => Some(1024),
        Some("aggressive") => Some(16384),
        Some("exhaustive") => Some(65536),
        _ => return Err("expected off, fast, balanced, aggressive or exhaustive".into()),
    };
    if a.val("superopt") == Some("off") && a.has("work") {
        return Err("--superopt off cannot be combined with --work".into());
    }
    let search = a.val("work").map(str::parse).transpose()?.or(search);
    if search.is_some_and(|n| n > 65536) {
        return Err("search limit is 65536 candidates per window".into());
    }
    let options = Options {
        policy,
        opt,
        checks: a.has("checks") || m.checks.unwrap_or(false),
        search,
        limits: forge_axiom::crucible::Limits {
            workers: match a.num("workers", 1, 32)? {
                0 => return Err("--workers must be 1..32".into()),
                n => n,
            },
            verification: match a.val("verify-strategy") {
                None | Some("domain") => forge_axiom::crucible::Verification::Domain,
                Some("cpu") => forge_axiom::crucible::Verification::Cpu,
                _ => return Err("--verify-strategy expects domain or cpu".into()),
            },
            objective: match a.val("goal") {
                None | Some("balanced") => forge_axiom::crucible::Objective::Balanced,
                Some("speed") => forge_axiom::crucible::Objective::Speed,
                Some("size") => forge_axiom::crucible::Objective::Size,
                _ => return Err("--goal expects speed, size or balanced".into()),
            },
            window: a.num("window", 128, 128)?,
            length: a.num(
                "max-length",
                if a.val("superopt") == Some("exhaustive") {
                    2
                } else {
                    4
                },
                8,
            )?,
            cache: if a.has("no-cache") {
                None
            } else {
                a.val("cache").map(PathBuf::from)
            },
            max_states: a.num("memory-kib", 65536, 65536)?,
            max_ms: a.val("time-ms").map(str::parse).transpose()?,
            exhaustive: a.val("superopt") == Some("exhaustive"),
        },
    };
    if path.extension().is_some_and(|x| x == "ax") {
        let (text, mapping, mut deps) = expand(path, src, documents)?;
        stages.expanded_bytes = text.len();
        stages.mark("inputs");
        let locate = |e: forge_axiom::Diagnostic| -> Box<dyn std::error::Error> {
            let mut d = e;
            let mut file = name.to_owned();
            let mut revision = None;
            if let Some(loc) = mapping.location(d.span) {
                file = loc.file.to_owned();
                d.span = loc.span;
                revision = Some(loc.revision.to_owned());
            }
            Box::new(SourceError {
                file,
                revision,
                diagnostic: d,
            })
        };
        let standalone;
        let ast = if let Some(session) = frontend {
            session.parse(&text).map_err(locate)?
        } else {
            standalone = forge_axiom::parse(&text).map_err(locate)?;
            &standalone
        };
        // Manifest overrides belong to this request. Cached syntax contains
        // only settings explicitly written in the expanded source.
        stages.mark("parse");
        let mut target = ast.target.clone();
        for (k, value) in [
            ("mapper", m.mapper.clone()),
            ("submapper", m.submapper.map(|n| n.to_string())),
            ("region", m.region.clone()),
            ("mirroring", m.mirroring.clone()),
            ("prg", m.prg.map(|n| n.to_string())),
            ("chr", m.chr.map(|n| n.to_string())),
            ("battery", m.battery.map(|n| n.to_string())),
            ("nes2", m.nes2.map(|n| n.to_string())),
        ] {
            if let Some(v) = value {
                target.entry(k.into()).or_insert(v);
            }
            if let Some(v) = a.val(k) {
                let v = if k == "mapper" {
                    forge_asm::mapper(mapper(v)?).unwrap().name
                } else {
                    v
                };
                target.insert(k.into(), v.into());
            }
        }
        for k in ["battery", "nes2"] {
            if a.has(k) {
                target.insert(k.into(), "true".into());
            }
        }
        let extra = budgets(a, [&m.limits])?;
        let mut ir =
            forge_axiom::lower_configured(ast, &options, &extra, &target).map_err(locate)?;
        stages.mark("lower");
        forge_axiom::flow::optimize(&mut ir, ast).map_err(locate)?;
        stages.mark("optimize");
        let mut ax = forge_axiom::emit(ast, ir, &options).map_err(locate)?;
        stages.mark("emit");
        // The one root supplying vectors keeps the standalone private names.
        // Each other live unit has a unique first exported routine.
        if a.cmd == "compile"
            && ast.vectors.is_none()
            && ax
                .ir
                .routines
                .iter()
                .all(|r| !r.attrs.contains_key("reset"))
            && let Some(first) = ax.ir.routines.first()
        {
            let relocatable = ast.assembly.is_empty()
                && ast.globals.iter().all(|g| !g.attrs.contains_key("bank"))
                && ax.ir.routines.iter().all(|r| {
                    !r.attrs.contains_key("bank") && !forge_axiom::flow::has_native_code(&r.body)
                });
            ax.assembly = isolate_member(&ax.assembly, &first.name, relocatable);
        }
        let mut meta = Metadata::collect(&ax);
        if a.cmd == "compile" {
            meta.local_debug = locals::bindings(&ax.ir, &mapping);
        }
        meta.source_crc32 = mapping.revisions();
        meta.check_assumptions(a)?;
        flags(&mut ax.ir.config, a)?;
        if let Some(path) = a.val("profile-use") {
            if a.cmd == "compile" {
                return Err("E0210 apply profiles to complete AXIOM builds".into());
            }
            let input: forge_axiom::BranchProfile =
                serde_json::from_slice(&read_bounded(path, 16 << 20)?)
                    .map_err(|e| format!("E0210 invalid branch profile {e}"))?;
            let mut obj = forge_asm::assemble_generated(name, &ax.assembly, &ax.ir.config)?;
            storage(&mut obj, &meta, true)?;
            // Instruction feedback precedes frequency-weighted placement.
            // Its identity belongs to the unweighted build, before guiding.
            let mut unweighted = a.clone();
            unweighted.flags.remove("placement-profile");
            let (image, _) = link_source(&obj, &ax.ir.config, &unweighted, &meta)?;
            let checksum = format!("{:08x}", crc32fast::hash(&image.rom));
            if input.rom_crc32 != checksum {
                return Err(format!("E0211 profile is for {}, unmodified build is {checksum}. Recollect with the same options",input.rom_crc32).into());
            }
            ax.guide(&image, input)?;
            deps.insert(path.to_owned());
        }
        let config = &ax.ir.config;
        let location = |file: &str, line: usize, _column: usize| {
            if file != name {
                return None;
            }
            let s = ax.lines.get(line.checked_sub(1)?)?;
            let (file, ln) = mapping.original(s.line)?;
            Some((file.to_owned(), ln, s.column.max(1)))
        };
        stages.assembly_bytes = ax.assembly.len();
        stages.mark("metadata_and_feedback");
        let mut object =
            forge_asm::assemble_generated(name, &ax.assembly, config).map_err(|mut e| {
                if let Some((file, line, column)) = location(&e.file, e.line, e.column) {
                    e.file = file;
                    e.line = line;
                    e.column = column;
                }
                e
            })?;
        stages.mark("assemble");
        object.map_locations(location);
        object.dependencies.extend(deps);
        meta.source_crc32.extend(object.source_crc32.clone());
        storage(&mut object, &meta, true)?;
        Ok((
            Unit {
                sources: mapping,
                config: config.clone(),
                object,
                meta,
            },
            Some(ax),
        ))
    } else if matches!(path.extension().and_then(|e| e.to_str()), Some("asm" | "s")) {
        if a.has("profile-use") {
            return Err("E0210 branch feedback requires AXIOM".into());
        }
        // An export can specify cartridge geometry. A comment must never
        // grant permission for sensitive opcodes or an intentional halt.
        let mut config = forge_asm::native_config(src)?.unwrap_or_default();
        config.policy = match config.policy {
            Policy::Official => Policy::Official,
            _ => Policy::Stable,
        };
        if let Some(v) = m.mapper {
            config.mapper = mapper(&v)?
        }
        if let Some(v) = m.submapper {
            config.submapper = v
        }
        if let Some(v) = m.prg {
            config.prg_kib = v
        }
        if let Some(v) = m.chr {
            config.chr_kib = v
        }
        if let Some(v) = m.region {
            config.region = v
        }
        if let Some(v) = m.mirroring {
            config.mirroring = v
        }
        if let Some(v) = m.battery {
            config.battery = v
        }
        if let Some(v) = m.nes2 {
            config.nes2 = v
        }
        if let Some(v) = policy {
            config.policy = v
        }
        flags(&mut config, a)?;
        stages.assembly_bytes = src.len();
        stages.mark("inputs");
        let object = forge_asm::assemble(name, src, &config)?;
        stages.mark("assemble");
        Ok((
            Unit {
                sources: SourceMap::default(),
                config,
                meta: Metadata {
                    source_crc32: object.source_crc32.clone(),
                    limits: budgets(a, [&m.limits])?,
                    ..Metadata::default()
                },
                object,
            },
            None,
        ))
    } else {
        Err("expected .ax, .asm or .s source".into())
    }
}
/// Objects produced before allocation records were added had AXIOM
/// metadata but only numeric equates in the native object. Reconstitute
/// their reservations before archive selection, without charging them
/// a second time when reading new objects.
pub fn storage(object: &mut Object, meta: &Metadata, axiom: bool) -> R<()> {
    if !axiom && meta.routines.is_empty() && meta.storage.is_empty() && meta.externs.is_empty() {
        return Ok(());
    }
    if object.allocations().is_empty() {
        object.reserve_shared_ram("__ax_abi", 0xe0, 32)?;
        for (name, &(base, size)) in &meta.storage {
            object.reserve_ram(name, base, usize::from(size))?;
        }
        return Ok(());
    }
    let allocs = object.allocations();
    let mut declared = std::collections::BTreeSet::new();
    for item in allocs {
        let valid = match item.kind {
            forge_asm::SegmentKind::Fixed => {
                meta.storage.get(&item.name).is_some_and(|&(base, len)| {
                    item.start == usize::from(base)
                        && item.end == usize::from(base) + usize::from(len)
                })
            }
            forge_asm::SegmentKind::Shared => {
                item.name == "__ax_abi" && item.start == 0xe0 && item.end == 0x100
            }
            _ => false,
        };
        if !valid || !declared.insert(&item.name) {
            return Err(
                "E0202 AXIOM storage metadata differs from its object, recompile the source".into(),
            );
        }
    }
    if allocs.len() != meta.storage.len() + 1 {
        return Err("E0202 incomplete AXIOM memory layout, recompile the source".into());
    }
    Ok(())
}
pub fn build(path: &Path, a: &Args, src: &str) -> R<Build> {
    build_with(path, a, src, &Overlays::default())
}
pub fn build_with(path: &Path, a: &Args, src: &str, documents: &Overlays) -> R<Build> {
    build_parsed(path, a, src, documents, None)
}
pub fn build_parsed(
    path: &Path,
    a: &Args,
    src: &str,
    documents: &Overlays,
    frontend: Option<&mut forge_axiom::Frontend>,
) -> R<Build> {
    build_timed(
        path,
        a,
        src,
        documents,
        frontend,
        &mut BuildTimer::default(),
    )
}
pub fn build_timed(
    path: &Path,
    a: &Args,
    src: &str,
    documents: &Overlays,
    frontend: Option<&mut forge_axiom::Frontend>,
    stages: &mut BuildTimer,
) -> R<Build> {
    let (mut unit, ax) = unit_parsed(path, a, src, documents, frontend, stages)?;
    if let Some(file) = a.val("placement-profile") {
        unit.object.dependencies.extend([file.to_owned()]);
    }
    if let Some(o) = &ax
        && !o.ir.routines.iter().any(|r| r.attrs.contains_key("reset"))
        && !o.assembly.lines().any(|l| l.trim().starts_with(".vectors"))
    {
        return Err("E0152 executable requires @reset or explicit vectors".into());
    }
    stages.mark("bindings");
    let (image, link) = link_source(&unit.object, &unit.config, a, &unit.meta)?;
    stages.mark("link");
    let memory = memory(&image, &unit.config, &unit.meta.limits, a.has("memory-map"))?;
    let budgets = crate::constraints::analyze(&unit.meta.routines, &image, &unit.config.region)?;
    stages.mark("resources");
    Ok(Build {
        memory,
        source: path.to_owned(),
        unit,
        ax,
        image,
        budgets,
        link,
    })
}
impl Build {
    pub fn locals(&self) -> Vec<Value> {
        let Some(output) = &self.ax else {
            return vec![];
        };
        locals::bindings(&output.ir, &self.unit.sources)
            .iter()
            .map(|binding| json!(binding))
            .collect()
    }
    pub fn report(&self) -> Value {
        let c = &self.unit.config;
        let i = &self.image;
        let mut opcodes = BTreeMap::new();
        for l in i.listing.iter().filter(|l| l.code) {
            let op = forge_asm::opcode(l.bytes[0]);
            if op.stability != forge_asm::Stability::Official {
                *opcodes
                    .entry(format!(
                        "{:02X} {} {:?}",
                        op.byte, op.mnemonic, op.stability
                    ))
                    .or_insert(0u32) += 1;
            }
        }
        let local_usage=self.ax.as_ref().filter(|o|!o.ir.locals.is_empty()).map(|o|{
            let logical=o.ir.locals.iter().map(|l|usize::from(o.ir.symbols[&l.symbol].ty.bytes())).sum::<usize>();
            let occupied=o.ir.slots.iter().map(|s|usize::from(s.bytes)).sum::<usize>();
            let registers=o.ir.register_locals.values().map(BTreeMap::len).sum::<usize>();
            json!({"bindings":o.ir.locals.len(),"slots":o.ir.slots.len(),"logical_bytes":logical,
                "used_bytes":occupied,"register_bindings":registers,"bytes_shared":logical-occupied-registers})
        });
        let mut report = json!({
            "source":self.source,"target":c,
            "prg_used":i.prg_used,"prg_free":c.prg_kib*1024-i.prg_used,
            "chr_used":i.chr_used,"chr_free":c.chr_kib*1024-i.chr_used,
            "rom_bytes":i.rom.len(),"crc32":format!("{:08x}",crc32fast::hash(&i.rom)),
            "instructions":i.listing.iter().filter(|l|l.code).count(),
            "undocumented":opcodes,"warnings":i.warnings,
            "assumptions":self.unit.meta.assumptions(),
            "zp_free":self.memory.zp.free,"ram_free":self.memory.ram.free,"sram_free":self.memory.sram.free,
            "memory":self.memory,"limits":self.unit.meta.limits,"locals":local_usage,"constraints":self.budgets,
            "feedback":self.ax.as_ref().and_then(|o|o.feedback.as_ref()),
            "cache_hits":self.ax.as_ref().map(|o|o.cache_hits),
            "changes":self.ax.as_ref().map(|o|o.changes.len())
        });
        if let Some(audit) = &self.link {
            report["link"] = json!(audit);
        }
        report
    }
    pub fn save(&self, path: &Path) -> R<Value> {
        let mut report = self.report();
        report["output"] = json!(path);
        let mut outputs = vec![
            path.to_owned(),
            path.with_extension("map.json"),
            path.with_extension("report.json"),
            path.with_extension("debug.json"),
        ];
        if self.ax.is_some() {
            outputs.push(path.with_extension("generated.asm"))
        }
        if self.unit.config.policy == Policy::Experimental {
            outputs.push(path.with_extension("compatibility.json"))
        }
        let inputs = inputs(&self.source, &self.unit);
        output::preflight(inputs.iter().map(PathBuf::as_path), &outputs)?;
        write_json(&path.with_extension("map.json"), &self.image.symbols)?;
        write_json(&path.with_extension("report.json"), &report)?;
        let mut dbg = self.debug_info();
        dbg["memory"] = json!(self.image.memory_map(&self.unit.config)?);
        write_json(&path.with_extension("debug.json"), &dbg)?;
        if let Some(o) = &self.ax {
            write(&path.with_extension("generated.asm"), o.assembly.as_bytes())?;
        }
        if self.unit.config.policy == Policy::Experimental {
            write_json(
                &path.with_extension("compatibility.json"),
                &self.image.compatibility_report(&self.unit.config),
            )?
        }
        write(path, &self.image.rom)?;
        output::record(&self.source, path, "nes", &outputs)?;
        Ok(report)
    }
}
impl Build {
    pub fn debug_info(&self) -> Value {
        let mut dbg = debug_map(&self.image);
        dbg["memory"] = json!(self.memory);
        dbg["locals"] = json!(self.locals());
        dbg["source_crc32"] = json!(self.unit.meta.source_crc32);
        constraints::debug_vblank(&mut dbg, &self.budgets);
        dbg
    }
}
pub fn debug_map(i: &Image) -> Value {
    let rows = i
        .listing
        .iter()
        .filter(|l| l.code)
        .map(|l| {
            json!([
                l.offset,
                l.bank,
                l.addr,
                l.file,
                l.line,
                forge_asm::decode(&l.bytes, l.addr).map(|v| v.0),
                l.cycles,
                l.explicit,
                l.local_policy
            ])
        })
        .collect::<Vec<_>>();
    json!({"version":1,"crc32":crc32fast::hash(&i.rom),"symbols":i.symbols,"banks":i.symbol_banks,"instructions":rows})
}
type Expansion = (String, SourceMap, BTreeSet<String>);
fn expand(path: &Path, src: &str, documents: &Overlays) -> R<Expansion> {
    struct Progress<'a> {
        entry: &'a str,
        documents: &'a Overlays,
        remaining: usize,
        includes: usize,
    }
    fn go(
        path: &Path,
        src: &str,
        seen: &mut BTreeSet<PathBuf>,
        text: &mut String,
        lines: &mut SourceMap,
        deps: &mut BTreeSet<String>,
        state: &mut Progress<'_>,
    ) -> R<()> {
        state.remaining = state
            .remaining
            .checked_sub(src.len())
            .ok_or("E0154 included sources exceed 8 MiB")?;
        state.includes += 1;
        if state.includes > 1024 {
            return Err("E0154 include count exceeds 1024".into());
        }
        if seen.len() > 32 || !seen.insert(path.canonicalize().unwrap_or_else(|_| path.to_owned()))
        {
            return Err("E0153 cyclic or deeply nested include".into());
        }
        let name = path.to_string_lossy().into_owned();
        let index = lines.file(&name, src);
        let mut offset = 0;
        for (i, physical) in src.split_inclusive('\n').enumerate() {
            let start = offset;
            offset += physical.len();
            let line = physical
                .strip_suffix('\n')
                .map(|s| s.strip_suffix('\r').unwrap_or(s))
                .unwrap_or(physical);
            if let Some(t) = line
                .trim()
                .strip_prefix("include ")
                .map(str::trim)
                .and_then(|v| v.trim_end_matches(';').strip_prefix('"'))
                .and_then(|v| v.strip_suffix('"'))
            {
                if let Some(content) = embedded(t) {
                    deps.insert(t.into());
                    go(Path::new(t), content, seen, text, lines, deps, state)?;
                    continue;
                }
                let (nested, supplied) = state
                    .documents
                    .include(state.entry, &name, t)
                    .map_err(|e| format!("E0153 {name}:{} {e}", i + 1))?;
                deps.insert(nested.to_string_lossy().into_owned());
                let bytes;
                let content = if let Some(text) = &supplied {
                    text.as_ref()
                } else {
                    bytes = read_bounded(&nested, state.remaining)?;
                    std::str::from_utf8(&bytes)?
                };
                go(&nested, content, seen, text, lines, deps, state)?;
            } else {
                if text.len() + line.len() >= 4194304 || lines.len() >= 262_144 {
                    return Err("E0154 expanded AXIOM source exceeds 4 MiB or 262144 lines".into());
                }
                lines.line(index, i + 1, start, text.len(), line.len());
                text.push_str(line);
                text.push('\n');
            }
        }
        seen.remove(&path.canonicalize().unwrap_or_else(|_| path.to_owned()));
        Ok(())
    }
    let (mut s, mut m, mut d) = (String::new(), SourceMap::default(), BTreeSet::new());
    let mut state = Progress {
        entry: path.to_str().ok_or("invalid AXIOM path")?,
        documents,
        remaining: 8 << 20,
        includes: 0,
    };
    go(
        path,
        src,
        &mut BTreeSet::new(),
        &mut s,
        &mut m,
        &mut d,
        &mut state,
    )?;
    Ok((s, m, d))
}
pub fn expanded(path: &Path, src: &str) -> R<String> {
    expanded_with(path, src, &Overlays::default())
}
pub fn expanded_with(path: &Path, src: &str, documents: &Overlays) -> R<String> {
    Ok(expand(path, src, documents)?.0)
}
