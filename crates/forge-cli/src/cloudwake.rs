//! Offline example expansion. Stage assets only into new paths, including
//! when an existing project directory is populated with `forge init`.
use super::*;

const GUIDE: &str = include_str!("../../../examples/cloudwake/README.md");
const ENTRY: &str = include_str!("../../../examples/cloudwake/main.ax");
const OPTIONS: &[u8] = include_bytes!("../../../examples/cloudwake/options.json");

pub fn guide() -> &'static str {
    GUIDE
}

pub fn express_guide() -> &'static str {
    include_str!("../../../examples/cloudwake/direct/README.md")
}

pub fn views_guide() -> &'static str {
    include_str!("../../../examples/cloudwake/views/README.md")
}

pub fn staged_guide() -> &'static str {
    include_str!("../../../examples/cloudwake/views/staged/README.md")
}

pub fn meridian_guide() -> &'static str {
    include_str!("../../../examples/cloudwake/meridian/README.md")
}

// Statically include exactly the project files. Designer inputs and
// development captures have no role in building the installed game.
macro_rules! template {
    ($root:literal, $($name:literal),+ $(,)?) => {
        &[$(($name, include_bytes!(concat!("../../../examples/cloudwake/", $root, "/", $name)).as_slice())),+]
    }
}

macro_rules! direct_files {
    ($root:literal $(, $other:literal)*) => {
        template!($root, "main.ax", "display.ax", "flight.ax", "README.md",
            "tests.json", "Forge.toml", "art/atlas.chr", "art/sprites.ax",
            "art/map.nam", "art/banks.ax" $(, $other)*)
    }
}

pub fn create_express(dir: &Path, a: &Args) -> R<Value> {
    validate(a, "Cloudwake Express", "256 KiB CHR ROM")?;
    create_rom(dir, a, direct_files!("direct"), "express", 4)
}

pub fn create_views(dir: &Path, a: &Args, staged: bool) -> R<Value> {
    validate(a, "Cloudwake Views", "256 KiB CHR ROM")?;
    // Store only the ordering of the 128 pattern windows. Their pages
    // already ship in the Express atlas. The user gets the full input.
    const ATLAS: &[u8; 256 * 1024] =
        include_bytes!("../../../examples/cloudwake/direct/art/atlas.chr");
    const ORDER: &[u8; 128 * 8] = include_bytes!("../../../examples/cloudwake/views/order.bin");
    let mut raw = Vec::with_capacity(ORDER.len() * 1024);
    for &id in ORDER {
        let start = id as usize * 1024;
        raw.extend_from_slice(&ATLAS[start..start + 1024]);
    }
    let (name, source) = if staged {
        (
            "views-staged",
            template!(
                "views/staged",
                "main.ax",
                "display.ax",
                "README.md",
                "tests.json",
                "options.json"
            ),
        )
    } else {
        (
            "views",
            template!(
                "views",
                "main.ax",
                "display.ax",
                "README.md",
                "tests.json",
                "options.json"
            ),
        )
    };
    let mut files = source.to_vec();
    files.extend_from_slice(template!(
        "direct",
        "flight.ax",
        "Forge.toml",
        "art/map.nam",
        "art/sprites.ax"
    ));
    files.push(("in.chr", raw.as_slice()));
    create_rom(dir, a, &files, name, 4)
}

pub fn create_meridian(dir: &Path, a: &Args) -> R<Value> {
    if !matches!(a.val("mapper"), None | Some("21" | "vrc4a"))
        || !matches!(a.val("submapper"), None | Some("1"))
    {
        return Err("Cloudwake Meridian requires VRC4a, NES 2.0 mapper 21 submapper 1. Choose --example express for an MMC3/6 cartridge.".into());
    }
    create_rom(
        dir,
        a,
        direct_files!("meridian", "art/patches.bin"),
        "meridian",
        21,
    )
}

fn create_rom(dir: &Path, a: &Args, input: &[(&str, &[u8])], name: &str, id: u16) -> R<Value> {
    let (prg, chr) = if id == 21 { (256, 512) } else { (512, 256) };
    if a.num("prg", prg, 65536)? != prg
        || a.num("chr", chr, 65536)? != chr
        || a.has("battery")
        || !matches!(a.val("mirroring"), None | Some("vertical" | "v"))
    {
        return Err(format!(
            "{name} requires {prg} KiB PRG, {chr} KiB CHR ROM, vertical mirroring and no battery"
        )
        .into());
    }
    let source = input
        .iter()
        .find(|(path, _)| *path == "main.ax")
        .ok_or("Missing template main.ax")?
        .1;
    install(dir, &["art"], input)?;
    let packing =
        if let Some((_, settings)) = input.iter().find(|(path, _)| *path == "options.json") {
            Some(forge_assets::run(
                &dir.join("in.chr"),
                &dir.join("art"),
                &serde_json::from_slice(settings)?,
            )?)
        } else {
            None
        };
    let entry = dir.join("main.ax");
    let program = project::build(&entry, a, std::str::from_utf8(source)?)?;
    let config = &program.unit.config;
    if config.mapper != id || config.prg_kib != prg || config.chr_kib != chr {
        return Err("Unexpected cartridge geometry in embedded source".into());
    }
    let mut info = json!({"project":dir,"entry":entry,"example":name,"mapper":forge_asm::mapper(id).unwrap().name,
        "rom_bytes":program.image.rom.len(),"prg_rom_bytes":prg*1024,"chr_rom_bytes":chr*1024,"chr_ram_bytes":0,
        "charts":128,"page_bytes":1024,"unique_pages":chr});
    if id == 21 {
        info["submapper"] = json!(config.submapper);
        info["background_pages"] = json!(508);
        info["sprite_pages"] = json!(4);
    } else {
        info["skies"] = json!(64);
        info["shores"] = json!(62);
    }
    if let Some(report) = packing {
        for key in [
            "source_bytes",
            "logical_views",
            "readback_bytes",
            "physical_pages",
            "selector_writes",
            "directory_bytes",
            "context",
            "initialization_writes",
            "variable_slots",
            "staged_zp_bytes",
        ] {
            if let Some(v) = report.get(key) {
                info[key] = v.clone();
            }
        }
    }
    Ok(info)
}

fn validate(a: &Args, name: &str, graphics: &str) -> R<()> {
    if !matches!(a.val("mapper"), None | Some("4" | "mmc3")) || a.has("nes2") || a.has("submapper")
    {
        return Err(format!(
            "{name} uses an iNES mapper 4 cartridge with {graphics}. Omit mapper overrides"
        )
        .into());
    }
    Ok(())
}

pub(crate) fn install(dir: &Path, folders: &[&str], input: &[(&str, &[u8])]) -> R<()> {
    let mut owned: Vec<_> = folders.iter().map(|d| dir.join(d)).collect();
    owned.extend(input.iter().map(|(name, _)| dir.join(name)));
    for target in &owned {
        match fs::symlink_metadata(target) {
            Ok(_) => {
                return Err(
                    format!("Template destination already exists: {}", target.display()).into(),
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    fs::create_dir_all(dir)?;
    for folder in folders {
        fs::create_dir(dir.join(folder))?;
    }
    for (name, data) in input {
        output::new_file(&dir.join(name), data)?;
    }
    Ok(())
}

pub fn create(dir: &Path, a: &Args) -> R<Value> {
    validate(a, "Cloudwake", "8 KiB CHR RAM")?;
    let input = [
        ("main.ax", ENTRY.as_bytes()),
        ("README.md", GUIDE.as_bytes()),
        (
            "display.ax",
            include_bytes!("../../../examples/cloudwake/display.ax").as_slice(),
        ),
        (
            "flight.ax",
            include_bytes!("../../../examples/cloudwake/flight.ax").as_slice(),
        ),
        (
            "tests.json",
            include_bytes!("../../../examples/cloudwake/tests.json").as_slice(),
        ),
        (
            "Forge.toml",
            include_bytes!("../../../examples/cloudwake/Forge.toml").as_slice(),
        ),
        ("options.json", OPTIONS),
        (
            "horizon.chr",
            include_bytes!("../../../examples/cloudwake/horizon.chr").as_slice(),
        ),
        (
            "art/sprites.ax",
            include_bytes!("../../../examples/cloudwake/art/sprites.ax").as_slice(),
        ),
        (
            "art/sprites.chr",
            include_bytes!("../../../examples/cloudwake/art/sprites.chr").as_slice(),
        ),
        (
            "art/map.nam",
            include_bytes!("../../../examples/cloudwake/art/map.nam").as_slice(),
        ),
    ];
    let options: Value = serde_json::from_slice(OPTIONS)?;
    install(dir, &["art", "assets"], &input)?;
    let path = dir.join("main.ax");
    let assets = forge_assets::run(&dir.join("horizon.chr"), &dir.join("assets"), &options)?;
    project::build(&path, a, ENTRY)?;
    Ok(
        json!({"project":dir,"entry":path,"mapper":"mmc3","example":"cloudwake",
        "logical_pages":assets["logical_pages"],"unique_pages":assets["unique_pages"],
        "packed_bytes":assets["packed_bytes"], "chr_ram_bytes":8192, "chr_rom_bytes":0}),
    )
}
