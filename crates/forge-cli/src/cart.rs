//! Capacity checks for the RetroStage NES MMC Blaster Lite. Inputs
//! are read-only. An optional report is an independent local file.
//! A programmer writing both chips and a game addressing them are different
//! operations. Only report mapper addressability, never a hardware pass.
use super::*;
use serde::Serialize;
use std::fmt::Write as _;
use std::io::Read;

const KIB: u64 = 1024;
const MAPPING: &str = "See forge doc cartridges for register limits and board references.";
const BOARD: &str = "NES MMC Blaster Lite";

#[derive(Clone, Copy, Debug, Serialize)]
struct Profile {
    name: &'static str,
    ids: &'static [u16],
    max_prg_kib: u16,
    max_chr_kib: u16,
    note: &'static str,
}

const fn profile(
    name: &'static str,
    ids: &'static [u16],
    prg: u16,
    chr: u16,
    note: &'static str,
) -> Profile {
    Profile {
        name,
        ids,
        max_prg_kib: prg,
        max_chr_kib: chr,
        note,
    }
}

// Keep the same-chip variants separate. In particular, combining two maxima
// from different MMC1 boards would imply a board that was never specified.
const PROFILES: &[Profile] = &[
    profile("mmc1", &[1], 256, 128, "Standard SxROM with CHR ROM."),
    profile(
        "surom",
        &[1],
        512,
        0,
        "SUROM or SXROM uses CHR address bits for other functions. CHR RAM only here.",
    ),
    profile("mmc2", &[9], 128, 128, "Two 4 KiB latch windows."),
    profile("mmc4", &[10], 256, 128, "Two 4 KiB latch windows."),
    profile(
        "mmc3",
        &[4],
        512,
        256,
        "256 one-KiB pages. R0 and R1 take even page pairs.",
    ),
    profile(
        "mmc6",
        &[4],
        512,
        256,
        "Same ROM limit as MMC3. Verify the 1 KiB internal save RAM configuration.",
    ),
    profile(
        "nsf",
        &[31],
        512,
        8,
        "Board caps PRG at 512 KiB. CHR has no bank selector.",
    ),
    profile("nes-event", &[105], 256, 0, "Uses CHR RAM."),
    profile(
        "fme7",
        &[69],
        512,
        256,
        "The FME-7 has six PRG bits. Confirm the sixth bit on the combo.",
    ),
    profile(
        "sunsoft5b",
        &[69],
        256,
        256,
        "Original 5B PRG selector has five bits.",
    ),
    profile("vrc1", &[75], 128, 128, "Two 4 KiB CHR windows."),
    profile(
        "vrc2a",
        &[22],
        256,
        128,
        "The low CHR register bit is ignored.",
    ),
    profile(
        "vrc2",
        &[23, 25],
        256,
        256,
        "VRC2b or VRC2c. Check board wiring.",
    ),
    profile(
        "vrc4",
        &[21, 23, 25],
        256,
        512,
        "Confirm the ninth CHR bit and the VRC4 submapper with the vendor.",
    ),
    profile(
        "vrc6",
        &[24, 26],
        256,
        256,
        "Standard VRC6 wiring. The Lite omits expansion audio.",
    ),
];

#[derive(Clone, Copy, Debug, Serialize)]
struct Need {
    prg_bytes: u64,
    chr_bytes: u64,
    chr_ram_bytes: u64,
    prg_ram_bytes: Option<u64>,
    mapper: Option<u16>,
    submapper: Option<u8>,
    format: &'static str,
    battery: bool,
    persistent_ram_bytes: Option<u64>,
    four_screen: bool,
    trainer: bool,
    extra_bytes: u64,
    special_console: bool,
    exponent_encoding: bool,
    misc_roms: u8,
}

fn ram(n: u8) -> u64 {
    if n == 0 { 0 } else { 64u64 << n }
}
fn rom(low: u8, high: u8, unit: u64) -> R<u64> {
    if high == 15 {
        (u64::from(low & 3) * 2 + 1)
            .checked_mul(1u64 << (low >> 2))
            .ok_or_else(|| "E8100 NES 2.0 ROM size exceeds 64-bit byte arithmetic".into())
    } else {
        Ok((u64::from(high) * 256 + u64::from(low)) * unit)
    }
}

fn from_header(h: [u8; 16], length: u64) -> R<Need> {
    if &h[0..4] != b"NES\x1a" {
        return Err(
            "E8100 expected an iNES or NES 2.0 cartridge beginning with NES and $1A".into(),
        );
    }
    let extended = h[7] & 12 == 8;
    if !extended && (h[7] & 12 != 0 || h[12..16] != [0; 4]) {
        return Err("E8100 ambiguous legacy header. Check reserved bits and the mapper before planning hardware".into());
    }
    let hi = if extended { h[9] } else { 0 };
    let prg_bytes = rom(h[4], hi & 15, 16 * KIB)?;
    let chr_bytes = rom(h[5], hi >> 4, 8 * KIB)?;
    let trainer = h[6] & 4 != 0;
    let expected = prg_bytes
        .checked_add(chr_bytes)
        .and_then(|n| n.checked_add(if trainer { 528 } else { 16 }))
        .ok_or("E8100 cartridge size overflow")?;
    if prg_bytes == 0 || expected > length {
        return Err(format!("E8100 invalid cartridge length. Header requires {expected} bytes including PRG, CHR and any trainer, found {length}. PRG must be nonzero").into());
    }
    let id = u16::from((h[6] >> 4) | (h[7] & 0xf0))
        | if extended {
            u16::from(h[8] & 15) << 8
        } else {
            0
        };
    let ram_sizes = |n: u8| ram(n & 15) + ram(n >> 4);
    Ok(Need {
        prg_bytes,
        chr_bytes,
        mapper: Some(id),
        submapper: extended.then_some(h[8] >> 4),
        format: if extended { "NES 2.0" } else { "iNES" },
        prg_ram_bytes: if extended {
            Some(ram_sizes(h[10]))
        } else if h[8] != 0 {
            Some(u64::from(h[8]) * 8 * KIB)
        } else {
            None
        },
        chr_ram_bytes: if extended {
            ram_sizes(h[11])
        } else if chr_bytes == 0 {
            8 * KIB
        } else {
            0
        },
        trainer,
        extra_bytes: length - expected,
        battery: h[6] & 2 != 0,
        persistent_ram_bytes: extended.then(|| ram(h[10] >> 4) + ram(h[11] >> 4)),
        four_screen: h[6] & 8 != 0,
        special_console: h[7] & 3 != 0,
        exponent_encoding: hi & 0xf == 15 || hi >> 4 == 15,
        misc_roms: if extended { h[14] & 3 } else { 0 },
    })
}

fn read_header(path: &Path) -> R<Need> {
    let mut file = fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err("E8100 expected a regular cartridge image file".into());
    }
    // No allocation or bulk read based on the declared bank counts.
    let mut h = [0; 16];
    file.read_exact(&mut h)
        .map_err(|e| format!("E8100 incomplete cartridge header ({e})"))?;
    from_header(h, meta.len())
}

fn plan(prg: usize, chr: usize) -> R<Need> {
    if prg == 0 || !prg.is_multiple_of(16) || !chr.is_multiple_of(8) {
        return Err("E8101 give PRG as a positive multiple of 16 KiB and CHR as a multiple of 8 KiB. Set --chr 0 for an 8 KiB CHR RAM plan".into());
    }
    Ok(Need {
        prg_bytes: prg as u64 * KIB,
        chr_bytes: chr as u64 * KIB,
        chr_ram_bytes: if chr == 0 { 8 * KIB } else { 0 },
        prg_ram_bytes: None,
        mapper: None,
        submapper: None,
        format: "plan",
        trainer: false,
        extra_bytes: 0,
        battery: false,
        persistent_ram_bytes: None,
        four_screen: false,
        special_console: false,
        exponent_encoding: false,
        misc_roms: 0,
    })
}

fn matches_id(p: Profile, id: u16, sub: Option<u8>) -> bool {
    if !p.ids.contains(&id) {
        return false;
    }
    match (id, sub.unwrap_or_default()) {
        (4, 0 | 2 | 4) if sub.is_some() => p.name == "mmc3",
        (4, 1) => p.name == "mmc6",
        (4, 3 | 5..=15) => false,
        (21, 1 | 2) | (23 | 25, 1 | 2) => p.name == "vrc4",
        (23 | 25, 3) => p.name == "vrc2",
        _ => true,
    }
}

fn select(p: Profile, query: Option<&str>) -> bool {
    let Some(query) = query else { return true };
    if let Ok(id) = query.parse::<u16>() {
        return p.ids.contains(&id);
    }
    match query {
        "mmc1" => p.ids.contains(&1),
        "mmc3/6" | "mmc3/mmc6" => p.ids.contains(&4),
        "vrc4a" => p.name == "vrc4",
        "vrc2" => p.name.starts_with("vrc2"),
        _ => p.name == query,
    }
}

// The identifier is a restriction on the image too. VRC4 is shared across
// three IDs and a filter on 23 must never admit a cartridge labeled 21.
fn allows_header(filter: Option<&str>, id: u16, sub: Option<u8>) -> bool {
    match filter {
        Some("vrc4a") => id == 21 && matches!(sub, None | Some(0 | 1)),
        Some(s) => s.parse::<u16>().unwrap_or(id) == id,
        None => true,
    }
}

#[derive(Serialize)]
struct Candidate {
    #[serde(flatten)]
    mapper: Profile,
    prg_excess_bytes: u64,
    chr_excess_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    fits_rom_limits: Option<bool>,
}

fn check_size(profile: Profile, need: Option<Need>) -> Candidate {
    let (prg, chr) = need.map_or((0, 0), |q| (q.prg_bytes, q.chr_bytes));
    let prg_excess_bytes = prg.saturating_sub(u64::from(profile.max_prg_kib) * KIB);
    let chr_excess_bytes = chr.saturating_sub(u64::from(profile.max_chr_kib) * KIB);
    Candidate {
        mapper: profile,
        prg_excess_bytes,
        chr_excess_bytes,
        fits_rom_limits: need.map(|_| prg_excess_bytes == 0 && chr_excess_bytes == 0),
    }
}

#[derive(Serialize)]
struct Assessment {
    board: &'static str,
    status: &'static str,
    hardware_verified: bool,
    request: Option<Need>,
    profiles: Vec<Candidate>,
    within_rom_limits: Vec<&'static str>,
    conflicts: Vec<&'static str>,
    confirm: Vec<&'static str>,
    guidance: Vec<&'static str>,
}

impl Assessment {
    fn evaluate(need: Option<Need>, filter: Option<&str>) -> R<Self> {
        let query = filter.map(str::to_ascii_lowercase);
        let filter = query.as_deref();
        if filter.is_some() && !PROFILES.iter().any(|&p| select(p, filter)) {
            return Err("E8101 unknown Lite selector. Use a listed mapper ID, mmc1, mmc3, mmc6, fme7, vrc4 or a profile from forge cart".into());
        }
        let mut report = Self {
            board: BOARD,
            status: "catalog",
            hardware_verified: false,
            request: need,
            profiles: Vec::new(),
            within_rom_limits: Vec::new(),
            conflicts: Vec::new(),
            confirm: Vec::new(),
            guidance: Vec::new(),
        };
        for &p in PROFILES {
            if !select(p, filter) {
                continue;
            }
            if let Some(q) = need
                && let Some(id) = q.mapper
                && (!matches_id(p, id, q.submapper) || !allows_header(filter, id, q.submapper))
            {
                continue;
            }
            let check = check_size(p, need);
            if check.fits_rom_limits == Some(true) {
                report.within_rom_limits.push(p.name);
            }
            report.profiles.push(check)
        }
        let Some(q) = need else {
            report.guidance.push("Listed maxima apply to individual board configurations. Combo mappers do not pool their address bits.");
            return Ok(report);
        };
        if report.profiles.is_empty() {
            report
                .conflicts
                .push("No matching mapper and submapper in the selected Lite options. A mapper filter cannot convert the image.");
        } else if report.within_rom_limits.is_empty() {
            report
                .conflicts
                .push("No matching Lite profile can address both ROM sizes together.");
        }
        if q.chr_bytes == 0 && q.chr_ram_bytes == 0 {
            report.conflicts.push("No CHR storage in the NES 2.0 header. A RAM cartridge needs an explicit declaration in byte 11.");
        }
        if q.chr_ram_bytes > 8 * KIB {
            report
                .conflicts
                .push("The Lite lists only 8 KiB of CHR RAM.");
        }
        if q.prg_ram_bytes.is_some_and(|n| n > 32 * KIB) {
            report
                .conflicts
                .push("The Lite lists only 32 KiB of PRG RAM.");
        }
        if q.chr_ram_bytes != 0 && q.chr_bytes != 0 {
            report.conflicts.push("No simultaneous CHR ROM and RAM selector documented for these Lite configurations.");
        }
        let mmc3 =
            !report.profiles.is_empty() && report.profiles.iter().all(|p| p.mapper.ids == [4]);
        if mmc3 {
            if q.prg_ram_bytes.is_some_and(|n| n > 8 * KIB) {
                report
                    .conflicts
                    .push("Standard mapper 4 has no PRG RAM bank register for more than 8 KiB.");
            } else if q.prg_ram_bytes.is_some_and(|n| n > KIB)
                && report.profiles.iter().all(|p| p.mapper.name == "mmc6")
            {
                report
                    .conflicts
                    .push("MMC6 exposes only 1 KiB of internal PRG RAM.");
            }
            if q.chr_bytes > 256 * KIB {
                report.guidance.push("A 512 KiB CHR ROM needs a ninth 1 KiB selector bit. MMC3/MMC6 has eight. The $8000 mode bit rearranges the windows.");
            }
            if q.chr_bytes == 0 && q.chr_ram_bytes == 8 * KIB && !q.four_screen {
                report.guidance.push("Use the CHR RAM mode. The independent ram.nes diagnostic should display A2 with switchable mirroring.");
            } else if (1..=256 * KIB).contains(&q.chr_bytes) && !q.four_screen {
                report.guidance.push("Use the CHR ROM mode. The independent rom.nes diagnostic should display A0 with switchable mirroring.");
            }
            match q.submapper {
                Some(2) => report.confirm.push("This MMC3 requires hard-wired mirroring. Check that the Lite can disable mapper mirroring control."),
                Some(4) => report.confirm.push("This MMC3 needs NEC IRQ behavior. Confirm the counter revision implemented by the Lite."),
                _ => {}
            }
            if q.prg_bytes < 32 * KIB {
                report.confirm.push("Mapper 4 normally uses at least 32 KiB of PRG ROM. Check mirroring of smaller images.");
            }
        }
        if q.four_screen {
            report.confirm.push("Four-screen flag set. Confirm the extra nametable hardware on this board revision.");
            if mmc3 {
                report.guidance.push("The separate four-screen diagnostics are rom-four.nes (A1) and ram-four.nes (A3).")
            }
        }
        if q.battery {
            report.confirm.push("Check battery and save RAM configuration. Back up the existing save before programming.");
        } else if q.persistent_ram_bytes.is_some_and(|n| n != 0) {
            report.confirm.push("NES 2.0 declares persistent RAM without the battery flag. Review the save configuration.");
        }
        if q.trainer {
            report.confirm.push(
                "The image includes a 512-byte trainer. Confirm programmer and startup support.",
            );
        }
        if q.extra_bytes > 0 || q.misc_roms != 0 {
            report.confirm.push(
                "This cartridge contains or declares additional data outside PRG and CHR ROM.",
            );
        }
        if q.special_console {
            report
                .confirm
                .push("A special console variant is declared. Review its hardware requirements.");
        }
        if q.exponent_encoding
            || !q.prg_bytes.is_power_of_two()
            || (q.chr_bytes != 0 && !q.chr_bytes.is_power_of_two())
        {
            report
                .confirm
                .push("Check nonstandard ROM sizes and programmer padding.");
        }
        if q.chr_ram_bytes != 0 && q.chr_ram_bytes != 8 * KIB {
            report
                .confirm
                .push("The declared CHR RAM size differs from the 8 KiB Lite chip.");
        }
        if q.chr_bytes == 0 && !mmc3 {
            report
                .confirm
                .push("Verify CHR RAM operation on the chosen mapper and its firmware.");
        }
        if report.within_rom_limits.contains(&"vrc4") && q.chr_bytes > 256 * KIB {
            report.confirm.push("Confirm VRC4 wiring, submapper and the ninth CHR bank bit on this exact Lite and programmer.");
        }
        if report.within_rom_limits.contains(&"fme7") && q.prg_bytes > 256 * KIB {
            report.confirm.push(
                "This layout needs the sixth PRG bit of an FME-7. Verify the combo firmware.",
            );
        }
        if filter == Some("vrc4a") && q.mapper == Some(21) && q.submapper.unwrap_or(0) == 0 {
            report.confirm.push(
                "The header does not specify VRC4a register wiring. Verify mapper 21 submapper 1.",
            );
        }
        if q.mapper.is_some_and(|id| matches!(id, 23 | 25)) && q.submapper.unwrap_or(0) == 0 {
            report.confirm.push(
                "This mapper number covers both VRC2 and VRC4 wiring. Check the board variant.",
            );
        }
        if q.submapper.is_some_and(|n| n != 0)
            && !matches!(
                (q.mapper, q.submapper),
                (Some(4), Some(1 | 2 | 4))
                    | (Some(21 | 23 | 25), Some(1 | 2))
                    | (Some(23 | 25), Some(3))
            )
        {
            report.confirm.push("Review the declared submapper separately. This check covers only its parent mapper limits.");
        }
        if q.prg_bytes == 512 * KIB && q.chr_bytes == 512 * KIB {
            report.guidance.push("For direct 512 + 512, MMC5 ELROM or SL-5020B (12:0) require other hardware. Changing a header cannot add a bank selector.");
        }
        if (mmc3 || q.mapper.is_none() && filter.is_none()) && q.chr_bytes > 256 * KIB {
            report.guidance.push("Use --example express or --example views for shared tiles in 256 KiB CHR ROM, or --example cloudwake if packed graphics and code fit in PRG with 8 KiB CHR RAM.");
        }
        report.status = if !report.conflicts.is_empty() {
            "unsupported"
        } else if !report.confirm.is_empty() {
            "review"
        } else {
            "within_limits"
        };
        Ok(report)
    }

    fn html(&self, filter: Option<&str>) -> R<String> {
        // The snapshot is the same assessment used by CLI and stdio.
        // Emit no image bytes or local filename, and prevent script-tag
        // termination even if the fixed labels acquire special characters.
        let payload = serde_json::to_string(&json!({
            "check": self,
            "filter": filter,
            "profiles": PROFILES,
        }))?
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
        Ok(include_str!("cart/planner.html")
            .replace("@@CSS@@", include_str!("cart/planner.css"))
            .replace("@@JS@@", include_str!("cart/planner.js"))
            .replace("@@DATA@@", &payload))
    }

    fn text(&self) -> String {
        let mut out = format!(
            "{}  /  {}  /  ROM address limits in KiB\n",
            self.board, self.status
        );
        if let Some(q) = self.request {
            let quantity = |n: u64| {
                if n.is_multiple_of(KIB) {
                    format!("{} KiB", n / KIB)
                } else {
                    format!("{n} bytes")
                }
            };
            let _ = writeln!(
                out,
                "{}    PRG ROM {}    CHR ROM {}    CHR RAM {}",
                q.format,
                quantity(q.prg_bytes),
                quantity(q.chr_bytes),
                quantity(q.chr_ram_bytes)
            );
            if let Some(n) = q.prg_ram_bytes {
                let _ = writeln!(out, "PRG RAM {} including save RAM", quantity(n));
            }
            if let Some(id) = q.mapper {
                let _ = writeln!(
                    out,
                    "Mapper {id}    Submapper {}",
                    q.submapper
                        .map_or_else(|| "unspecified".into(), |s| s.to_string())
                );
            }
        }
        if !self.profiles.is_empty() {
            out.push_str("\nProfile       PRG    CHR   ROM size\n");
        }
        for r in &self.profiles {
            let p = r.mapper;
            let fit = match r.fits_rom_limits {
                None => "-",
                Some(true) => "within limits",
                Some(false) => "exceeds limits",
            };
            let _ = writeln!(
                out,
                "{:<11} {:>5}  {:>5}   {fit}",
                p.name, p.max_prg_kib, p.max_chr_kib
            );
        }
        for msg in self
            .conflicts
            .iter()
            .chain(&self.confirm)
            .chain(&self.guidance)
        {
            let _ = writeln!(out, "\n{msg}");
        }
        let _ = write!(
            out,
            "\nNo physical cartridge was accessed. Limits alone cannot certify firmware or board wiring.\n{MAPPING}"
        );
        out
    }
}

fn query(
    image: Option<&str>,
    mapper: Option<&str>,
    prg: Option<usize>,
    chr: Option<usize>,
) -> R<Assessment> {
    let need = match (image, prg, chr) {
        (Some(path), None, None) => Some(read_header(path.as_ref())?),
        (None, Some(p), Some(c)) => Some(plan(p, c)?),
        (None, None, None) => None,
        _ => return Err("E8101 give one ROM path or both --prg and --chr in KiB".into()),
    };
    Assessment::evaluate(need, mapper)
}

pub(super) fn cli(a: &Args) -> R<Value> {
    if a.pos.len() > 1 {
        return Err("E8101 provide a single cartridge image".into());
    }
    if let Some(flag) = a.flags.keys().find(|k| {
        !matches!(
            k.as_str(),
            "json" | "jsonl" | "ai" | "compact" | "mapper" | "prg" | "chr" | "strict" | "html"
        )
    }) {
        return Err(format!("E8101 unsupported cartridge option --{flag}").into());
    }
    let size = |key: &str| -> R<Option<usize>> {
        if !a.has(key) {
            return Ok(None);
        }
        Ok(Some(
            a.num(key, 0, 65536).map_err(|e| format!("E8101 {e}"))?,
        ))
    };
    let report = query(
        a.pos.first().map(String::as_str),
        a.val("mapper"),
        size("prg")?,
        size("chr")?,
    )?;
    if a.has("strict") && report.request.is_none() {
        return Err("E8101 --strict needs an image or both requested sizes".into());
    }
    let html = a.val("html").map(Path::new);
    if let Some(path) = html {
        output::preflight(a.pos.iter().map(Path::new), &[path.to_owned()])?;
        output::write(path, report.html(a.val("mapper"))?.as_bytes())?;
    }
    if !["json", "jsonl", "ai", "compact"].iter().any(|k| a.has(k)) {
        let mut message = report.text();
        if let Some(path) = html {
            let _ = write!(message, "\nOffline planner saved to {}", path.display());
        }
        if a.has("strict") && report.status != "within_limits" {
            return Err(format!("E8102 {message}").into());
        }
        return Ok(json!(message));
    }
    let mut value = serde_json::to_value(&report)?;
    if let Some(path) = html {
        value["html"] = json!(path);
    }
    if a.has("strict") {
        value["passed"] = json!(report.status == "within_limits");
    }
    Ok(value)
}

pub(super) fn protocol(v: &Value) -> R<Value> {
    let text = |k: &str| -> R<Option<&str>> {
        v.get(k)
            .map(|x| {
                x.as_str()
                    .ok_or_else(|| format!("E8101 {k} must be a string").into())
            })
            .transpose()
    };
    let size = |k: &str| -> R<Option<usize>> {
        v.get(k)
            .map(|x| {
                x.as_u64()
                    .filter(|n| *n <= 65536)
                    .map(|n| n as usize)
                    .ok_or_else(|| {
                        format!("E8101 {k} must be a nonnegative integer at most 65536").into()
                    })
            })
            .transpose()
    };
    if let Some(key) = v.as_object().into_iter().flat_map(|m| m.keys()).find(|k| {
        !matches!(
            k.as_str(),
            "method" | "version" | "id" | "path" | "mapper" | "prg_kib" | "chr_kib"
        )
    }) {
        return Err(format!("E8101 unknown cart field {key}").into());
    }
    let mapper = match v.get("mapper") {
        Some(n) if n.is_u64() => Some(n.to_string()),
        _ => text("mapper")?.map(String::from),
    };
    let report = query(
        text("path")?,
        mapper.as_deref(),
        size("prg_kib")?,
        size("chr_kib")?,
    )?;
    Ok(serde_json::to_value(report)?)
}
