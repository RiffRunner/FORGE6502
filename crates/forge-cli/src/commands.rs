use super::*;
use project::*;
use std::time::Instant;
const GAME: &str = include_str!("../../../examples/lumen/main.ax");
const TESTS: &str = include_str!("../../../examples/lumen/tests.json");
fn game_template(mapper: &str) -> R<String> {
    let mut src = GAME.replace("mapper = nrom", &format!("mapper = {mapper}"));
    match mapper {
        "nrom" | "cnrom" | "mmc3" | "mmc1" => {}
        "mmc5" => {
            // Mapper 5 has four PRG slots in mode 3. Initialize all of them
            // before reading assets or enabling the PPU. 8x8 sprites use
            // the A register set for both background and sprites.
            let mut setup = String::from(
                "fn boot() {\n    asm {\n        lda #0\n        sta $2000\n        sta $2001\n        sta $5204\n        sta $5104\n        lda #3\n        sta $5100\n        sta $5101\n        lda #$44\n        sta $5105\n        lda #$80\n        sta $5114\n        lda #$81\n        sta $5115\n        lda #$BE\n        sta $5116\n        lda #$FF\n        sta $5117\n        lda #0\n        sta $5130\n",
            );
            for bank in 0..8 {
                setup.push_str(&format!("        lda #{bank}\n        sta $512{bank}\n"));
            }
            setup.push_str("    }");
            src = src
                .replace(
                    "prg = 32KiB",
                    "prg = 512KiB\n    nes2 = true\n    mirroring = vertical",
                )
                .replace("chr = 8KiB", "chr = 512KiB")
                .replace("fn boot() {", &setup);
        }
        "sl5020b" => {
            // SL-5020B uses an external latch that survives a soft reset.
            // Establish both halves explicitly before enabling rendering.
            let mut setup = String::from(
                "fn boot() {\n    asm {\n        lda #0\n        sta $2000\n        sta $2001\n        sta $E000\n        sta $4132\n        sta $A000\n",
            );
            for (reg, value) in [0, 2, 4, 5, 6, 7, 0, 1].iter().enumerate() {
                setup.push_str(&format!(
                    "        lda #{reg}\n        sta $8000\n        lda #{value}\n        sta $8001\n"
                ));
            }
            setup.push_str("    }");
            src = src
                .replace(
                    "prg = 32KiB",
                    "prg = 512KiB\n    nes2 = true\n    mirroring = vertical",
                )
                .replace("chr = 8KiB", "chr = 512KiB")
                .replace("fn boot() {", &setup);
        }
        "vrc4a" => {
            // Mapper 21:1 selects registers with CPU A1 and A2. The
            // complete nine-bit latches must be initialized on real chips.
            let mut setup = String::from(
                "fn boot() {\n    asm {\n        lda #0\n        sta $2000\n        sta $2001\n        sta $9004\n        sta $9000\n        sta $F004\n        sta $8000\n        lda #1\n        sta $A000\n",
            );
            for page in 0..8 {
                let port = 0xb000 + (page / 2) * 0x1000 + (page % 2) * 4;
                setup.push_str(&format!(
                    "        lda #{page}\n        sta ${port:04X}\n        lda #0\n        sta ${:04X}\n", port+2
                ));
            }
            setup.push_str("    }");
            src = src
                .replace(
                    "prg = 32KiB",
                    "prg = 256KiB\n    nes2 = true\n    submapper = 1\n    mirroring = vertical",
                )
                .replace("chr = 8KiB", "chr = 512KiB")
                .replace("fn boot() {", &setup);
        }
        "uxrom" | "axrom" => {
            // The last 240 bytes only pad the 49-tile atlas to a page.
            // Interleave loads and stores to fit CHR-RAM setup before the next NMI.
            let mut upload =
                String::from("    address = 0\n    address = 0\n    asm {\n        ldx #0\n");
            for base in [0, 256, 512] {
                upload.push_str(&format!("        chr_page_{base}:\n"));
                for _ in 0..8 {
                    upload.push_str(&format!(
                        "        lda lumen_chr+{base},x\n        sta $2007\n        inx\n"
                    ));
                }
                upload.push_str(&format!("        bne chr_page_{base}\n"));
            }
            upload.push_str("        chr_last:\n        lda lumen_chr+768,x\n        sta $2007\n        inx\n        cpx #16\n        bne chr_last\n    }\n    address = $3F");
            src = src
                .replace(
                    "@nmi",
                    if mapper == "uxrom" {
                        "@at($C400) @nmi"
                    } else {
                        "@at($8400) @nmi"
                    },
                )
                .replace("chr = 8KiB", "chr = 0KiB")
                .replace(".chr 0", "lumen_chr:")
                .replace("    address = $3F", &upload);
        }
        _ => return Err("unknown mapper".into()),
    }
    Ok(src)
}
fn init(a: &Args) -> R<Value> {
    let dir = PathBuf::from(if a.cmd == "new" {
        a.arg(0)?
    } else {
        a.pos.first().map_or(".", String::as_str)
    });
    if a.cmd == "new" && dir.exists() {
        return Err("destination already exists".into());
    }
    match a.val("example") {
        Some("mmc3") => return starter::mmc3(&dir, a),
        Some("canvas") => return starter::canvas(&dir, a),
        Some("startrail") => return starter::startrail(&dir, a),
        Some("glass") => return starter::glass(&dir, a),
        Some("cloudwake") => return cloudwake::create(&dir, a),
        Some("express") => return cloudwake::create_express(&dir, a),
        Some("views") => return cloudwake::create_views(&dir, a, false),
        Some("views-staged") => return cloudwake::create_views(&dir, a, true),
        Some("meridian") => return cloudwake::create_meridian(&dir, a),
        None | Some("lumen") => (),
        _ => {
            return Err(
                    "choose --example mmc3, startrail, canvas, glass, lumen, cloudwake, express, views, views-staged or meridian"
                    .into(),
            );
        }
    }
    let mapper = a.val("mapper").unwrap_or("nrom");
    let mapper = mapper
        .parse::<u16>()
        .ok()
        .and_then(forge_asm::mapper)
        .map_or(mapper, |m| m.name);
    let mut src = game_template(mapper)?;
    let mut extra = String::new();
    if a.has("nes2") && !matches!(mapper, "mmc5" | "sl5020b" | "vrc4a") {
        extra.push_str("\n    nes2 = true");
    }
    if let Some(value) = a.val("submapper") {
        let n: u8 = value
            .parse()
            .map_err(|_| "E0239 expected a submapper number")?;
        if mapper == "vrc4a" {
            if n != 1 {
                return Err("E0239 VRC4a requires NES 2.0 submapper 1".into());
            }
        } else {
            extra.push_str(&format!("\n    submapper = {n}"));
        }
    }
    if !extra.is_empty() {
        src = src.replacen("target nes {", &format!("target nes {{{extra}"), 1);
    }
    let path = dir.join("main.ax");
    if ["Forge.toml", "main.ax", "tests.json"]
        .iter()
        .any(|f| dir.join(f).exists())
    {
        return Err("project files already exist".into());
    }
    build(&path, a, &src)?;
    output::new_file(&path, src.as_bytes())?;
    output::new_file(&dir.join("tests.json"), TESTS.as_bytes())?;
    output::new_file(
        &dir.join("Forge.toml"),
        b"source = \"main.ax\"\nopcodes = \"stable\"\n",
    )?;
    Ok(json!({"project":dir,"entry":path,"mapper":mapper}))
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Archive {
    format: u32,
    library: forge_asm::Library,
    contracts: Vec<Metadata>,
}
fn verify_contracts<'a>(
    active: impl IntoIterator<Item = &'a Metadata>,
    image: &forge_asm::Image,
    region: &str,
) -> R<Vec<Value>> {
    let mut occupied = BTreeMap::new();
    let mut routines = vec![];
    let mut imports = BTreeMap::new();
    for meta in active {
        if meta.needs_reset && !meta.routines.iter().any(|r| r.attrs.contains_key("reset")) {
            return Err("E0196 initialized RAM in a separate module needs a reset handler in that unit. Use an explicit initialization call or include the source in the root unit".into());
        }
        for (name, &(address, len)) in &meta.storage {
            let end = address
                .checked_add(len)
                .filter(|_| len != 0)
                .ok_or("invalid storage reservation")?;
            if image.symbols.get(name) != Some(&address) {
                return Err("unresolved AXIOM memory reservation".into());
            }
            if let Some((_, (prior, old_end))) = occupied.range(..end).next_back()
                && *old_end > address
            {
                return Err(format!("E0197 {name} at ${address:04X} overlaps {prior}, choose distinct @at or @registers bases").into());
            }
            occupied.insert(address, (name, end));
        }
        for (target, sig) in &meta.externs {
            if let Some(previous) = imports.insert(target, sig)
                && previous != sig
            {
                return Err(format!("E0198 inconsistent native declarations for {target}").into());
            }
        }
        for r in &meta.routines {
            if !image.symbols.contains_key(&r.name) {
                return Err("unresolved AXIOM routine".into());
            }
            routines.push(r.clone());
        }
    }
    for r in &routines {
        if let Some((params, ret)) = imports.get(&r.name)
            && (params != &r.parameters
                || *ret != r.ret
                || !params.is_empty() && !r.attrs.contains_key("registers")
                || r.context != 1
                || ["switch", "reset", "nmi", "irq", "static_return"]
                    .iter()
                    .any(|k| r.attrs.contains_key(*k)))
        {
            return Err(format!(
                "E0198 incompatible signature or register convention for {}",
                r.name
            )
            .into());
        }
    }
    constraints::analyze(&routines, image, region)
}
pub(crate) fn link(a: &Args) -> R<Value> {
    let mut units = vec![];
    let mut remaining = 64 << 20;
    for file in &a.pos {
        let bytes = read_bounded(file, remaining)?;
        remaining -= bytes.len();
        let mut u: Unit = serde_json::from_slice(&bytes)?;
        storage(&mut u.object, &u.meta, false)?;
        units.push(u)
    }
    let mut cfg = units.first().ok_or("missing object")?.config.clone();
    flags(&mut cfg, a)?;
    let (objects, mut active): (Vec<_>, Vec<_>) =
        units.into_iter().map(|u| (u.object, u.meta)).unzip();
    if a.cmd == "lib" {
        let path = a.out("build/lib.flib".into());
        output::preflight(a.pos.iter().map(Path::new), std::slice::from_ref(&path))?;
        write(
            &path,
            &serde_json::to_vec(&Archive {
                format: 1,
                library: forge_asm::Library::new(objects),
                contracts: active,
            })?,
        )?;
        return Ok(json!({"library":path}));
    }
    let mut libs = vec![];
    let mut archived = vec![];
    if let Some(p) = a.val("library") {
        let data = read_bounded(p, remaining)?;
        if let Ok(mut archive) = serde_json::from_slice::<Archive>(&data) {
            if archive.format != 1 || archive.contracts.len() != archive.library.objects.len() {
                return Err("unsupported static library format".into());
            }
            for (obj, meta) in archive.library.objects.iter_mut().zip(&archive.contracts) {
                storage(obj, meta, false)?;
            }
            libs.push(archive.library);
            archived = archive.contracts;
        } else {
            libs.push(serde_json::from_slice(&data)?);
        }
    }
    let (img, selected, audit) = if let Some(limit) = placement_limit(a)? {
        let command_limits = budgets(a, std::iter::empty())?;
        let check = |image: &forge_asm::Image, selected: &[(usize, usize)]| {
            // Only live library members can contribute storage and ABI requirements.
            // Raw native archives have no AXIOM metadata.
            let live = active
                .iter()
                .chain(selected.iter().filter_map(|&(_, idx)| archived.get(idx)));
            let limits = budgets(a, live.clone().map(|m| &m.limits)).map_err(placement_error)?;
            if !limits.is_empty() {
                memory(image, &cfg, &limits, false).map_err(placement_error)?;
            }
            verify_contracts(live, image, &cfg.region).map_err(placement_error)?;
            Ok(())
        };
        let search = if let Some(profile) = placement_profile(a)? {
            forge_asm::link_with_search_profiled(&objects, &libs, &cfg, limit, &profile, check)
        } else if !command_limits.is_empty()
            || active
                .iter()
                .chain(&archived)
                .any(Metadata::has_layout_checks)
        {
            forge_asm::link_with_search_checked(&objects, &libs, &cfg, limit, check)
        } else {
            forge_asm::link_with_search(&objects, &libs, &cfg, limit)
        };
        search.map(|(img, audit)| (img, audit.selected.clone(), Some(audit)))
    } else if a.has("report") {
        forge_asm::link_with_audit(&objects, &libs, &cfg)
            .map(|(img, audit)| (img, audit.selected.clone(), Some(audit)))
    } else {
        forge_asm::link_with_selection(&objects, &libs, &cfg)
            .map(|(img, members)| (img, members, None))
    }
    .map_err(|mut e| {
        if e.code == "E3112"
            && e.message.contains("overlap")
            && active.iter().any(|m| !m.storage.is_empty())
        {
            e.code = "E0197".into();
        }
        e
    })?;
    if !archived.is_empty() {
        for (_, index) in selected {
            active.push(std::mem::take(&mut archived[index]));
        }
    }
    let mut assumptions = Vec::new();
    for meta in &active {
        meta.check_assumptions(a)?;
        assumptions.extend(meta.assumptions());
    }
    let contracts = verify_contracts(&active, &img, &cfg.region)?;
    let (bindings, usage) = linked_locals(&active)?;
    let limits = budgets(a, active.iter().map(|m| &m.limits))?;
    let map = memory(&img, &cfg, &limits, a.has("memory-map"))?;
    if a.cmd == "disasm" {
        let protected = a
            .pos
            .iter()
            .map(PathBuf::from)
            .chain(a.val("library").map(PathBuf::from))
            .collect();
        return crate::native::linked(a, &img, &cfg, protected);
    }
    let p = a.out("build/main.nes".into());
    let verification = img.verify(&cfg)?;
    output::preflight(
        a.pos
            .iter()
            .map(Path::new)
            .chain(a.val("library").map(Path::new))
            .chain(a.val("placement-profile").map(Path::new)),
        &[
            p.clone(),
            p.with_extension("map.json"),
            p.with_extension("debug.json"),
            p.with_extension("report.json"),
            p.with_extension("compatibility.json"),
        ],
    )?;
    write_json(&p.with_extension("map.json"), &img.symbols)?;
    let mut debug = debug_map(&img);
    constraints::debug_vblank(&mut debug, &contracts);
    let mut revisions = BTreeMap::new();
    let mut conflicts = std::collections::BTreeSet::new();
    for (file, checksum) in active.iter().flat_map(|m| &m.source_crc32) {
        if let Some(old) = revisions.insert(file, checksum)
            && old != checksum
        {
            conflicts.insert(file);
        }
    }
    revisions.retain(|name, _| !conflicts.contains(name));
    debug["source_crc32"] = json!(revisions);
    debug["locals"] = bindings;
    if !conflicts.is_empty() {
        debug["source_conflicts"] = json!(conflicts);
    }
    debug["memory"] = json!(img.memory_map(&cfg)?);
    write_json(&p.with_extension("debug.json"), &debug)?;
    let report = img.compatibility_report(&cfg);
    write_json(&p.with_extension("compatibility.json"), &report)?;
    let mut result = json!({"output":p,"target":cfg,"crc32":format!("{:08x}",crc32fast::hash(&img.rom)),"verification":verification,"prg_used":img.prg_used,"warnings":img.warnings,"constraints":contracts,"memory":map,"limits":limits});
    result["assumptions"] = json!(assumptions);
    result["locals"] = usage;
    if let Some(audit) = audit {
        result["link"] = serde_json::to_value(audit)?;
    }
    write_json(&p.with_extension("report.json"), &result)?;
    write(&p, &img.rom)?;
    Ok(result)
}
const CODES: &str = include_str!("../../../docs/diagnostics.md");
// Keep the notices with the executable even when it is distributed on its own.
pub(crate) const LICENSES: &str = concat!(
    include_str!("../../../LICENSING.md"),
    "\n## MIT\n\n",
    include_str!("../../../LICENSE"),
    "\n## BSD Zero Clause License (0BSD)\n\n",
    include_str!("../../../LICENSES/0BSD.txt"),
    "\n## CC0 1.0 Universal\n\n",
    include_str!("../../../LICENSES/CC0-1.0.txt"),
);

pub fn explain(code: &str) -> R<Value> {
    let text = CODES
        .lines()
        .find_map(|line| line.strip_prefix(code)?.strip_prefix("  "))
        .ok_or("unknown diagnostic, see forge doc diagnostics")?;
    Ok(json!({"code":code,"explanation":text}))
}
fn doc(a: &Args) -> R<Value> {
    Ok(match a.pos.first().map(String::as_str) {
        Some("opcodes") => {
            let start = a.num("offset", 0, 256)?;
            let count = a.num("limit", 256, 256)?;
            json!(
                forge_asm::OPCODES
                    .iter()
                    .skip(start)
                    .take(count)
                    .map(|op| op.details())
                    .collect::<Vec<_>>()
            )
        }
        Some("diagnostics")=>json!(CODES),
        Some("start" | "studio")=>json!(include_str!("../../../docs/start.md")),
        Some("ntsc")=>json!(include_str!("../../../docs/ntsc.md")),
        Some("startrail")=>json!(include_str!("../../../examples/startrail/README.md")),
        Some("mmc3")=>json!(include_str!("../../../examples/mmc3-two-windows/README.md")),
        Some("canvas")=>json!(include_str!("../../../examples/canvas/README.md")),
        Some("glass")=>json!(include_str!("../../../examples/atelier/README.md")),
        Some("tests")=>json!(include_str!("../../../docs/tests.md")),
        Some("mappers") => json!(forge_asm::MAPPERS),
        Some("cartridges") => json!(include_str!("../../../docs/cartridges.md")),
        Some("cloudwake") => json!(cloudwake::guide()),
        Some("express") => json!(cloudwake::express_guide()),
        Some("views") => json!(cloudwake::views_guide()),
        Some("views-staged") => json!(cloudwake::staged_guide()),
        Some("meridian") => json!(cloudwake::meridian_guide()),
        Some("license") => json!(LICENSES),
        Some("notices")=>json!(include_str!("../../../docs/third-party.txt")),
        Some("rust-notices")=>{
            use std::io::Read;
            let mut out=String::new();
            flate2::read::GzDecoder::new(&include_bytes!("../../../docs/rust-library.html.gz")[..]).read_to_string(&mut out)?;
            json!(out)
        }
        Some("stdlib") => json!(include_str!("../../../stdlib/README.md")),
        Some("modules") => json!(STDLIB.iter().map(|(n, _)| n).collect::<Vec<_>>()),
        Some(name) if embedded(name).is_some() => json!(embedded(name).unwrap()),
        Some("probe") => json!(include_str!("../../forge-emulator/PROBE.md")),
        Some("assets") => json!(include_str!("../../forge-assets/README.md")),
        Some("asm") => json!(include_str!("../../forge-asm/README.md")),
        Some("tidelight.asm") => json!(include_str!("../../forge-asm/examples/packed.asm")),
        Some("isa") => json!(include_str!("../../forge-isa/README.md")),
        Some("bus") => json!(include_str!("../../forge-emulator/BUS.md")),
        Some("axiom") => json!(include_str!("../../../docs/axiom.md")),
        Some("protocol") => json!(include_str!("../../../docs/protocol.md")),
        None | Some("cli") => json!(include_str!("../../../docs/cli.md")),
        _ => return Err("topics include start, cli, axiom, asm, isa, opcodes, mappers, cartridges, probe, protocol, tests, diagnostics, stdlib, assets, license, notices and rust-notices".into()),
    })
}
pub fn execute(a: &Args) -> R<Value> {
    match a.cmd.as_str() {
        "new" | "init" => return init(a),
        "link" | "lib" => return link(a),
        "doc" => return doc(a),
        "explain" => return explain(a.arg(0)?),
        "verify" if a.has("all") && a.pos.is_empty() => return verify_all(),
        "build" | "check" | "compile" | "asm" | "verify" | "lint" | "analyze" | "optimize"
        | "context" | "fmt" | "clean" | "bench" => {}
        _ => return Err(format!("unknown command '{}' (try forge help)", a.cmd).into()),
    }
    let p = source(a)?;
    if a.cmd == "clean" {
        return output::clean(&p);
    }
    let src = read(&p)?;
    if a.cmd == "fmt" {
        let s = forge_axiom::format_source(&src)?;
        if a.has("check") {
            return Ok(json!({"passed":s==src.replace("\r\n","\n")}));
        }
        if a.has("write") {
            write(&p, s.as_bytes())?;
            return Ok(json!({"formatted":p}));
        }
        return Ok(json!(s));
    }
    if a.has("ast") {
        return Ok(json!(forge_axiom::parse(&expanded(&p, &src)?)?));
    }
    if a.cmd == "asm" || a.cmd == "compile" || a.has("effects") {
        let (u, ax) = unit(&p, a, &src)?;
        if a.has("effects") {
            let ir = ax.ok_or("effects require AXIOM source")?.ir;
            return if let Some(name) = a.val("symbol") {
                Ok(json!(
                    ir.effects(name)
                        .ok_or_else(|| format!("unknown routine {name}"))?
                ))
            } else {
                Ok(json!(ir.resources))
            };
        }
        if a.has("assembly") {
            return Ok(json!(ax.ok_or("expected AXIOM source")?.assembly));
        }
        if a.has("ir") {
            return Ok(json!(ax.ok_or("expected AXIOM source")?.ir));
        }
        let path = a.out(out_path(&p, "fobj"));
        output::object(&p, &path, &u)?;
        return Ok(
            json!({"object":path,"imports":u.object.imports(),"exports":u.object.exports(),"relocations":u.object.relocation_count(),"assumptions":u.meta.assumptions()}),
        );
    }
    if a.cmd == "bench" {
        return bench(&p, a, &src);
    }
    let b = build(&p, a, &src)?;
    if a.has("locals") {
        return Ok(json!(b.locals()));
    }
    if a.has("cfg") {
        return Ok(crate::constraints::cfg(&b.image));
    }
    if a.has("symbols") {
        return Ok(json!(b.image.symbols));
    }
    if a.has("dependencies") {
        return Ok(json!(b.unit.object.dependencies));
    }
    if let Some(ax) = &b.ax {
        if a.has("ir") {
            return Ok(json!(ax.ir));
        }
        if a.has("assembly") {
            return Ok(json!(ax.assembly));
        }
        if a.has("call-graph") {
            return Ok(json!(ax.ir.call_graph));
        }
        if let Some(name) = a.val("symbol") {
            return Ok(
                json!({"address":b.image.symbols.get(name),"declaration":ax.ir.symbols.get(name),"function":ax.ir.routines.iter().find(|r|r.name==name),"native":ax.ir.imports.get(name),"inlined_into":ax.ir.flow.inlined_into.get(name),"source_location":b.symbol_location(name)}),
            );
        }
    }
    if a.cmd == "build" {
        return b.save(&a.out(out_path(&p, "nes")));
    }
    if a.cmd == "verify" {
        return Ok(json!(b.image.verify(&b.unit.config)?));
    }
    let mut v = b.report();
    if a.cmd == "context" {
        let budget = a.num("max-tokens", 4000, 64000)?;
        let offset = a.num("offset", 0, usize::MAX)?;
        let limit = a.num("limit", budget, usize::MAX)?;
        analysis::brief::context(&b, &mut v, offset, limit.min(budget), false);
        let frames = a.num("frames", 0, 36000)? as u32;
        if frames > 0 {
            analysis::measure(&b, frames, limit.min(8), &mut v, a)?;
        }
        analysis::brief::fit(&mut v, budget, a.has("compact"))?;
    }
    if a.cmd == "optimize" || (a.has("report") && a.cmd != "context") {
        v["optimizations"] = json!(b.ax.as_ref().map(|o| &o.changes));
    }
    if a.cmd == "analyze" || a.cmd == "lint" {
        let mut warnings = analysis::inspect(&b);
        v["diagnostic_count"] = json!(warnings.len());
        v["diagnostic_counts"] = analysis::brief::histogram(&warnings);
        let offset = a.num("offset", 0, usize::MAX)?;
        let limit = a.num("limit", if a.has("compact") { 8 } else { 1000 }, 10000)?;
        warnings = warnings.into_iter().skip(offset).take(limit).collect();
        v["diagnostics"] = json!(warnings);
        if a.has("frames") || a.has("ai") && a.cmd == "analyze" {
            let frames = a.num("frames", 60, 36000)? as u32;
            if frames > 0 {
                analysis::measure(&b, frames, limit.min(10), &mut v, a)?;
            }
        }
        if a.has("compact") || a.has("max-tokens") {
            analysis::brief::fit(&mut v, a.num("max-tokens", 4000, 64000)?, true)?;
        }
    }
    Ok(v)
}
fn verify_all() -> R<Value> {
    // All inputs are embedded. Even a malformed manifest in the caller's
    // current directory must leave this self-test independent of the project.
    let mut results = vec![];
    let mut standard = vec![];
    let mut diagnostics = vec![];
    let mut proofs = vec![];
    let mut a = Args {
        cmd: "selftest".into(),
        ..Default::default()
    };
    let cases =
        serde_json::from_str::<Value>(include_str!("../../../examples/stdlib/contracts.json"))?;
    for policy in ["official", "stable", "manual", "experimental"] {
        a.flags.clear();
        a.flags.insert("opcodes".into(), policy.into());
        a.flags.insert("opt".into(), "O2".into());
        let mut boards = vec![];
        for mapper in &forge_asm::MAPPERS {
            let board = mapper.name;
            let b = build(Path::new("lumen.ax"), &a, &game_template(board)?)?;
            if b.unit.config.mapper != mapper.id {
                return Err(format!("template used wrong mapper for {board}").into());
            }
            let mut machine = Machine::new(&b.image.rom)?;
            machine.frames(12)?;
            let x = *b.image.symbols.get("skiff").ok_or("missing game symbol")?;
            if machine.peek(x) != 120 {
                return Err(format!("{board}/{policy} reset verification failed").into());
            }
            machine.pad(0, 128);
            machine.frames(10)?;
            if machine.peek(x) != 150 {
                return Err(format!("{board}/{policy} input verification failed").into());
            }
            boards.push(json!({"mapper":board,"crc32":format!("{:08x}",crc32fast::hash(&b.image.rom)),"verification":b.image.verify(&b.unit.config)?,"frames":machine.cpu().frame}))
        }
        results.push(json!({"opcodes":policy,"verification":boards[0]["verification"],"frames":boards[0]["frames"],"boards":boards}));

        let b = build(
            Path::new("contracts.ax"),
            &a,
            include_str!("../../../examples/stdlib/contracts.ax"),
        )?;
        let g = runtime::Game {
            map: project::debug_map(&b.image),
            rom: b.image.rom,
            path: PathBuf::from("contracts.nes"),
            protected: vec![],
        };
        let run = runtime::tests(&g, &cases, Path::new("."))?;
        if run["passed"] != true {
            return Err(format!("MMC3 library check failed under {policy}: {run}").into());
        }
        let checks = run["tests"]
            .as_array()
            .ok_or("missing test results")?
            .iter()
            .filter_map(|t| t["checks"].as_u64())
            .sum::<u64>();
        standard.push(json!({"opcodes":policy,"checks":checks,"crc32":format!("{:08x}",crc32fast::hash(&g.rom))}));

        for (name, source, suite) in [
            (
                "frame.ax",
                include_str!("../../../examples/stdlib/frame.ax"),
                include_str!("../../../examples/stdlib/frame.json"),
            ),
            (
                "locals.ax",
                include_str!("../../../examples/constraints/locals.ax"),
                include_str!("../../../examples/constraints/locals.json"),
            ),
            (
                "row.ax",
                include_str!("../../../examples/constraints/row.ax"),
                include_str!("../../../examples/constraints/row.json"),
            ),
            (
                "flow.ax",
                include_str!("../../../examples/constraints/flow.ax"),
                include_str!("../../../examples/constraints/flow.json"),
            ),
            (
                "visibility.ax",
                include_str!("../../../examples/constraints/visibility.ax"),
                include_str!("../../../examples/constraints/visibility.json"),
            ),
        ] {
            let b = build(Path::new(name), &a, source)?;
            let g = runtime::Game {
                map: project::debug_map(&b.image),
                rom: b.image.rom,
                path: PathBuf::from(name),
                protected: vec![],
            };
            let run = runtime::tests(&g, &serde_json::from_str(suite)?, Path::new("."))?;
            if run["passed"] != true {
                return Err(format!("{name} failed under {policy}: {run}").into());
            }
            let checks = run["tests"]
                .as_array()
                .ok_or("missing results")?
                .iter()
                .filter_map(|t| t["checks"].as_u64())
                .sum::<u64>();
            diagnostics.push(json!({"case":name,"opcodes":policy,"checks":checks,"crc32":format!("{:08x}",crc32fast::hash(&g.rom))}));
        }

        a.flags.insert("opt".into(), "Omax".into());
        a.flags.insert("verify-strategy".into(), "cpu".into());
        let b = build(
            Path::new("constraints.ax"),
            &a,
            include_str!("../../../examples/constraints/main.ax"),
        )?;
        let ax = b.ax.ok_or("missing AXIOM output")?;
        let saving = ax
            .changes
            .iter()
            .filter(|c| c.rule.starts_with("Crucible "))
            .map(|c| c.cycles_saved)
            .sum::<i32>();
        if saving == 0 || b.budgets.len() != 2 {
            return Err(format!("missing proof or resource check under {policy}").into());
        }
        let pairs = build(
            Path::new("pairs.ax"),
            &a,
            include_str!("../../../examples/constraints/pairs.ax"),
        )?;
        let pair_ax = pairs.ax.as_ref().ok_or("missing two-input AXIOM output")?;
        let records: Vec<_> = pair_ax
            .changes
            .iter()
            .filter_map(|c| c.pair_proof.as_deref())
            .collect();
        if records.len() != 6
            || records
                .iter()
                .any(|p| p.states != 65536 || p.cpu_cases != 262144)
            || !records.iter().any(|p| p.refinements.contains(&[1, 3]))
        {
            return Err(format!("incomplete two-input proof under {policy}").into());
        }
        let cases: u32 = records.iter().map(|p| p.cpu_cases).sum();
        let g = runtime::Game {
            map: project::debug_map(&pairs.image),
            rom: pairs.image.rom,
            path: "pairs.ax".into(),
            protected: vec![],
        };
        let run = runtime::tests(
            &g,
            &serde_json::from_str(include_str!("../../../examples/constraints/pairs.json"))?,
            Path::new("."),
        )?;
        if run["passed"] != true {
            return Err(format!("two-input program failed under {policy}: {run}").into());
        }
        a.flags.insert("max-length".into(), "5".into());
        a.flags.insert("superopt".into(), "fast".into());
        let stores = build(
            Path::new("stores.ax"),
            &a,
            include_str!("../../../examples/constraints/stores.ax"),
        )?;
        let checked: Vec<_> = stores
            .ax
            .as_ref()
            .ok_or("missing store proof output")?
            .changes
            .iter()
            .filter_map(|c| c.store_proof.as_ref())
            .collect();
        let store_cases = checked.iter().map(|p| p.cpu_cases).sum::<u32>();
        if checked.len() != 2
            || checked
                .iter()
                .any(|p| p.states != 65536 || p.cpu_cases != 262144)
        {
            return Err(format!("incomplete dual-store proof under {policy}").into());
        }
        let store_game = runtime::Game {
            map: stores.debug_info(),
            rom: stores.image.rom,
            path: "stores.ax".into(),
            protected: vec![],
        };
        let store_run = runtime::tests(
            &store_game,
            &serde_json::from_str(include_str!("../../../examples/constraints/stores.json"))?,
            Path::new("."),
        )?;
        if store_run["passed"] != true {
            return Err(format!("two RAM results differ under {policy}: {store_run}").into());
        }
        proofs.push(json!({"opcodes":policy,"cycles_saved":saving,"constraints":b.budgets,
            "stores":{"constraints":stores.budgets,"proofs":checked.len(),"cpu_cases":store_cases,"crc32":format!("{:08x}",crc32fast::hash(&store_game.rom))},
            "two_inputs":{"constraints":pairs.budgets,"proofs":records.len(),"cpu_cases":cases,"crc32":format!("{:08x}",crc32fast::hash(&g.rom))}}));
    }
    Ok(
        json!({"passed":true,"lumen":results,"stdlib":standard,"crucible":proofs,"regressions":diagnostics}),
    )
}
fn bench(path: &Path, a: &Args, src: &str) -> R<Value> {
    let n = a.num("iterations", 10, 10000)?.max(1);
    let t = Instant::now();
    let first = build(path, a, src)?;
    let cold = t.elapsed().as_micros();
    let mut times = vec![];
    let mut phases = StageSamples::default();
    let docs = Overlays::default();
    for _ in 0..n {
        let t = Instant::now();
        let mut timer = BuildTimer::start();
        let b = build_timed(path, a, src, &docs, None, &mut timer)?;
        times.push(t.elapsed().as_nanos() as u64);
        phases.push(timer);
        if b.image.rom != first.image.rom {
            return Err("non-deterministic ROM".into());
        }
    }
    times.sort_unstable();
    let mut m = runtime::power_on(&first.image.rom, a)?;
    let frames = a.num("frames", 60, 36000)? as u32;
    let t = Instant::now();
    m.frames(frames)?;
    let elapsed = t.elapsed();
    let mut report = json!({
        "iterations":n,"first_build_us":cold,"median_rebuild_us":median_ns(&times)/1000,
        "min_us":times[0]/1000,"max_us":times[n-1]/1000,"median_rebuild_ns":median_ns(&times),
        "stages":phases.summary(),"frames":frames,"emulation_us":elapsed.as_micros(),
        "cpu_cycles":m.cpu().cycles,"build":first.report(),"debug_assertions":cfg!(debug_assertions)
    });
    runtime::tag_timing(&mut report, &m);
    Ok(report)
}
