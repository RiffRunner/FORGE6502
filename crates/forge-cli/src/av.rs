//! Deterministic frame-by-frame video and audio replays. This format
//! stores digests and input bytes, never sampled audio or cartridge data.
use super::*;
use serde::{Deserialize, Serialize};
const FORMAT: &str = "forge.av.v1";
const MAX_FRAMES: usize = 36_000;
const LIMIT: usize = 16 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Recording {
    schema: String,
    count: usize,
    system: Value,
    start: Frame,
    start_state: String,
    frames: Vec<Frame>,
    end_state: String,
}
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Frame {
    frame: u64,
    cycles: u64,
    instructions: u64,
    scanline: u16,
    dot: u16,
    pads: [u8; 2],
    samples: u32,
    frame_crc32: String,
    pcm_crc32: String,
}
impl Frame {
    fn take(m: &mut Machine) -> Self {
        let f = m.frame_digest();
        Self {
            frame: f.frame,
            cycles: f.cycles,
            instructions: f.instructions,
            scanline: f.scanline,
            dot: f.dot,
            pads: f.pads,
            samples: f.samples,
            frame_crc32: format!("{:08x}", f.frame_crc32),
            pcm_crc32: format!("{:08x}", f.pcm_crc32),
        }
    }
    fn validate(&self) -> R<()> {
        for s in [&self.frame_crc32, &self.pcm_crc32] {
            if s.len() != 8
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return Err("invalid frame or PCM checksum in AV replay".into());
            }
        }
        Ok(())
    }
}
fn checkpoint(m: &Machine) -> R<String> {
    // The checkpoint already ends in a checksum. Hash only the payload
    // preceding it, since including the trailer would give a fixed residue.
    let data = m.state()?;
    let end = data.len().checked_sub(4).ok_or("incomplete checkpoint")?;
    Ok(format!("{:08x}", crc32fast::hash(&data[..end])))
}
fn system(m: &Machine) -> Value {
    let info = m.info();
    let mut settings = json!({"sample_rate":m.audio_stats().sample_rate});
    if m.pad_wiring() != "nes001" {
        settings["pad_wiring"] = json!(m.pad_wiring());
    }
    if let Some(mode) = m.pal_oam() {
        settings["pal_oam"] = json!(mode);
    }
    if m.ppu_warmup() {
        settings["ppu_warmup"] = json!(true);
    }
    if let Some(revision) = m.mmc3_revision() {
        settings["mmc3_revision"] = json!(revision);
    }
    for k in [
        "rom_crc32",
        "region",
        "phase",
        "startup_origin",
        "nmi_polling",
        "unstable_lxa_mask",
        "unstable_xaa_mask",
    ] {
        settings[k] = info[k].clone();
    }
    settings
}
pub fn validate(a: &Args) -> R<()> {
    if a.cmd != "run" || a.has("record-av") == a.has("verify-av") {
        return Err("use run with exactly one of --record-av PATH or --verify-av PATH".into());
    }
    if ["watch", "until", "break", "gui", "cycles", "steps"]
        .iter()
        .any(|k| a.has(k))
    {
        return Err("AV recording and verification run to whole frames in headless mode".into());
    }
    if a.has("verify-av") && ["replay", "frames", "pad"].iter().any(|k| a.has(k)) {
        return Err("--verify-av reads inputs and duration from the recording".into());
    }
    if a.has("replay") && (a.has("frames") || a.has("pad")) {
        return Err("--record-av takes --replay or --frames with an optional --pad".into());
    }
    Ok(())
}
fn input(m: &mut Machine, pads: [u8; 2]) {
    for (port, mask) in pads.into_iter().enumerate() {
        m.pad(port as u8, mask);
    }
}
fn difference(n: usize, exp: &Frame, got: &Frame) -> Value {
    let (expected, actual) = (json!(exp), json!(got));
    let field = [
        "pads",
        "frame",
        "cycles",
        "instructions",
        "scanline",
        "dot",
        "samples",
        "frame_crc32",
        "pcm_crc32",
    ]
    .into_iter()
    .find(|k| expected[*k] != actual[*k])
    .expect("distinct frame");
    json!({"passed":false,"completed":n.saturating_sub(1),"observation":n,
        "frame":got.frame,"field":field,"expected":expected[field],"actual":actual[field]})
}
fn replay(m: &mut Machine, record: Recording) -> R<Value> {
    if record.schema != FORMAT
        || !(1..=MAX_FRAMES).contains(&record.count)
        || record.count != record.frames.len()
    {
        return Err("unsupported or incomplete AV recording".into());
    }
    record.start.validate()?;
    for f in &record.frames {
        f.validate()?
    }
    let mut actual = system(m);
    // Earlier recordings had only the B/C profile for standard MMC3.
    if actual["mmc3_revision"] == "bc" && record.system.get("mmc3_revision").is_none() {
        actual.as_object_mut().unwrap().remove("mmc3_revision");
    }
    if actual != record.system {
        return Err(
            "AV recording needs the same ROM, region, startup, NMI, PAL OAM, mapper and CPU options".into(),
        );
    }
    input(m, record.start.pads);
    let initial = Frame::take(m);
    if initial != record.start {
        return Ok(difference(0, &record.start, &initial));
    }
    if checkpoint(m)? != record.start_state {
        return Err("AV initial state differs, check save RAM and --load-state".into());
    }
    for (i, expected) in record.frames.iter().enumerate() {
        input(m, expected.pads);
        m.frames(1)?;
        let observed = Frame::take(m);
        if *expected != observed {
            return Ok(difference(i + 1, expected, &observed));
        }
    }
    let actual = checkpoint(m)?;
    if actual != record.end_state {
        return Ok(
            json!({"passed":false,"completed":record.count,"field":"end_state","expected":record.end_state,"actual":actual}),
        );
    }
    Ok(
        json!({"passed":true,"completed":record.count,"last":record.frames.last(),"audio":m.audio_stats(),"end_state":actual}),
    )
}
pub fn movie(m: &mut Machine, a: &Args, frames: u32) -> R<Value> {
    if let Some(path) = a.val("verify-av") {
        let bytes = read_bounded(path, LIMIT)?;
        return replay(m, serde_json::from_slice(&bytes)?);
    }
    let path = a.val("record-av").ok_or("missing AV recording path")?;
    let inputs: Vec<[u8; 2]> = if let Some(replay) = a.val("replay") {
        serde_json::from_slice(&read_bounded(replay, LIMIT)?)?
    } else {
        vec![m.pads(); frames as usize]
    };
    let count = inputs.len();
    if !(1..=MAX_FRAMES).contains(&count) {
        return Err("record between 1 and 36000 complete frames".into());
    }
    let mut data = Recording {
        schema: FORMAT.to_owned(),
        count,
        system: system(m),
        start: Frame::take(m),
        start_state: checkpoint(m)?,
        frames: Vec::with_capacity(count),
        end_state: String::new(),
    };
    for pads in inputs {
        input(m, pads);
        m.frames(1)?;
        data.frames.push(Frame::take(m));
    }
    data.end_state = checkpoint(m)?;
    let encoded = serde_json::to_vec(&data)?;
    if encoded.len() > LIMIT {
        return Err("AV recording exceeds 16 MiB".into());
    }
    write(path.as_ref(), &encoded)?;
    Ok(
        json!({"recording":path,"schema":FORMAT,"completed":count,"last":data.frames.last(),"audio":m.audio_stats(),"end_state":data.end_state}),
    )
}
