//! Opt-in raw nametable uploads. The source is page aligned, each chunk
//! divides a CPU page and all branches stay inside the routine's page.
//! Therefore neither CPU page crossings nor the data values change timing.
use super::*;
use forge_asm::{Config, Policy, assemble_generated, link_executable};
use forge_isa::{Bus, Cpu};
use std::fmt::Write as _;

#[derive(Clone, Copy)]
struct Plan {
    bytes: usize,
    unroll: usize,
}

impl Plan {
    // JSR 6, argument CPX/BCC 5, BIT 4, address setup 42, LDY 2,
    // INX/CPX/RTS 10. A single unrolled burst needs no final INY.
    fn cycles(self) -> usize {
        let Self { bytes, unroll } = self;
        if bytes == unroll {
            return 69 + 11 * bytes - 2;
        }
        let test = if bytes == 256 { 3 } else { 5 };
        69 + 11 * bytes + test * (bytes / unroll) - 1
    }
    fn select(limit: usize) -> Result<Self> {
        for bytes in [256, 128, 64, 32, 16, 8] {
            for unroll in [1, 2, 4, 8, 16, 32] {
                let plan = Self { bytes, unroll };
                // The loop body uses six bytes per transfer. 32 copies
                // fit one page only when no backward branch is needed.
                if unroll == 32 && bytes != 32 {
                    continue;
                }
                if unroll <= bytes && plan.cycles() <= limit {
                    return Ok(plan);
                }
            }
        }
        Err("max_upload_cycles must allow at least 155 CPU cycles including JSR and RTS".into())
    }

    fn emit(self, name: &str, ptr: &str, ppu: usize, raw: &[u8]) -> String {
        let chunks = 1024 / self.bytes;
        let shifts = self.bytes.ilog2() as usize;
        let high = ppu >> 8;
        let mut code = format!(
            r#".pack fixed,256
{name}_data:
"#
        );
        for line in raw.chunks(16) {
            code.push_str("    .byte ");
            for (i, b) in line.iter().enumerate() {
                if i > 0 {
                    code.push(',');
                }
                write!(code, "${b:02x}").unwrap();
            }
            code.push('\n');
        }
        writeln!(
            code,
            r#".endpack
.pack fixed,1,page
{name}:
    cpx #{chunks}
    bcc @valid
    rts
@valid:
    bit $2002
    txa"#
        )
        .unwrap();
        code.push_str(&"    lsr a\n".repeat(8 - shifts));
        // Form source and PPU high bytes from a floor-divided X. Since the
        // source starts at xx00, the two low bytes are always identical.
        writeln!(
            code,
            r#"    clc
    adc #>{name}_data
    sta.b {ptr}+1
    clc
    adc #<({high}-(>{name}_data))
    sta $2006
    txa"#
        )
        .unwrap();
        code.push_str(&"    asl a\n".repeat(shifts));
        writeln!(
            code,
            r#"    sta.b {ptr}
    sta $2006
    ldy #0
@transfer:"#
        )
        .unwrap();
        for i in 0..self.unroll {
            writeln!(code, "    lda ({ptr}),y\n    sta $2007").unwrap();
            if i + 1 < self.bytes {
                code.push_str("    iny\n");
            }
        }
        if self.unroll < self.bytes {
            if self.bytes != 256 {
                writeln!(code, "    cpy #{}", self.bytes).unwrap();
            }
            code.push_str("    bne @transfer\n");
        }
        writeln!(code, "    inx\n    cpx #{chunks}\n    rts\n.endpack").unwrap();
        code
    }
}

struct Probe {
    memory: Vec<u8>,
    zp: u16,
    status: usize,
    source: usize,
    reads: Vec<usize>,
    writes: Vec<(u16, u8)>,
    unexpected: Option<u16>,
}

impl Bus for Probe {
    fn read(&mut self, addr: u16) -> u8 {
        match addr {
            0x2002 if self.writes.is_empty() => self.status += 1,
            0x0100..=0x01ff => {}
            _ if (self.zp..=self.zp + 1).contains(&addr) => {}
            0..=0x7fff => self.unexpected = Some(addr),
            _ if (self.source..self.source + 1024).contains(&(addr as usize)) => {
                self.reads.push(addr as usize - self.source)
            }
            _ => {}
        }
        self.memory[addr as usize]
    }
    fn write(&mut self, addr: u16, val: u8) {
        match addr {
            0x2006 | 0x2007 => self.writes.push((addr, val)),
            0x0100..=0x01ff => self.memory[addr as usize] = val,
            _ if (self.zp..=self.zp + 1).contains(&addr) => self.memory[addr as usize] = val,
            _ => self.unexpected = Some(addr),
        }
    }
}

fn verify(source: &str, ptr: &str, plan: Plan, pages: &[Page], raw: &[u8]) -> Result<usize> {
    let cfg = Config {
        policy: Policy::Official,
        ..Config::default()
    };
    let mut checks = String::from(".org $8000\n");
    for page in pages {
        writeln!(checks, "{}_test: jsr {}\n    rts", page.name, page.name).unwrap();
    }
    checks.push_str(source);
    let obj = assemble_generated("<upload>", &checks, &cfg).map_err(|e| e.to_string())?;
    let img = link_executable(&[obj], &cfg).map_err(|e| e.to_string())?;
    let mut bus = Probe {
        memory: vec![0; 65536],
        zp: img.symbols[ptr],
        status: 0,
        source: 0,
        reads: vec![],
        writes: vec![],
        unexpected: None,
    };
    bus.memory[0x8000..].copy_from_slice(&img.rom[16..32784]);
    let start_sp = Cpu::default().s;
    let chunks = 1024 / plan.bytes;
    for (page, data) in pages.iter().zip(raw.chunks(1024)) {
        let name = &page.name;
        let start = img.symbols[&format!("{name}_test")];
        let src = img.symbols[&format!("{name}_data")] as usize;
        if src % 256 != 0
            || !(0x8000..=0xfc00).contains(&src)
            || bus.memory[src..src + 1024] != *data
        {
            return Err("nametable uploader source or alignment mismatch".into());
        }
        bus.source = src;
        for i in 0..=255 {
            bus.status = 0;
            bus.writes.clear();
            bus.reads.clear();
            let mut cpu = Cpu {
                pc: start,
                x: i as u8,
                y: 0xff,
                a: 0xa5,
                p: 0xef,
                ..Cpu::default()
            };
            let mut cycles = 0;
            let mut peak = 0;
            while cpu.pc != start + 3 {
                cycles += cpu.step(&mut bus).cycles as usize;
                if cpu.halt.is_some()
                    || cpu.s > start_sp
                    || cycles > 5000
                    || bus.unexpected.is_some()
                {
                    return Err(format!("unexpected upload execution in {name} for X={i}"));
                }
                peak = peak.max(start_sp - cpu.s);
            }
            let mask = if i < chunks { 1 } else { 0 };
            if cpu.s != start_sp
                || peak != 2
                || (cpu.x as usize) != i + mask
                || (cpu.p & 1 != 0) != (i + mask >= chunks)
                || bus.status != mask
            {
                return Err(format!(
                    "upload calling convention mismatch in {name} for X={i}"
                ));
            }
            if i >= chunks {
                if cycles != 16 || !bus.writes.is_empty() || !bus.reads.is_empty() {
                    return Err("invalid upload index must return in 16 cycles without I/O".into());
                }
                continue;
            }
            let offset = i * plan.bytes;
            let ppu = page.ppu + offset;
            if cycles != plan.cycles()
                || !bus.reads.iter().copied().eq(offset..offset + plan.bytes)
                || bus.writes.len() != plan.bytes + 2
                || bus.writes[0] != (0x2006, (ppu >> 8) as u8)
                || bus.writes[1] != (0x2006, ppu as u8)
                || !bus.writes[2..]
                    .iter()
                    .copied()
                    .eq(data[offset..offset + plan.bytes]
                        .iter()
                        .map(|&b| (0x2007, b)))
            {
                return Err(format!(
                    "upload bus or timing mismatch in {name} for X={i}, expected {} cycles and saw {cycles}",
                    plan.cycles()
                ));
            }
        }
    }
    let instructions = img
        .listing
        .iter()
        .filter(|l| l.code)
        .map(|l| l.bytes.len())
        .sum::<usize>();
    instructions
        .checked_sub(pages.len() * 4)
        .ok_or_else(|| "missing upload test call bytes".into())
}

struct Page {
    name: String,
    ppu: usize,
}

pub(super) fn generate(
    options: &Value,
    prefix: &str,
    report: &mut Value,
    files: &mut Outputs,
) -> Result<()> {
    let limit = number(options, "max_upload_cycles", 0, u32::MAX)? as usize;
    if text(options, "destination", "ppu")? != "ppu"
        || flag(options, "compress", false)?
        || [
            "streams",
            "zp",
            "max_packed_bytes",
            "decoder",
            "decoder_policy",
            "decoder_address",
            "stream_address",
            "ram_address",
            "max_decoder_bytes",
            "max_decoder_cycles",
            "max_decoder_stack",
        ]
        .iter()
        .any(|&field| options.get(field).is_some())
    {
        return Err(
            "max_upload_cycles requires raw PPU background data without RLE or decoder settings"
                .into(),
        );
    }
    let plan = Plan::select(limit)?;
    let raw = files
        .get("nam")
        .ok_or("max_upload_cycles requires a background")?;
    let ptr = format!("{prefix}_upload_ptr");
    let mut source = format!(
        r#"; Raw nametable upload, {} cycles from JSR through RTS.
; X = chunk. Returns X advanced and carry set when done.
; A, Y, flags and two ZP bytes clobbered. PPUCTRL increment must be 1.
; Reads PPUSTATUS to reset the latch. Restore scroll after the call.
.pack zp
{ptr}: .res 2
.endpack
"#,
        plan.cycles()
    );
    let mut pages = vec![];
    let mut routines = vec![];
    for (index, data) in raw.chunks(1024).enumerate() {
        let ppu = report
            .get("pages")
            .and_then(|p| p[index]["ppu_address"].as_u64())
            .unwrap_or(0x2000) as usize;
        let name = format!("{prefix}_nam{index:02}_upload");
        source.push_str(&plan.emit(&name, &ptr, ppu, data));
        routines.push(json!({"name":name,"page":index,"ppu_address":ppu}));
        pages.push(Page { name, ppu });
    }
    let code = verify(&source, &ptr, plan, &pages, raw)?;
    report["upload"] = json!({
        "cycles":plan.cycles(), "max_upload_cycles":limit,
        "invalid_index_cycles":16, "includes_jsr_rts":true,
        "chunk_bytes":plan.bytes, "chunks_per_page":1024/plan.bytes,
        "cycles_per_page":plan.cycles()*(1024/plan.bytes),
        "unroll":plan.unroll, "routines":routines,
        "code_bytes":code,"descriptor_bytes":0,"data_bytes":raw.len(),
        "rom_bytes":code+raw.len(),"zp_bytes":2,"stack_bytes_including_call":2,
        "verified_indices":256*pages.len(),"dma":false,"interrupts":false
    });
    files.insert("upload.s".into(), source.into_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_selected_chunk_layout_runs_all_256_indices() {
        let mut seen = std::collections::BTreeSet::new();
        let mut prior = 0;
        for limit in 155..=4000 {
            let plan = Plan::select(limit).unwrap();
            assert!(plan.bytes >= prior && plan.cycles() <= limit);
            prior = plan.bytes;
            if !seen.insert((plan.bytes, plan.unroll)) {
                continue;
            }
            assert_eq!(plan.cycles(), limit);
            let mut files = Outputs::new();
            files.insert(
                "nam".to_owned(),
                (0..1024).map(|i| (i * 17) as u8).collect(),
            );
            let mut report = json!({});
            generate(
                &json!({"max_upload_cycles":limit}),
                "steps",
                &mut report,
                &mut files,
            )
            .unwrap();
            assert_eq!(report["upload"]["cycles"], limit);
            assert_eq!(report["upload"]["verified_indices"], 256);
        }
        assert_eq!(seen.len(), 30);
    }
}
