//! Reversible serialization of a linked image with known code boundaries.
use super::*;
use forge_asm::{Config, Image};

pub fn export(a: &Args) -> R<Value> {
    if ["address", "offset", "count", "origin", "length"]
        .iter()
        .any(|f| a.has(f))
    {
        return Err(
            "disasm --native operates on the entire cartridge. Omit byte range and address options"
                .into(),
        );
    }
    let path = project::source(a)?;
    if path.extension().is_some_and(|e| e == "fobj") {
        return commands::link(a);
    }
    if a.pos.len() > 1 || a.has("library") {
        return Err(
            "use one source project or a list of .fobj inputs with an optional --library".into(),
        );
    }
    if path.extension().is_some_and(|e| e == "nes") {
        return cartridge(a, &path);
    }
    let b = project::build(&path, a, &read(&path)?)?;
    let protected = project::inputs(&path, &b.unit);
    linked(a, &b.image, &b.unit.config, protected)
}

fn cartridge(a: &Args, path: &Path) -> R<Value> {
    if [
        "mapper",
        "submapper",
        "prg",
        "chr",
        "region",
        "battery",
        "nes2",
        "mirroring",
        "profile-use",
    ]
    .iter()
    .any(|f| a.has(f))
    {
        return Err(
            "E3114 native ROM export obtains cartridge settings from its matching build report"
                .into(),
        );
    }
    let rom = read_bounded(path, forge_emulator::MAX_ROM_BYTES)?;
    let header = path.with_extension("report.json");
    let meta = path.with_extension("debug.json");
    let report = json_file(&header).map_err(|e| {
        format!(
            "E3114 cannot read {}. Rebuild the source to recover the target. {e}",
            header.display()
        )
    })?;
    let debug = json_file(&meta).map_err(|e| {
        format!(
            "E3114 cannot read {}. Rebuild the source to distinguish code and data. {e}",
            meta.display()
        )
    })?;
    let checksum = crc32fast::hash(&rom);
    if report["crc32"] != format!("{checksum:08x}") || debug["crc32"] != checksum {
        return Err(
            "E3114 ROM, report and debug checksums do not match. Rebuild from source".into(),
        );
    }
    let mut cfg: Config = serde_json::from_value(report["target"].clone())
        .map_err(|e| format!("E3114 invalid report target. {e}"))?;
    if report["target"] != json!(&cfg) {
        return Err("E3114 incomplete report target".into());
    }
    if cfg.policy != forge_asm::Policy::Official {
        cfg.policy = forge_asm::Policy::Stable;
    }
    project::flags(&mut cfg, a)?;
    let text = forge_asm::native_from_debug(&rom, &cfg, &debug)?;
    deliver(
        a,
        &rom,
        &cfg,
        &text,
        vec![
            path.to_owned(),
            header,
            meta,
            path.with_extension("map.json"),
            path.with_extension("generated.asm"),
            path.with_extension("compatibility.json"),
        ],
    )
}

pub(crate) fn linked(a: &Args, img: &Image, cfg: &Config, protected: Vec<PathBuf>) -> R<Value> {
    let text = img.native_source(cfg)?;
    deliver(a, &img.rom, cfg, &text, protected)
}

fn deliver(a: &Args, rom: &[u8], cfg: &Config, text: &str, protected: Vec<PathBuf>) -> R<Value> {
    let Some(out) = a.val("out") else {
        return Ok(json!(text));
    };
    let path = PathBuf::from(out);
    output::preflight(
        protected.iter().map(PathBuf::as_path),
        std::slice::from_ref(&path),
    )?;
    write(&path, text.as_bytes())?;
    Ok(
        json!({"output":path,"target":cfg,"rom_bytes":rom.len(),"source_bytes":text.len(),"crc32":format!("{:08x}",crc32fast::hash(rom)),"relinked":true}),
    )
}
