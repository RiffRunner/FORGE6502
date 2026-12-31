//! RLE packets use 0 as terminator, 1..127 for literal counts, and 128..255
//! for repeats of the following byte (length = control - 125). Dynamic
//! programming minimizes packed bytes over this bounded packet grammar.
use super::*;
use forge_asm::{Config, Policy, assemble_generated, link_executable};
use forge_isa::{Bus, Cpu};

pub(super) fn validate_options(options: &Value) -> Result<()> {
    if !matches!(
        text(options, "decoder", "auto")?,
        "auto" | "compact" | "indexed" | "burst"
    ) {
        return Err("decoder must be auto, compact, indexed or burst".into());
    }
    if !matches!(text(options, "destination", "ram")?, "ram" | "ppu") {
        return Err("destination must be ram or ppu".into());
    }
    flag(options, "compress", false)?;
    number(options, "zp", 0xd8, 254)?;
    number(options, "max_decoder_bytes", 65535, 65535)?;
    number(options, "max_decoder_cycles", 3_000_000, u32::MAX)?;
    number(options, "max_decoder_stack", 255, 255)?;
    number(options, "decoder_address", 0x8004, 65535)?;
    number(options, "stream_address", 0x9000, 65535)?;
    number(options, "ram_address", 0x6000, 65535)?;
    if !matches!(text(options, "decoder_policy", "speed")?, "speed" | "size") {
        return Err("decoder_policy must be speed or size".into());
    }
    Ok(())
}

/// Candidate ends arrive in descending order. A later end with a strictly
/// lower value dominates all worse candidates until they expire. On ties keep
/// both entries, using the longest packet first for byte-stable encoding.
#[derive(Default)]
struct Minima(std::collections::VecDeque<(usize, usize)>);
impl Minima {
    fn offer(&mut self, end: usize, score: usize, limit: usize) -> (usize, usize) {
        while self.0.front().is_some_and(|&(j, _)| j > limit) {
            self.0.pop_front();
        }
        while self.0.back().is_some_and(|&(_, cost)| cost > score) {
            self.0.pop_back();
        }
        self.0.push_back((end, score));
        self.0[0]
    }
}

pub fn pack(data: &[u8]) -> Vec<u8> {
    // For a literal ending at j, minimize 1 - i + (j + best[j]).
    // For a repeat ending at j, minimize 2 + best[j] in this uniform run.
    // The only new scores needed at i are best[i+1] and best[i+3].
    let mut literal = Minima::default();
    let mut repeat = Minima::default();
    let mut next = [1, 0, 0]; // terminating tag costs one byte
    let mut tags = vec![0; data.len()];
    let mut run = 0usize;
    for i in (0..data.len()).rev() {
        let (end, score) = literal.offer(i + 1, next[0] + i + 1, i + 127);
        let mut size = score - i + 1;
        tags[i] = (end - i) as u8;
        if data.get(i + 1) == Some(&data[i]) {
            run += 1;
        } else {
            run = 1;
            repeat.0.clear();
        }
        if run >= 3 {
            let (end, score) = repeat.offer(i + 3, next[2], i + 130);
            if score + 2 <= size {
                size = score + 2;
                tags[i] = (end - i + 125) as u8;
            }
        }
        next = [size, next[0], next[1]];
    }
    let mut out = Vec::with_capacity(next[0]);
    let mut i = 0;
    while i < data.len() {
        let tag = tags[i];
        out.push(tag);
        if tag > 127 {
            out.push(data[i]);
            i += tag as usize - 125
        } else {
            out.extend_from_slice(&data[i..i + tag as usize]);
            i += tag as usize
        }
    }
    out.push(0);
    out
}

pub fn unpack(mut data: &[u8], max_output: usize) -> Result<Vec<u8>> {
    let mut out = vec![];
    loop {
        let (&tag, tail) = data.split_first().ok_or("missing RLE terminator")?;
        if tag == 0 {
            if !tail.is_empty() {
                return Err("trailing bytes after RLE terminator".into());
            }
            return Ok(out);
        }
        let count = if tag < 128 {
            tag as usize
        } else {
            tag as usize - 125
        };
        if count > max_output - out.len() {
            return Err("RLE output exceeds configured maximum".into());
        }
        if tag > 127 {
            let (&value, rest) = tail.split_first().ok_or("missing RLE repeat byte")?;
            data = rest;
            out.resize(out.len() + count, value);
        } else {
            out.extend_from_slice(tail.get(..count).ok_or("truncated RLE literal packet")?);
            data = &tail[count..]
        }
    }
}

fn compact(prefix: &str, zp: u32, ppu: bool) -> String {
    let src = zp;
    let srchi = zp + 1;
    let dst = zp + 2;
    let dsthi = zp + 3;
    let put = if ppu {
        String::from("    sta $2007\n    rts")
    } else {
        format!(
            r#"    sta (${dst:02x}),y
    inc ${dst:02x}
    bne @ret
    inc ${dsthi:02x}
@ret:
    rts"#
        )
    };
    let destination = if ppu {
        "Set PPUADDR and PPUCTRL increment first.".into()
    } else {
        format!("Set destination address in ${dst:02x}/${dsthi:02x}.")
    };
    format!(
        r#"; Source pointer in ${src:02x}/${srchi:02x}. {destination}
; A X Y flags and pointer storage clobbered. Use only trusted compressed data.
{prefix}_unpack:
    ldy #0
@packet:
    jsr @fetch
    beq @done
    bmi @repeat
    tax
@literal:
    jsr @fetch
    jsr @put
    dex
    bne @literal
    jmp @packet
@repeat:
    sec
    sbc #125
    tax
    jsr @fetch
@run:
    jsr @put
    dex
    bne @run
    jmp @packet
@done:
    rts
@fetch:
    lda (${src:02x}),y
    inc ${src:02x}
    bne @ok
    inc ${srchi:02x}
@ok:
    cmp #0
    rts
@put:
{put}
"#
    )
}

/// Y advances relative to the original low address. On each rollover only
/// the pointer high byte changes. At the end, fold Y and the terminator into
/// the low pointer and propagate carry once. No speculative stream reads.
fn indexed_ppu(prefix: &str, zp: u32, burst: bool) -> String {
    let hi = zp + 1;
    // The burst path borrows Y for the residual write count. Save both the
    // incoming Y and the remainder on the stack, thereby using no extra ZP.
    let bulk = if burst {
        format!(
            r#"    cpx #16
    bcc @small
    tya
    pha
    txa
    and #7
    pha
    txa
    lsr a
    lsr a
    lsr a
    tax
    lda (${zp:02x}),y
@burst:
    sta $2007
    sta $2007
    sta $2007
    sta $2007
    sta $2007
    sta $2007
    sta $2007
    sta $2007
    dex
    bne @burst
    tax
    pla
    tay
    beq @restore
    txa
@tail:
    sta $2007
    dey
    bne @tail
@restore:
    pla
    tay
    jmp @advance
@small:"#
        )
    } else {
        String::new()
    };
    format!(
        r#"; Trusted RLE1 stream at ${zp:02x}/${hi:02x}. Configure PPUADDR and increment first.
; A X Y flags and source pointer clobbered.
{prefix}_unpack:
    ldy #0
@packet:
    lda (${zp:02x}),y
    beq @done
    bmi @repeat
    tax
@literal:
    iny
    bne @read
    inc ${hi:02x}
@read:
    lda (${zp:02x}),y
    sta $2007
    dex
    bne @literal
    jmp @advance
@repeat:
    sec
    sbc #125
    tax
    iny
    bne @value
    inc ${hi:02x}
@value:
{bulk}
    lda (${zp:02x}),y
@run:
    sta $2007
    dex
    bne @run
@advance:
    iny
    bne @packet
    inc ${hi:02x}
    jmp @packet
@done:
    tya
    sec
    adc ${zp:02x}
    sta ${zp:02x}
    bcc @ret
    inc ${hi:02x}
@ret:
    rts
"#
    )
}

/// Y is relative to a packet's first literal and to the destination. At
/// most 130 bytes per packet means neither Y nor the byte count wraps.
/// Compute both full pointer increments once per packet, including carries.
fn indexed_ram(prefix: &str, zp: u32) -> String {
    let (hi, dst, dsthi) = (zp + 1, zp + 2, zp + 3);
    format!(
        r#"; Trusted RLE1 stream in ${zp:02x}/${hi:02x}, writable RAM in ${dst:02x}/${dsthi:02x}.
; A X Y flags and both pointers clobbered. Indexed stores perform discarded reads.
{prefix}_unpack:
    ldy #0
@packet:
    lda (${zp:02x}),y
    beq @done
    bmi @repeat
    tax
    inc ${zp:02x}
    bne @literal
    inc ${hi:02x}
@literal:
    lda (${zp:02x}),y
    sta (${dst:02x}),y
    iny
    dex
    bne @literal
    tya
    clc
    adc ${zp:02x}
    jmp @consumed
@repeat:
    sec
    sbc #125
    tax
    iny
    lda (${zp:02x}),y
    ldy #0
@run:
    sta (${dst:02x}),y
    iny
    dex
    bne @run
    lda ${zp:02x}
    clc
    adc #2
@consumed:
    sta ${zp:02x}
    bcc @advance
    inc ${hi:02x}
@advance:
    tya
    clc
    adc ${dst:02x}
    sta ${dst:02x}
    bcc @next
    inc ${dsthi:02x}
@next:
    ldy #0
    jmp @packet
@done:
    inc ${zp:02x}
    bne @ret
    inc ${hi:02x}
@ret:
    rts
"#
    )
}

#[derive(Clone, Copy)]
struct Placement {
    code: usize,
    stream: usize,
    ram: Option<usize>,
    zp: usize,
}
impl Placement {
    fn for_asset(options: &Value, raw: usize, packed: usize, ppu: bool, zp: u32) -> Result<Self> {
        let code = number(options, "decoder_address", 0x8004, 65535)? as usize;
        let stream = number(options, "stream_address", 0x9000, 65535)? as usize;
        if !(0x8004..0xfffa).contains(&code) || stream < 0x8000 || stream + packed > 0xfffa {
            return Err("decoder and entire compressed stream must fit PRG at $8000..$FFF9, with four bytes before the decoder for the measurement call".into());
        }
        let ram = if ppu {
            if options.get("ram_address").is_some() {
                return Err("ram_address requires RAM output".into());
            }
            None
        } else {
            let address = number(options, "ram_address", 0x6000, 65535)? as usize;
            if !((0x0200..0x0800).contains(&address) && address + raw <= 0x0800
                || (0x6000..0x8000).contains(&address) && address + raw <= 0x8000)
            {
                return Err(
                    "decoder output must fit ordinary RAM at $0200..$07FF or $6000..$7FFF".into(),
                );
            }
            Some(address)
        };
        Ok(Self {
            code,
            stream,
            ram,
            zp: zp as usize,
        })
    }
}

struct Memory {
    ram: Vec<u8>,
    output: Vec<u8>,
    place: Placement,
    unexpected: Option<u16>,
}
impl Bus for Memory {
    fn read(&mut self, addr: u16) -> u8 {
        if (0x2000..0x6000).contains(&addr) {
            self.unexpected = Some(addr);
        }
        self.ram[addr as usize]
    }
    fn write(&mut self, addr: u16, value: u8) {
        let a = addr as usize;
        let destination = self
            .place
            .ram
            .map_or(0x2007, |start| start + self.output.len());
        if a == destination {
            self.output.push(value);
            if self.place.ram.is_none() {
                return;
            }
        } else if !(0x100..0x200).contains(&a)
            && !(self.place.zp..self.place.zp + if self.place.ram.is_some() { 4 } else { 2 })
                .contains(&a)
        {
            self.unexpected = Some(addr)
        }
        self.ram[a] = value;
    }
}

enum Trial {
    Placed { cycles: u64, bytes: usize, peak: u8 },
    Unplaced { bytes: usize },
}

/// Assemble with the production linker and execute an actual JSR, including
/// the matching RTS. The reference profile excludes interrupts and DMA.
fn measure(code: &str, packed: &[u8], raw: &[u8], prefix: &str, place: Placement) -> Result<Trial> {
    let cfg = Config {
        policy: Policy::Official,
        battery: place.ram.is_some_and(|r| r >= 0x6000),
        ..Config::default()
    };
    let build = |entry: usize| -> Result<forge_asm::Image> {
        let src = format!(
            ".org ${:04x}\njsr {prefix}_unpack\nreturned: rts\n{code}",
            entry - 4
        );
        let obj = assemble_generated("<rle>", &src, &cfg).map_err(|e| e.to_string())?;
        link_executable(&[obj], &cfg).map_err(|e| e.to_string())
    };
    let count = |img: &forge_asm::Image| {
        img.listing
            .iter()
            .filter(|l| l.code)
            .map(|l| l.bytes.len())
            .sum::<usize>()
            - 4
    };
    let default = build(0x8004)?;
    let bytes = count(&default);
    let origin = place.code - 4;
    if place.code + bytes > 0xfffa
        || place.stream < place.code + bytes && origin < place.stream + packed.len()
    {
        return Ok(Trial::Unplaced { bytes });
    }
    let img = if place.code == 0x8004 {
        default
    } else {
        build(place.code)?
    };
    if count(&img) != bytes {
        return Err("unexpected placement-dependent decoder size".into());
    }
    let mut bus = Memory {
        ram: vec![0; 65536],
        output: Vec::with_capacity(raw.len()),
        place,
        unexpected: None,
    };
    bus.ram[0x8000..].copy_from_slice(&img.rom[16..32784]);
    bus.ram[place.stream..place.stream + packed.len()].copy_from_slice(packed);
    let z = place.zp;
    bus.ram[z..z + 2].copy_from_slice(&(place.stream as u16).to_le_bytes());
    if let Some(dst) = place.ram {
        bus.ram[z + 2..z + 4].copy_from_slice(&(dst as u16).to_le_bytes());
    }
    let mut cpu = Cpu {
        pc: origin as u16,
        ..Cpu::default()
    };
    let mut cycles = 0u64;
    let mut peak = 0;
    while cpu.pc != img.symbols["returned"] {
        cycles += cpu.step(&mut bus).cycles as u64;
        if cycles > 3_000_000 || cpu.halt.is_some() || cpu.s > Cpu::default().s {
            return Err("decoder execution budget exceeded or stack corrupted".into());
        }
        peak = peak.max(Cpu::default().s - cpu.s);
        if let Some(addr) = bus.unexpected {
            return Err(format!("unexpected decoder bus access at ${addr:04X}"));
        }
    }
    let ptr = |at: usize| usize::from(u16::from_le_bytes([bus.ram[at], bus.ram[at + 1]]));
    if raw != bus.output
        || cpu.s != Cpu::default().s
        || ptr(z) != place.stream + packed.len()
        || place.ram.is_some_and(|dst| {
            ptr(z + 2) != dst + raw.len() || &bus.ram[dst..dst + raw.len()] != raw
        })
    {
        return Err("6502 RLE round-trip failed".into());
    }
    Ok(Trial::Placed {
        cycles,
        bytes,
        peak,
    })
}

pub(super) fn encode_asset(
    raw: &[u8],
    ext: &str,
    prefix: &str,
    options: &Value,
    files: &mut Outputs,
) -> Result<Value> {
    let destination = text(options, "destination", "ram")?;
    let ppu = match destination {
        "ram" => false,
        "ppu" => true,
        _ => return Err("destination must be ram or ppu".into()),
    };
    let limit = if ppu { 16384 } else { 8192 };
    if raw.len() > limit {
        return Err(format!(
            "uncompressed {destination} asset exceeds {limit} bytes, split into smaller chunks"
        ));
    }
    let zp = number(options, "zp", 0xd8, if ppu { 254 } else { 252 })?;
    let packed = pack(raw);
    if unpack(&packed, raw.len())? != raw {
        return Err("RLE software round-trip failed".into());
    }
    let request = text(options, "decoder", "auto")?;
    let max_bytes = number(options, "max_decoder_bytes", 65535, 65535)? as usize;
    let max_cycles = number(options, "max_decoder_cycles", 3_000_000, u32::MAX)? as u64;
    let max_stack = number(options, "max_decoder_stack", 255, 255)? as u8;
    let policy = text(options, "decoder_policy", "speed")?;
    let place = Placement::for_asset(options, raw.len(), packed.len(), ppu, zp)?;
    let mut candidates = vec![];
    let mut choices = vec![];
    for (name, stack) in [("compact", 4), ("indexed", 2), ("burst", 4)] {
        if (!ppu && name == "burst") || (request != "auto" && request != name) {
            continue;
        }
        let code = if name == "compact" {
            compact(prefix, zp, ppu)
        } else if !ppu {
            indexed_ram(prefix, zp)
        } else {
            indexed_ppu(prefix, zp, name == "burst")
        };
        match measure(&code, &packed, raw, prefix, place)? {
            Trial::Unplaced { bytes } => candidates.push(json!({
                "decoder":name, "bytes":bytes, "eligible":false,
                "reason":"decoder overlaps compressed stream or vectors"
            })),
            Trial::Placed {
                cycles,
                bytes,
                peak,
            } => {
                if peak > stack {
                    return Err("decoder exceeded its stack contract".into());
                }
                let eligible = bytes <= max_bytes && cycles <= max_cycles && stack <= max_stack;
                candidates.push(json!({
                    "decoder":name, "bytes":bytes, "cycles":cycles, "stack":stack,
                    "peak_stack":peak, "eligible":eligible
                }));
                if eligible {
                    let rank = if policy == "size" {
                        bytes as u64
                    } else {
                        cycles
                    };
                    choices.push((rank, cycles, bytes, name, stack, code));
                }
            }
        }
    }
    if candidates.is_empty() {
        return Err("use decoder auto, compact or indexed, plus burst for PPU output".into());
    }
    let (_, cycles, code_bytes, name, stack, code) = choices.into_iter().min().ok_or(
        "no decoder fits placement, max_decoder_bytes, max_decoder_cycles and max_decoder_stack",
    )?;
    let report = json!({
        "codec":"rle1","extension":format!("{ext}rle"),
        "input_bytes":raw.len(),"packed_bytes":packed.len(),
        "ratio":if raw.is_empty(){None}else{Some(packed.len() as f64/raw.len() as f64)},
        "decoder_bytes":code_bytes,"rom_bytes":code_bytes+packed.len(),"destination":destination,
        "zp":zp,"zp_bytes":if ppu{2}else{4},"stack_bytes_including_call":stack,
        "decoder":name,"decoder_policy":policy,"candidates":candidates,
        "output_ram_bytes":if ppu{0}else{raw.len()},
        "decompression_cycles":cycles,"verified":true,
        "measurement":{"jsr":place.code-4,"decoder":place.code,"source":place.stream,"destination":place.ram.unwrap_or(0x2007),"dma":false,"interrupts":false}
    });
    files.insert(format!("{ext}rle"), packed);
    files.insert(format!("{ext}unpack.s"), code.into_bytes());
    Ok(report)
}
