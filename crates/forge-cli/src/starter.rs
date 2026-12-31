//! Install original, self-contained games without any development dependencies.
use super::*;

macro_rules! template {
    ($root:literal, $($file:literal),+ $(,)?) => {
        &[$(($file,include_bytes!(concat!("../../../examples/",$root,"/",$file)).as_slice())),+]
    };
}

fn validate(a: &Args, example: &str, boards: &[&str], prg: usize, chr: usize) -> R<()> {
    if a.val("mapper").is_some_and(|m| !boards.contains(&m))
        || a.num("prg", prg, 65536)? != prg
        || a.num("chr", chr, 65536)? != chr
        || ["submapper", "nes2", "battery"].iter().any(|k| a.has(k))
        || a.has("mirroring") && !(example == "mmc3" && a.val("mirroring") == Some("vertical"))
        || !matches!(a.val("region"), None | Some("ntsc"))
    {
        return Err(format!("Use forge new mygame --example {example} without board overrides. Then edit the NTSC target in main.ax.").into());
    }
    Ok(())
}

fn install(
    dir: &Path,
    a: &Args,
    name: &str,
    folders: &[&str],
    files: &[(&str, &[u8])],
) -> R<Value> {
    let mut project = files.to_vec();
    project.push((
        "Forge.toml",
        b"source = \"main.ax\"\nopcodes = \"stable\"\n",
    ));
    cloudwake::install(dir, folders, &project)?;
    let entry = dir.join("main.ax");
    let b = project::build(&entry, a, &read(&entry)?)?;
    Ok(json!({"project":dir,"entry":entry,"example":name,
        "mapper":forge_asm::mapper(b.unit.config.mapper).map(|m|m.name),
        "rom_bytes":b.image.rom.len(),"tests":dir.join("tests.json")}))
}

pub fn startrail(dir: &Path, a: &Args) -> R<Value> {
    validate(a, "startrail", &["nrom", "0", "mmc3", "4"], 32, 8)?;
    let source = include_str!("../../../examples/startrail/main.ax");
    let src = if matches!(a.val("mapper"), Some("4" | "mmc3")) {
        source.replacen("mapper = nrom", "mapper = mmc3", 1)
    } else {
        source.to_owned()
    };
    let mut files = template!(
        "startrail",
        "tiles.chr",
        "scene.nam",
        "tests.json",
        "README.md"
    )
    .to_vec();
    files.push(("main.ax", src.as_bytes()));
    install(dir, a, "startrail", &[], &files)
}

pub fn mmc3(dir: &Path, a: &Args) -> R<Value> {
    validate(a, "mmc3", &["mmc3", "4"], 512, 256)?;
    // Studio can initialize an existing empty directory. Check it again here
    // after the dialog and the unsaved-changes prompt have both closed.
    if dir.try_exists()? && fs::read_dir(dir)?.next().transpose()?.is_some() {
        return Err("Choose an empty folder for the MMC3 starter or create a new one.".into());
    }
    install(
        dir,
        a,
        "mmc3",
        &[],
        template!(
            "mmc3-two-windows",
            "main.ax",
            "tiles.chr",
            "scene.nam",
            "tests.json",
            "README.md"
        ),
    )
}

pub fn canvas(dir: &Path, a: &Args) -> R<Value> {
    validate(a, "canvas", &["0", "nrom"], 32, 8)?;
    install(
        dir,
        a,
        "canvas",
        &[],
        template!(
            "canvas",
            "main.ax",
            "tiles.chr",
            "scene.nam",
            "tests.json",
            "README.md"
        ),
    )
}

pub fn glass(dir: &Path, a: &Args) -> R<Value> {
    validate(a, "glass", &["0", "nrom"], 32, 8)?;
    install(
        dir,
        a,
        "glass",
        &["art", "source"],
        template!(
            "atelier",
            "main.ax",
            "tests.json",
            "memory.json",
            "README.md",
            "start.png",
            "clear.png",
            "art/workshop.nam",
            "art/workshop.chr",
            "art/workshop.pal",
            "art/workshop.atr",
            "art/workshop.map",
            "art/workshop.report.json",
            "art/actors.meta",
            "art/actors.idx",
            "art/actors.chr",
            "art/actors.oam",
            "art/actors.pal",
            "art/actors.report.json",
            "source/workshop.png",
            "source/actors.png",
            "source/actors.json",
            "source/workshop.json"
        ),
    )
}
