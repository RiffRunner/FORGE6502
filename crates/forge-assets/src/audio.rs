//! Conversion of user-supplied PCM and APU register effect definitions.
use super::*;
mod effect;

const NTSC: [u32; 16] = [
    428, 380, 340, 320, 286, 254, 226, 214, 190, 160, 142, 128, 106, 84, 72, 54,
];
const PAL: [u32; 16] = [
    398, 354, 316, 298, 276, 236, 210, 198, 176, 148, 132, 118, 98, 78, 66, 50,
];

fn word(data: &[u8], n: usize) -> Result<u16> {
    let bytes = data.get(n..n + 2).ok_or("truncated WAV word")?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}
fn dword(data: &[u8], n: usize) -> Result<u32> {
    let bytes = data.get(n..n + 4).ok_or("truncated WAV integer")?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn pcm(data: &[u8], cpu: u64, period: u32) -> Result<(u32, Vec<i32>)> {
    if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("expected RIFF WAVE".into());
    }
    let end = (dword(data, 4)? as usize)
        .checked_add(8)
        .ok_or("RIFF length overflow")?;
    if end != data.len() {
        return Err("RIFF container length does not match file size".into());
    }
    let mut pos = 12;
    let mut format = None;
    let mut samples = None;
    while pos + 8 <= end {
        let id = &data[pos..pos + 4];
        let len = dword(data, pos + 4)? as usize;
        pos += 8;
        if len > end - pos {
            return Err("truncated WAV chunk".into());
        }
        let chunk = &data[pos..pos + len];
        match id {
            b"fmt " => {
                if format.replace(chunk).is_some() {
                    return Err("duplicate WAV format chunk".into());
                }
            }
            b"data" => {
                if samples.replace(chunk).is_some() {
                    return Err("multiple WAV data chunks are unsupported".into());
                }
            }
            _ => {}
        }
        pos += len;
        // Some PCM writers omit just the final alignment byte. An
        // intermediate odd-size chunk must always include its padding.
        if pos < end {
            pos += len & 1;
        }
    }
    if pos != end {
        return Err("incomplete WAV chunk header".into());
    }
    let fmt = format.ok_or("missing WAV fmt chunk")?;
    let raw = samples.ok_or("missing WAV data chunk")?;
    if fmt.len() != 16 && (fmt.len() < 18 || 18 + word(fmt, 16)? as usize != fmt.len()) {
        return Err("invalid WAV fmt extension length".into());
    }
    let channels = word(fmt, 2)? as usize;
    let hz = dword(fmt, 4)?;
    let bytes_per_frame = word(fmt, 12)? as usize;
    let bits = word(fmt, 14)? as usize;
    if word(fmt, 0)? != 1 || !(1..=2).contains(&channels) || !matches!(bits, 8 | 16 | 24 | 32) {
        return Err("WAV must contain mono or stereo integer PCM at 8, 16, 24 or 32 bits".into());
    }
    if !(1000..=384000).contains(&hz)
        || bytes_per_frame != channels * bits / 8
        || dword(fmt, 8)? != hz * bytes_per_frame as u32
        || raw.is_empty()
        || !raw.len().is_multiple_of(bytes_per_frame)
    {
        return Err("invalid WAV sample rate, block alignment or frame count".into());
    }
    let bits_needed =
        ((raw.len() / bytes_per_frame) as u64 * cpu).div_ceil(hz as u64 * period as u64);
    if bits_needed > 4081 * 8 {
        return Err("sample exceeds 4081 DMC bytes. Shorten the input or lower rate_index".into());
    }
    let mut mono = Vec::with_capacity(raw.len() / bytes_per_frame);
    for frame in raw.chunks_exact(bytes_per_frame) {
        let mut total = 0;
        for s in frame.chunks_exact(bits / 8) {
            total += if bits == 8 {
                (s[0] as i32 - 128) << 8
            } else {
                i16::from_le_bytes([s[s.len() - 2], s[s.len() - 1]]) as i32
            }
        }
        mono.push(total / channels as i32);
    }
    Ok((hz, mono))
}

/// Piecewise-constant area resampling, using fixed rational phase boundaries.
fn average(samples: &[i32], index: u64, step: u64, denom: u64) -> i32 {
    let mut lo = index * step;
    let hi = ((index + 1) * step).min(samples.len() as u64 * denom);
    if hi <= lo {
        return 0;
    }
    let span = hi - lo;
    let mut sum = 0i64;
    while lo < hi {
        let k = lo / denom;
        let next = hi.min((k + 1) * denom);
        sum += samples[k as usize] as i64 * (next - lo) as i64;
        lo = next;
    }
    (sum / span as i64) as i32
}

/// Standalone native source. Every symbolic register can be used as an
/// immediate or imported from a library. The physical sample address is
/// computed by the linker, never guessed from the source order.
fn packed_sample(prefix: &str, payload: &[u8], rate: u32, initial: i32) -> Vec<u8> {
    use std::fmt::Write;
    let mut code = format!(
        "; DMC sample. Keep the fixed PRG slot mapped for the entire playback.\n\
         {prefix}_dmc_rate = ${rate:02x}\n\
         {prefix}_dmc_level = ${initial:02x}\n\
         {prefix}_dmc_len = ${:02x}\n\
         .pack dmc\n{prefix}_dmc_sample:\n",
        (payload.len() - 1) / 16
    );
    for line in payload.chunks(32) {
        code.push_str("    .hex ");
        for byte in line {
            let _ = write!(code, "{byte:02X}");
        }
        code.push('\n');
    }
    let _ = writeln!(
        code,
        ".assert (* - {prefix}_dmc_sample) == ({prefix}_dmc_len * 16 + 1)\n\
         .assert * <= $fffa\n\
         .endpack\n\
         {prefix}_dmc_addr = ({prefix}_dmc_sample - $c000) >> 6\n\
         .assert {prefix}_dmc_addr >= 0 && {prefix}_dmc_addr <= 255\n\
         .assert $c000 + ({prefix}_dmc_addr << 6) == {prefix}_dmc_sample\n\
         .assert {prefix}_dmc_len >= 0 && {prefix}_dmc_len <= 255"
    );
    code.into_bytes()
}

pub(super) fn wav(
    data: &[u8],
    options: &Value,
    prefix: &str,
    files: &mut Outputs,
) -> Result<Value> {
    validate_keys(
        options,
        &[
            "region",
            "rate_index",
            "initial_level",
            "sample_address",
            "pack_dmc",
            "loop",
        ],
    )?;
    let idx = number(options, "rate_index", 12, 15)? as usize;
    let region = text(options, "region", "ntsc")?;
    let (cpu, period) = match region {
        "ntsc" => (1_789_773_u64, NTSC[idx]),
        "pal" => (1_662_607, PAL[idx]),
        "dendy" => (1_773_448, NTSC[idx]),
        _ => return Err("region must be ntsc, pal or dendy".into()),
    };
    let automatic = flag(options, "pack_dmc", false)?;
    if automatic && options.get("sample_address").is_some() {
        return Err("pack_dmc assigns the address at link time. Omit sample_address".into());
    }
    if automatic
        && prefix
            .strip_prefix("__macro")
            .and_then(|tail| tail.split('_').next())
            .is_some_and(|n| !n.is_empty() && n.as_bytes().iter().all(u8::is_ascii_digit))
    {
        return Err("choose a DMC prefix outside the assembler's private macro namespace".into());
    }
    let initial = number(options, "initial_level", 64, 127)? as i32;
    let (hz, source) = pcm(data, cpu, period)?;
    let start = number(options, "sample_address", 0xc000, 0xffff)?;
    if start < 0xc000 || start % 64 != 0 {
        return Err("DMC start must be a 64-byte aligned CPU address from $C000 to $FFC0".into());
    }
    let stride = hz as u64 * period as u64;
    let bits = (source.len() as u64 * cpu).div_ceil(stride);
    let bytes = (bits.div_ceil(8) - 1).div_ceil(16) * 16 + 1;
    if bytes > 4081 {
        return Err(format!(
            "sample needs {bytes} DMC bytes, maximum 4081. Shorten the input or lower rate_index"
        ));
    }
    if start as u64 + bytes > 0xfffa {
        return Err("sample would overlap the vector table or wrap the address bus".into());
    }
    let mut out = vec![0; bytes as usize];
    let mut level = initial;
    let mut squared = 0u64;
    for bit in 0..bytes * 8 {
        let aim = if bit < bits {
            64 + average(&source, bit, stride, cpu) / 512
        } else {
            initial
        };
        let up = if aim == level {
            level <= 125 && (level < 2 || bit % 2 == 0)
        } else {
            aim > level
        };
        if up {
            out[bit as usize / 8] |= 1 << (bit % 8);
            if level <= 125 {
                level += 2
            }
        } else if level >= 2 {
            level -= 2
        }
        if bit < bits {
            squared += (level - aim).pow(2) as u64
        }
    }
    let rate = idx as u32 + if flag(options, "loop", false)? { 64 } else { 0 };
    let address = (start - 0xc000) / 64;
    let length = (bytes - 1) / 16;
    let mut report = json!({
        "kind":"dmc","region":region,"source_hz":hz,"source_frames":source.len(),
        "rate_index":idx,"period_cpu_cycles":period,"sample_rate_millihz":(cpu*1000+period as u64/2)/period as u64,
        "data_bits":bits,"padding_bits":bytes*8-bits,"rom_bytes":bytes,"ram_bytes":0,
        "sample_address":start,"alignment":64,"final_level":level,"mean_squared_level_error":squared/bits,
        "registers":{"$4010":rate,"$4011":initial,"$4012":address,"$4013":length},
        "playback_cycles":bytes*8*period as u64,
    });
    if automatic {
        report["sample_address"] = Value::Null;
        report["registers"]["$4012"] = Value::Null;
        report["placement"] = json!("link");
        report["sample_symbol"] = json!(format!("{prefix}_dmc_sample"));
        report["register_symbols"] = json!({
            "$4010":format!("{prefix}_dmc_rate"),"$4011":format!("{prefix}_dmc_level"),
            "$4012":format!("{prefix}_dmc_addr"),"$4013":format!("{prefix}_dmc_len")
        });
        files.insert("dmc.s".into(), packed_sample(prefix, &out, rate, initial));
    } else {
        let constants = format!(
            "{prefix}_dmc_rate = ${rate:02x}\n{prefix}_dmc_level = ${initial:02x}\n{prefix}_dmc_addr = ${address:02x}\n{prefix}_dmc_len = ${length:02x}\n"
        );
        files.insert("dmc.inc".into(), constants.into_bytes());
    }
    files.insert("dmc".into(), out);
    Ok(report)
}

pub(super) fn effect(
    doc: &Value,
    options: &Value,
    stem: &str,
    prefix: &str,
    files: &mut Outputs,
) -> Result<Value> {
    validate_keys(
        options,
        &["max_tick_cycles", "effect_address", "require_disable"],
    )?;
    let address = options
        .get("effect_address")
        .map(|_| number(options, "effect_address", 0, 65535).map(|v| v as usize))
        .transpose()?;
    let require_disable = flag(options, "require_disable", false)?;
    let zp = number(options, "zp", 0xd0, 253)?;
    let events = doc["frames"]
        .as_array()
        .ok_or("expected an effect frames array")?;
    if events.is_empty() {
        return Err("an effect needs at least one frame".into());
    }
    let mut stream = vec![];
    let mut frames = 0;
    let mut max_writes = 0;
    let mut last_enable = None;
    for event in events {
        let duration = number(event, "duration", 1, 255)?;
        if duration == 0 {
            return Err("effect duration must be at least 1".into());
        }
        let writes = event["writes"]
            .as_array()
            .ok_or("expected a register writes array")?;
        if writes.len() > 32 {
            return Err("at most 32 APU writes per frame".into());
        }
        stream.extend([duration as u8, writes.len() as u8]);
        for pair in writes {
            let pair = pair
                .as_array()
                .filter(|a| a.len() == 2)
                .ok_or("expected [APU address, value]")?;
            let addr = pair[0].as_u64().ok_or("expected unsigned APU address")?;
            let value = num(&pair[1], 255, "register value")?;
            match addr {
                0x4000..=0x4008 | 0x400a..=0x400c | 0x400e..=0x400f => {}
                0x4015 if value <= 15 => {
                    last_enable = Some(value);
                }
                _ => {
                    return Err(format!(
                        "effect register ${addr:04X} or value ${value:02X} unsupported"
                    ));
                }
            }
            stream.extend([(addr - 0x4000) as u8, value]);
        }
        frames += duration;
        max_writes = max_writes.max(writes.len());
        if stream.len() > 8191 {
            return Err("effect stream exceeds 8 KiB".into());
        }
    }
    let disabled = last_enable == Some(0);
    if require_disable && !disabled {
        return Err("require_disable needs a final $4015 channel-enable mask of zero".into());
    }
    stream.push(0);
    let ptr = zp;
    let hi = zp + 1;
    let wait = zp + 2;
    // Absolute-indexed stores also perform a discarded read. Route $4015
    // through an absolute store so a status read never acknowledges IRQ.
    let mut code = format!(
        r#"; Call start once then tick once per frame. A, X, Y and flags clobbered.
{prefix}_start:
    lda #<{prefix}_effect
    sta ${ptr:02x}
    lda #>{prefix}_effect
    sta ${hi:02x}
    lda #1
    sta ${wait:02x}
    rts
{prefix}_tick:
    lda ${wait:02x}
    beq @done
    dec ${wait:02x}
    bne @done
    ldy #0
    lda (${ptr:02x}),y
    beq @done
    sta ${wait:02x}
    iny
    lda (${ptr:02x}),y
    iny
    cmp #0
    beq @advance
@next:
    pha
    lda (${ptr:02x}),y
    tax
    iny
    lda (${ptr:02x}),y
    iny
    cpx #$15
    bne @channel
    sta $4015
    jmp @wrote
@channel:
    sta $4000,x
@wrote:
    pla
    sec
    sbc #1
    bne @next
@advance:
    tya
    clc
    adc ${ptr:02x}
    sta ${ptr:02x}
    bcc @done
    inc ${hi:02x}
@done:
    rts
{prefix}_effect:
"#
    );
    let timing = effect::profile(&code, prefix, &stream, zp as usize, address, options)?;
    if let Some(at) = address {
        code.push_str(&format!(".assert {prefix}_start == ${at:04x}\n"));
    }
    code.push_str(&format!("    .incbin \"{stem}.sfx\"\n"));
    let len = stream.len();
    files.insert("sfx".into(), stream);
    files.insert("sfx.s".into(), code.into_bytes());
    Ok(
        json!({"kind":"effect","duration_frames":frames,"events":events.len(),"max_register_writes":max_writes,"data_bytes":len,"zp":zp,"zp_bytes":3,"stack_bytes_excluding_call":usize::from(max_writes>0),"timing":timing,
            "last_enable_mask":last_enable,"channels_explicitly_disabled":disabled}),
    )
}
