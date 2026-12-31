//! Recover the machine-code partition from a v1 debugger sidecar. Neither
//! its addresses nor its rendering of an instruction are trusted as bytes.
//! The ROM supplies all bytes. Field lengths, memory geometry, instruction
//! coverage, opcode eligibility and executable edges are independently checked.
use super::*;
use serde_json::Value;
use std::iter::Peekable;

fn number(v: &Value) -> Result<usize, Error> {
    v.as_u64()
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| invalid("expected a nonnegative debug-map integer"))
}

fn instructions(debug: &Value, rom: &[u8], prg_end: usize) -> Result<Vec<Line>, Error> {
    let rows = debug["instructions"]
        .as_array()
        .ok_or_else(|| invalid("missing debug instruction array"))?;
    if rows.len() > limits::MAX_NODES {
        return Err(invalid("debug instruction count exceeds object limit"));
    }
    let mut lines = Vec::with_capacity(rows.len());
    for row in rows {
        let row = row
            .as_array()
            .filter(|r| matches!(r.len(), 7 | 9))
            .ok_or_else(|| invalid("expected a 7-field or 9-field debug instruction"))?;
        let offset = number(&row[0])?;
        if !(16..prg_end).contains(&offset) {
            return Err(invalid("debug instruction starts outside PRG"));
        }
        let op = opcode(rom[offset]);
        let end = offset + usize::from(op.len);
        let addr =
            u16::try_from(number(&row[2])?).map_err(|_| invalid("invalid instruction address"))?;
        if end > prg_end
            || number(&row[6])? != usize::from(op.cycles)
            || !row[3]
                .as_str()
                .is_some_and(|s| s.len() <= limits::MAX_PATH && !s.contains('\0'))
            || row[5].as_str()
                != decode(&rom[offset..end], addr)
                    .as_ref()
                    .map(|(s, _)| s.as_str())
        {
            return Err(invalid(format!(
                "debug instruction disagrees with ROM at offset {offset}"
            )));
        }
        let (explicit, local_policy) = if row.len() == 9 {
            (
                row[7]
                    .as_bool()
                    .ok_or_else(|| invalid("invalid instruction provenance"))?,
                Option::<Policy>::deserialize(&row[8])
                    .map_err(|_| invalid("invalid local opcode policy"))?,
            )
        } else {
            // An old listing gives no evidence of an explicit request.
            (false, None)
        };
        lines.push(Line {
            file: FILE.into(),
            line: number(&row[4])?,
            bank: number(&row[1])?,
            addr,
            offset,
            code: true,
            chr: false,
            explicit,
            local_policy,
            cycles: op.cycles,
            bytes: rom[offset..end].to_vec(),
        });
    }
    lines.sort_unstable_by_key(|l| l.offset);
    if lines
        .windows(2)
        .any(|pair| pair[0].offset + pair[0].bytes.len() > pair[1].offset)
    {
        return Err(invalid("overlapping debug instructions"));
    }
    Ok(lines)
}

struct Recovery {
    image: Image,
    next: Peekable<std::vec::IntoIter<Line>>,
}

impl Recovery {
    fn rom_segment(
        &mut self,
        bank: &BankUsage,
        file_base: usize,
        chr: bool,
        seg: Segment,
    ) -> Result<(), Error> {
        use SegmentKind::*;
        if chr != seg.cpu_start.is_none() || seg.name.is_some() {
            return Err(invalid("incorrect ROM segment mapping"));
        }
        let first = self.image.listing.len();
        let end = file_base + seg.end;
        let mut offset = file_base + seg.start;
        while offset < end {
            if self.image.listing.len() >= limits::MAX_NODES {
                return Err(invalid("debug listing exceeds object limit"));
            }
            let within = offset - file_base;
            let addr = match seg.cpu_start {
                Some(start) => usize::from(start) + (within - seg.start),
                None => within,
            };
            let addr = u16::try_from(addr)
                .map_err(|_| invalid("debug segment wraps the CPU address space"))?;
            let upcoming = self.next.peek().map_or(end, |l| l.offset);
            if upcoming < offset {
                return Err(invalid("instruction outside declared memory segments"));
            }
            if upcoming == offset {
                let line = self
                    .next
                    .next()
                    .ok_or_else(|| invalid("missing debug instruction"))?;
                if chr
                    || !matches!(seg.kind, Code | Trampoline | Selector | Bootstrap)
                    || line.bank != bank.bank
                    || line.addr != addr
                    || offset + line.bytes.len() > end
                {
                    return Err(invalid(
                        "debug instruction disagrees with segment boundary or bank",
                    ));
                }
                offset += line.bytes.len();
                self.image.listing.push(line);
            } else {
                if matches!(seg.kind, Code | Trampoline | Selector) {
                    return Err(invalid("missing instruction in executable debug segment"));
                }
                let stop = end.min(upcoming);
                self.image.listing.push(Line {
                    file: FILE.into(),
                    line: 1,
                    bank: bank.bank,
                    addr,
                    offset,
                    code: false,
                    chr,
                    explicit: false,
                    local_policy: None,
                    cycles: 0,
                    bytes: self.image.rom[offset..stop].to_vec(),
                });
                offset = stop;
            }
        }
        match seg.kind {
            Reservation | Alignment | Conflict | Bootstrap | Trampoline | Selector => {
                self.image.tag_rows(first, seg.kind)
            }
            Code | Data | Vectors => {}
            Fixed | Shared => return Err(invalid("RAM classification in ROM segment")),
        }
        let used = seg.end - seg.start;
        if chr {
            self.image.chr_used += used;
        } else {
            self.image.prg_used += used;
        }
        Ok(())
    }

    fn region(&mut self, key: &str, expected: &RegionUsage, actual: &Value) -> Result<(), Error> {
        if expected.banks.is_empty() {
            return Ok(());
        }
        let banks = actual["banks"]
            .as_array()
            .filter(|a| a.len() == expected.banks.len())
            .ok_or_else(|| invalid(format!("incorrect bank count for {key}")))?;
        for (bank, raw) in expected.banks.iter().zip(banks) {
            let parts = raw["segments"]
                .as_array()
                .filter(|parts| parts.len() <= bank.capacity)
                .ok_or_else(|| invalid(format!("missing or excessive segments in {key}")))?;
            let mut cursor = bank.base;
            for part in parts {
                if part["name"].as_str().is_some_and(|s| s.len() > 512) {
                    return Err(invalid("oversized RAM symbol"));
                }
                let seg = Segment::deserialize(part)
                    .map_err(|_| invalid(format!("invalid {key} segment")))?;
                if seg.start < cursor || seg.start >= seg.end || seg.end > bank.base + bank.capacity
                {
                    return Err(invalid(format!("overlapping or invalid {key} segment")));
                }
                cursor = seg.end;
                if let Some(base) = bank.file_offset {
                    self.rom_segment(bank, base, key == "chr", seg)?;
                } else {
                    self.image.ram_allocations.push(RamAllocation {
                        name: seg.name.unwrap_or_default(),
                        start: seg.start,
                        end: seg.end,
                        kind: seg.kind,
                    });
                }
            }
        }
        Ok(())
    }
}

/// Export a Forge cartridge with complete v1 instruction and memory sidecars.
/// Supply the matching build report target with the caller's policy limits.
/// CRC32 pairs artifacts against accidental mixups. It cannot authenticate
/// provenance. Only use sidecars from a trusted build for a source audit.
pub fn native_from_debug(rom: &[u8], cfg: &Config, debug: &Value) -> Result<String, Error> {
    let header = cfg.header().map_err(invalid)?;
    if rom.len() != 16 + (cfg.prg_kib + cfg.chr_kib) * 1024 || rom[..16] != header {
        return Err(invalid("native export target and cartridge disagree"));
    }
    if debug["version"].as_u64() != Some(1)
        || debug["crc32"].as_u64() != Some(u64::from(crc32fast::hash(rom)))
    {
        return Err(invalid("missing, unsupported or mismatched debug sidecar"));
    }
    let code = instructions(debug, rom, 16 + cfg.prg_kib * 1024)?;
    let prg_fill = debug["memory"]
        .get("prg_fill")
        .map(|v| u8::try_from(number(v)?).map_err(|_| invalid("debug PRG fill must be in 0..255")))
        .transpose()?;
    let mut data = Recovery {
        image: Image {
            rom: rom.to_vec(),
            symbols: BTreeMap::new(),
            listing: vec![],
            warnings: vec![],
            prg_used: 0,
            prg_fill,
            chr_used: 0,
            symbol_banks: BTreeMap::new(),
            ram_allocations: vec![],
            ram_views: vec![],
            rom_allocations: vec![],
        },
        next: code.into_iter().peekable(),
    };
    // Derive all offsets and lengths from the validated board configuration.
    // Do not allocate based on any capacity field in the supplied JSON.
    let geometry = data.image.memory_map(cfg)?;
    let memory = &debug["memory"];
    if !memory.is_object() {
        return Err(invalid(
            "debug sidecar lacks a memory map. Rebuild the source to record physical code and data ranges",
        ));
    }
    for (key, region) in [
        ("zp", &geometry.zp),
        ("ram", &geometry.ram),
        ("sram", &geometry.sram),
        ("prg", &geometry.prg),
        ("chr", &geometry.chr),
    ] {
        data.region(key, region, &memory[key])?;
    }
    if data.next.peek().is_some() {
        return Err(invalid(
            "debug instructions outside declared memory segments",
        ));
    }
    if let Some(raw) = memory.get("ram_views") {
        for val in raw
            .as_array()
            .filter(|v| v.len() <= memory::MAX_RAM_RANGES)
            .ok_or_else(|| invalid("invalid RAM view list"))?
        {
            if val["name"].as_str().is_some_and(|s| s.len() > 510)
                || val["owner"].as_str().is_some_and(|s| s.len() > 255)
            {
                return Err(invalid("oversized RAM view name"));
            }
            data.image
                .ram_views
                .push(RamView::deserialize(val).map_err(|_| invalid("invalid RAM view"))?);
        }
    }
    let actual = data.image.memory_map(cfg)?;
    if serde_json::to_value(actual).map_err(|e| invalid(e.to_string()))? != *memory {
        return Err(invalid(
            "debug map differs from reconstructed physical layout",
        ));
    }
    data.image.native_source(cfg)
}
