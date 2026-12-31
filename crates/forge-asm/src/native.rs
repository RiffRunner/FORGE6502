//! Lossless machine-code export for verified linked images. Linear decoding
//! of arbitrary byte ranges has no way to recover the code/data partition.
//! This path keeps that partition and independently relinks the emitted text.
use super::*;
use std::fmt::Write;
mod debug;
pub use debug::native_from_debug;

const PREFIX: &str = "; forge-native-v1 ";
const FILE: &str = "<native-export>";

fn invalid(message: impl Into<String>) -> Error {
    Error {
        code: "E3114".into(),
        file: FILE.into(),
        line: 1,
        column: 1,
        message: message.into(),
    }
}

/// Read the optional first-line target comment emitted by Image::native_source.
/// This returns metadata. The caller owns the effective opcode policy, sensitive
/// instruction acknowledgement and JAM opt-in. Assembly itself never changes
/// those permissions from a source comment.
pub fn native_config(source: &str) -> Result<Option<Config>, Error> {
    let src = source.trim_start_matches('\u{feff}');
    if !src.starts_with("; forge-native-") {
        return Ok(None);
    }
    let header = src.lines().next().unwrap_or_default();
    let raw = header
        .strip_prefix(PREFIX)
        .ok_or_else(|| invalid("expected a forge-native-v1 header"))?;
    if raw.len() > 4096 {
        return Err(invalid("native target header exceeds 4096 bytes"));
    }
    let cfg: Config = serde_json::from_str(raw)
        .map_err(|e| invalid(format!("invalid native target header: {e}")))?;
    // Config defaults support older objects but a self-contained export must
    // include every setting. Deserializing Config first also detects duplicates.
    let supplied: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| invalid(format!("invalid native target header: {e}")))?;
    if supplied != serde_json::to_value(&cfg).map_err(|e| invalid(e.to_string()))? {
        return Err(invalid("incomplete native target header"));
    }
    cfg.validate().map_err(invalid)?;
    Ok(Some(cfg))
}

fn adjacent(a: &Line, b: &Line) -> bool {
    a.offset + a.bytes.len() == b.offset
        && a.chr == b.chr
        && (a.chr
            || (a.bank == b.bank && usize::from(a.addr) + a.bytes.len() == usize::from(b.addr)))
}

fn data(out: &mut String, bytes: &[u8]) {
    if bytes.len() >= 8 && bytes.iter().all(|b| *b == bytes[0]) {
        let _ = writeln!(out, "    .res {},${:02X}", bytes.len(), bytes[0]);
        return;
    }
    for chunk in bytes.chunks(32) {
        out.push_str("    .hex");
        for group in chunk.chunks(8) {
            out.push(' ');
            for b in group {
                let _ = write!(out, "{b:02X}");
            }
        }
        out.push('\n');
    }
}

fn ranges(i: &Image) -> Vec<(usize, usize)> {
    let mut ranges: Vec<_> = i.ram_allocations.iter().map(|r| (r.start, r.end)).collect();
    ranges.sort_unstable();
    // The debug memory map coalesces adjacent ranges sharing an owner.
    // Native output retains physical occupancy and discards owner names,
    // so normalize all touching intervals for either input representation.
    ranges.dedup_by(|right, left| {
        if left.1 == right.0 {
            left.1 = right.1;
            true
        } else {
            false
        }
    });
    ranges
}

fn sorted(i: &Image) -> Vec<&Line> {
    let mut rows: Vec<_> = i.listing.iter().collect();
    rows.sort_unstable_by_key(|l| l.offset);
    rows
}

// Physical offset, CPU mapping, instruction/operand/data boundary and scope.
// The logical split between adjacent data directives may legitimately differ.
fn coverage<'a>(
    rows: &'a [&Line],
) -> impl Iterator<Item = (usize, Option<usize>, bool, bool, Option<Policy>)> + 'a {
    rows.iter().flat_map(|l| {
        (0..l.bytes.len()).map(move |k| {
            (
                l.offset + k,
                (!l.chr).then_some(usize::from(l.addr) + k),
                l.code,
                l.code && k == 0,
                l.local_policy,
            )
        })
    })
}

impl Image {
    /// Flatten absolute bank locations, occupied RAM ranges, local policies,
    /// instructions and data. This describes the linked program as explicit
    /// native assembly. Original macro bodies, labels and IR are not inferred.
    /// Only returns a listing after exact reassembly and executable validation.
    pub fn native_source(&self, cfg: &Config) -> Result<String, Error> {
        self.verify(cfg)?;
        let config = serde_json::to_string(cfg).map_err(|e| invalid(e.to_string()))?;
        let mut out = format!(
            "{PREFIX}{config}\n; Linked image. Native instructions are explicit.\n.exact on\n"
        );
        if let Some(fill) = self.prg_fill {
            let _ = writeln!(out, ".prgfill ${fill:02X}");
        }
        let ram = ranges(self);
        let mut previous = None;
        for &(start, end) in &ram {
            let segment = match start {
                0..=0xff => "ZEROPAGE",
                0x200..=0x7ff => "BSS",
                _ => "XRAM",
            };
            if previous != Some(segment) {
                let _ = writeln!(out, "\n.segment \"{segment}\"");
                previous = Some(segment);
            }
            let _ = writeln!(out, ".org ${start:04X}\n    .res {}", end - start);
        }

        let rows = sorted(self);
        let mut index = 0;
        let mut scope = None;
        while index < rows.len() {
            let row = rows[index];
            if index == 0 || !adjacent(rows[index - 1], row) {
                let directive = if row.chr { ".chr" } else { ".bank" };
                let _ = writeln!(out, "\n{directive} {},${:04X}", row.bank, row.addr);
            }
            index += 1;
            if row.code {
                if row.local_policy != scope {
                    scope = row.local_policy;
                    if let Some(policy) = scope {
                        let _ = writeln!(out, ".opcodes {policy}");
                    } else {
                        out.push_str(".opcodes default\n");
                    }
                }
                let (instruction, _) = decode(&row.bytes, row.addr)
                    .ok_or_else(|| invalid("empty instruction in native listing"))?;
                let _ = writeln!(out, "    {instruction:<18} ; ${:04X}", row.addr);
            } else {
                while index < rows.len()
                    && !rows[index].code
                    && adjacent(rows[index - 1], rows[index])
                {
                    index += 1;
                }
                let end = rows[index - 1];
                data(
                    &mut out,
                    &self.rom[row.offset..end.offset + end.bytes.len()],
                );
            }
            if out.len() > parser::MAX_BYTES {
                return Err(invalid("native export exceeds the assembler byte limit"));
            }
        }
        if out.lines().count() > limits::MAX_LINES {
            return Err(invalid("native export exceeds the assembler line limit"));
        }
        let object = assemble(FILE, &out, cfg)?;
        let replay = link_executable(&[object], cfg)?;
        if replay.rom != self.rom
            || ranges(&replay) != ram
            || !coverage(&rows).eq(coverage(&sorted(&replay)))
        {
            return Err(invalid(
                "native reassembly changed cartridge bytes, mapping, RAM or instruction boundaries",
            ));
        }
        Ok(out)
    }
}
