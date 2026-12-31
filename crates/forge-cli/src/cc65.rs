//! Optional ld65 v2 source lookup. The .dbg carries no image hash.
//! Validate addresses against this ROM and never treat the result as
//! executable provenance or an instruction-policy certificate.
use super::*;
use std::collections::{BTreeSet, btree_map::Entry};

type Fields<'a> = BTreeMap<&'a str, &'a str>;

fn number(raw: &str) -> R<usize> {
    Ok(
        if let Some(h) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
            usize::from_str_radix(h, 16)?
        } else {
            raw.parse()?
        },
    )
}
fn get<'a>(f: &Fields<'a>, k: &str) -> R<&'a str> {
    f.get(k)
        .copied()
        .ok_or_else(|| format!("missing {k}").into())
}
fn numfield(f: &Fields<'_>, k: &str) -> R<usize> {
    number(get(f, k)?)
}
fn fields(mut data: &str) -> R<Fields<'_>> {
    let mut out = BTreeMap::new();
    while !data.is_empty() {
        let (k, rest) = data.split_once('=').ok_or("expected key=value")?;
        if k.is_empty()
            || k.len() > 64
            || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err("invalid field key".into());
        }
        // Backslashes in quoted Windows paths are literal. A comma in
        // quotes belongs to the name and does not terminate the field.
        let value;
        if let Some(quoted) = rest.strip_prefix('"') {
            let (v, tail) = quoted.split_once('"').ok_or("unterminated name")?;
            data = if tail.is_empty() {
                ""
            } else {
                tail.strip_prefix(',').ok_or("trailing quoted value")?
            };
            value = v;
        } else {
            (value, data) = rest.split_once(',').unwrap_or((rest, ""));
        }
        if out.len() >= 64 || out.insert(k, value).is_some() {
            return Err("duplicate or excessive fields".into());
        }
    }
    Ok(out)
}

#[derive(Clone, Copy)]
struct Seg {
    pc: usize,
    len: usize,
    output: Option<usize>,
}
#[derive(Clone, Copy)]
struct Span {
    seg: usize,
    start: usize,
    len: usize,
    data: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Line {
    file: usize,
    n: usize,
    kind: usize,
}
struct Sym<'a> {
    name: &'a str,
    value: u16,
    seg: usize,
}
#[derive(Default)]
struct Database<'a> {
    files: BTreeMap<usize, &'a str>,
    segments: BTreeMap<usize, Seg>,
    spans: BTreeMap<usize, Span>,
    line_ids: BTreeSet<usize>,
    symbol_ids: BTreeSet<usize>,
    lines: Vec<(usize, Line)>,
    symbols: Vec<Sym<'a>>,
}
fn add<V>(table: &mut BTreeMap<usize, V>, id: usize, item: V) -> R<()> {
    if table.insert(id, item).is_some() {
        return Err(format!("duplicate id {id}").into());
    }
    Ok(())
}

impl<'a> Database<'a> {
    fn parse(text: &'a str) -> R<Self> {
        let mut db = Self::default();
        let mut records = text.trim_start_matches('\u{feff}').lines();
        let header = records.next().ok_or("empty debug file")?;
        let version = fields(
            header
                .strip_prefix("version\t")
                .ok_or("expected ld65 version header")?,
        )?;
        if get(&version, "major")? != "2" || get(&version, "minor")? != "0" {
            return Err("only ld65 debug version 2.0 is supported".into());
        }
        for (n, row) in records.enumerate() {
            if n >= 262144 || row.len() > 1 << 20 {
                return Err("ld65 record or document budget exceeded".into());
            }
            if row.is_empty() {
                continue;
            }
            db.accept(row)
                .map_err(|e| format!("debug file line {}: {e}", n + 2))?;
        }
        Ok(db)
    }
    fn accept(&mut self, row: &'a str) -> R<()> {
        let (kind, rest) = row
            .split_once('\t')
            .ok_or("expected tab after record name")?;
        if !matches!(kind, "file" | "line" | "seg" | "span" | "sym") {
            return Ok(());
        }
        let f = fields(rest)?;
        let id = numfield(&f, "id")?;
        match kind {
            "file" => {
                let name = get(&f, "name")?;
                if name.is_empty() || name.len() > 4096 || name.chars().any(char::is_control) {
                    return Err("invalid source name".into());
                }
                add(&mut self.files, id, name)?;
            }
            "seg" => add(
                &mut self.segments,
                id,
                Seg {
                    pc: numfield(&f, "start")?,
                    len: numfield(&f, "size")?,
                    output: f.get("ooffs").map(|s| number(s)).transpose()?,
                },
            )?,
            "span" => add(
                &mut self.spans,
                id,
                Span {
                    seg: numfield(&f, "seg")?,
                    start: numfield(&f, "start")?,
                    len: numfield(&f, "size")?,
                    data: f.contains_key("type"),
                },
            )?,
            "line" => {
                if !self.line_ids.insert(id) {
                    return Err("duplicate line".into());
                }
                if let Some(spans) = f.get("span") {
                    let l = Line {
                        file: numfield(&f, "file")?,
                        n: numfield(&f, "line")?,
                        kind: f.get("type").map(|v| number(v)).transpose()?.unwrap_or(0),
                    };
                    if l.n > 16_777_216 {
                        return Err("line number exceeds limit".into());
                    }
                    for s in spans.split('+') {
                        if self.lines.len() >= 524288 {
                            return Err("too many line/spans".into());
                        }
                        self.lines.push((number(s)?, l));
                    }
                }
            }
            "sym" => {
                if !self.symbol_ids.insert(id) {
                    return Err("duplicate symbol identifier".into());
                }
                if f.get("type") == Some(&"lab")
                    && let Some(seg) = f.get("seg")
                {
                    let name = get(&f, "name")?;
                    if name.len() > 1024 || name.chars().any(char::is_control) {
                        return Err("bad label name".into());
                    }
                    if let Ok(value) = u16::try_from(numfield(&f, "val")?) {
                        self.symbols.push(Sym {
                            name,
                            value,
                            seg: number(seg)?,
                        })
                    }
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Mapped {
    cpu: usize,
    asm: Line,
    c: Option<(usize, Line)>,
}
fn file_label(name: &str) -> String {
    // Foreign absolute names stay display-only. Keep local source names
    // relative so a project with its sources can move to a different host.
    let name = name.replace('\\', "/");
    if name.starts_with('/') || name.contains(':') || name.split('/').any(|p| p == "..") {
        format!("[external] {}", name.rsplit('/').next().unwrap_or_default())
    } else {
        name
    }
}

impl Database<'_> {
    fn debug_map(&self, rom: &[u8], prefer_c: bool) -> R<Value> {
        let m = Machine::new(rom)?;
        let mapper = m.info()["mapper"].as_u64().ok_or("missing mapper")? as u16;
        let bank = forge_asm::mapper(mapper)
            .ok_or("unsupported debug mapper")?
            .prg_bank_kib
            * 1024;
        let end = m.prg_rom().len() + 16;
        if rom[6] & 4 != 0 || end > rom.len() || m.prg_rom() != &rom[16..end] {
            return Err("expected a contiguous iNES or NES 2.0 PRG without a trainer".into());
        }
        let mut points = BTreeMap::<usize, Mapped>::new();
        let mut high = Vec::new();
        let mut ignored = 0;
        // All .dbg offsets are file offsets. Never infer a physical bank
        // from a CPU address in a switchable window.
        for (id, s) in &self.segments {
            if let Some(offset) = s.output
                && s.len > 0
                && s.pc >= 0x8000
                && (offset < 16
                    || s.pc > 65535
                    || s.len > 65536 - s.pc
                    || offset > end
                    || s.len > end - offset)
            {
                return Err(format!("segment {id} is outside CPU PRG or ROM bounds").into());
            }
        }
        for &(id, l) in &self.lines {
            if !self.files.contains_key(&l.file) {
                return Err(format!("unknown file {}", l.file).into());
            }
            let span = self
                .spans
                .get(&id)
                .ok_or_else(|| format!("missing span {id}"))?;
            let seg = self.segments.get(&span.seg).ok_or("unknown segment")?;
            if span.start > seg.len || span.len > seg.len - span.start {
                return Err(format!("span {id} outside segment").into());
            }
            let Some(output) = seg.output else { continue };
            if l.n == 0 || span.len == 0 || seg.pc < 0x8000 || span.data {
                continue;
            }
            let pos = output + span.start;
            let cpu = seg.pc + span.start;
            if l.kind == 1 {
                high.push((pos, cpu, span.len, l));
            } else if l.kind == 0 || l.kind == 2 {
                if span.len != usize::from(forge_asm::opcode(rom[pos]).len) {
                    ignored += 1;
                    continue;
                }
                let mapped = Mapped {
                    cpu,
                    asm: l,
                    c: None,
                };
                match points.entry(pos) {
                    Entry::Vacant(cell) => {
                        cell.insert(mapped);
                    }
                    Entry::Occupied(mut cell) => {
                        let old = cell.get();
                        if old.cpu != cpu {
                            return Err(
                                format!("conflicting CPU addresses for file offset {pos}").into()
                            );
                        }
                        if (l.kind, l) < (old.asm.kind, old.asm) {
                            cell.insert(mapped);
                        }
                    }
                }
            }
        }
        if points.is_empty() {
            return Err("no matching assembly spans in PRG".into());
        }
        let mut annotated = 0;
        let mut visits = 0u32;
        // Match C line ranges only to validated assembly boundaries.
        // More specific spans win. Equal-sized ties use stable file and line IDs.
        for (start, pc, n, l) in high {
            for (&pos, line) in points.range_mut(start..start + n) {
                visits += 1;
                if visits > 2_000_000 {
                    return Err("source range overlap budget exceeded".into());
                }
                if pos + usize::from(forge_asm::opcode(rom[pos]).len) > start + n
                    || line.cpu != pc + (pos - start)
                {
                    continue;
                }
                if line.c.is_none_or(|old| (n, l) < old) {
                    line.c = Some((n, l))
                }
            }
        }
        let names = self
            .files
            .iter()
            .map(|(k, v)| (*k, file_label(v)))
            .collect::<BTreeMap<_, _>>();
        let mut rows = Vec::with_capacity(points.len());
        let mut size = 0usize;
        let mut prev = 0;
        for (&pos, point) in &points {
            if pos < prev {
                return Err(format!("overlapping opcode spans at offset {pos}").into());
            }
            let (asm, len) =
                forge_asm::decode(&rom[pos..end], point.cpu as u16).ok_or("missing opcode")?;
            prev = pos + len;
            let op = forge_asm::opcode(rom[pos]);
            let c = point.c.map(|(_, line)| line);
            annotated += usize::from(c.is_some());
            let source = if prefer_c {
                c.unwrap_or(point.asm)
            } else {
                point.asm
            };
            let file = &names[&source.file];
            size += file.len() + asm.len() + 128;
            if size > 32 << 20 {
                return Err("mapped listing exceeds 32 MiB".into());
            }
            rows.push(json!([
                pos,
                (pos - 16) / bank,
                point.cpu,
                file,
                source.n,
                asm,
                op.cycles,
                true,
                null
            ]));
        }
        let mut markers = BTreeMap::new();
        let mut conflicts = BTreeSet::new();
        for s in &self.symbols {
            let seg = self
                .segments
                .get(&s.seg)
                .ok_or("label in an unknown segment")?;
            let addr = usize::from(s.value);
            if addr < seg.pc || addr - seg.pc > seg.len {
                continue;
            }
            let physical = seg
                .output
                .filter(|_| seg.pc >= 0x8000 && addr - seg.pc < seg.len)
                .map(|base| (base - 16 + (addr - seg.pc)) / bank);
            let label = (s.value, physical);
            if let Some(old) = markers.insert(s.name, label)
                && old != label
            {
                conflicts.insert(s.name);
            }
        }
        let mut symbols = BTreeMap::new();
        let mut banks = BTreeMap::new();
        for (name, (pc, b)) in markers {
            if conflicts.contains(name) {
                continue;
            }
            symbols.insert(name, pc);
            if let Some(bank) = b {
                banks.insert(name, bank);
            }
        }
        let meta = json!({"version":"2.0","source":if prefer_c{"c"}else{"asm"},
            "rom_pair_verified":false,"mapped":rows.len(),"with_c":annotated,
            "skipped_non_instruction_spans":ignored,"symbols":symbols.len(),"ambiguous_symbols":conflicts.len(),
            "warning":"ld65 debug data has no ROM checksum. Confirm that the files come from the same build."});
        let mut map = json!({"cc65":meta,"symbols":symbols,"banks":banks});
        map["instructions"] = Value::Array(rows);
        Ok(map)
    }
}

pub(super) fn import(path: &Path, rom: &[u8], mode: Option<&str>) -> R<Value> {
    let prefer_c = match mode.unwrap_or("c") {
        "c" => true,
        "asm" => false,
        _ => return Err("cc65-lines must be c or asm".into()),
    };
    let data = read(path)?;
    Database::parse(&data)?.debug_map(rom, prefer_c)
}
