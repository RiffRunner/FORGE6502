//! Probe's graphical front end. The display is a CPU-side RGB canvas so
//! tests can render every pane without creating an OS window.
#[cfg(test)]
mod axiom_test;
mod browser;
mod history;
use history::HISTORY_PAGE;
mod locals;
use browser::{Browser, SOURCE_PAGE};
mod reverse;
mod source;
mod stack;
mod timing;
use crate::navigation::{self, Site, SourcePath};
use font8x8::{BASIC_FONTS, UnicodeFonts};
use forge_emulator::{
    BusConfig, BusFilter, Condition, CpuState, FrameDigest, Machine, Snapshot, Watchpoint,
};
use minifb::{
    InputCallback, Key, KeyRepeat, MouseButton, MouseMode, ScaleMode, Window, WindowOptions,
};
use reverse::{Checkpoint, Rewind, TimeTravel};
use serde_json::Value;
use source::{Position, Target};
use stack::STACK_PAGE;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, VecDeque},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};
use timing::Timing;

const WIDTH: usize = 1200;
const HEIGHT: usize = 724;
const BACK: u32 = 0x101821;
const SURFACE: u32 = 0x192534;
const INSET: u32 = 0x101b28;
const EDGE: u32 = 0x304154;
const SELECT: u32 = 0x24474f;
const INK: u32 = 0xe6eff8;
const MUTED: u32 = 0x9aafc3;
const FAINT: u32 = 0x768da6;
const MINT: u32 = 0x66e4bf;
const CYAN: u32 = 0x77c3ff;
const GOLD: u32 = 0xffc871;
const RED: u32 = 0xff8989;
const RX: usize = 544;
const RWIDTH: usize = 640;
const X: usize = RX + 16;
const TABS: [&str; 12] = [
    "1 Code", "2 RAM", "3 CHR", "4 Map", "5 OAM", "6 CPU", "7 APU", "8 Help", "9 Stop", "0 Diff",
    "C Cart", "V Bus",
];
fn transfer_label(e: &forge_emulator::BusEvent) -> std::borrow::Cow<'static, str> {
    if let Some(prg) = e.prg_drive {
        let kind = if e.kind == "dummy_write" { "OLD" } else { "WR" };
        return format!("{kind}&{prg:02X}>{:02X}", e.value & prg).into();
    }
    match e.dmc_overlap {
        Some(io) => {
            let mode = if io.register_read { '+' } else { '=' };
            format!("DMC{mode}{:04X}>{:02X}", io.register, io.sample).into()
        }
        None => e.kind.into(),
    }
}

const BUS_ROWS: usize = 15;
const STOP_ROWS: usize = 13;
const DIFF_ROWS: usize = 10;
const HEADER: usize = 82;
const BODY: usize = 122;
const END: usize = 570;
const TOOLBAR: [(&str, Key); 10] = [
    ("Space Run", Key::Space),
    ("I Step", Key::I),
    ("S Source", Key::S),
    ("O Over", Key::O),
    ("U Out", Key::U),
    ("N Scan", Key::N),
    ("F Frame", Key::F),
    ("B Break", Key::B),
    ("G Until", Key::G),
    ("Bksp Back", Key::Backspace),
];

struct Line {
    file: usize,
    number: usize,
    bank: u64,
    text: String,
    cycles: u64,
}

#[derive(Default)]
struct Listing {
    code: BTreeMap<Site, Line>,
    by_line: BTreeMap<Position, Vec<Site>>,
    symbol_banks: BTreeMap<String, u64>,
    locals: BTreeMap<String, Option<u16>>,
    bindings: Vec<locals::Binding>,
    symbols: BTreeMap<String, u16>,
    labels: BTreeMap<(u16, Option<u64>), String>,
    files: Vec<String>,
    linked_axiom: Vec<bool>,
    roots: Vec<PathBuf>,
    source: HashMap<usize, Vec<String>>,
    checksums: HashMap<usize, u32>,
    drift: HashMap<usize, u32>,
}

fn read_source(path: &Path) -> Option<String> {
    if !matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("ax" | "asm" | "s" | "inc" | "c" | "h")
    ) {
        return None;
    }
    let mut text = String::new();
    if !path
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() < 4_194_304)
    {
        return None;
    }
    File::open(path)
        .ok()?
        .take(4_194_304)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() < 4_194_304).then_some(text)
}

fn source_lines(text: &str) -> Vec<String> {
    text.lines()
        .take(100_000)
        .map(|s| s.chars().take(256).collect::<String>().replace('\t', "  "))
        .collect()
}

impl Listing {
    fn new(map: &Value) -> Self {
        let mut listing = Self::default();
        if let Some(path) = map["rom_path"].as_str().and_then(|s| Path::new(s).parent()) {
            listing
                .roots
                .extend(path.ancestors().take(2).map(Path::to_owned));
        }
        let mut file_ids = HashMap::new();
        if let Some(rows) = map["instructions"].as_array() {
            for row in rows {
                let (Some(offset), Some(pc), Some(filename), Some(number)) = (
                    row[0].as_u64().and_then(|n| n.checked_sub(16)),
                    row[2].as_u64().and_then(|n| u16::try_from(n).ok()),
                    row[3].as_str(),
                    row[4].as_u64(),
                ) else {
                    continue;
                };
                let file = *file_ids.entry(filename).or_insert_with(|| {
                    listing.files.push(filename.to_owned());
                    listing.files.len() - 1
                });
                listing.code.insert(
                    Site {
                        pc,
                        offset: Some(offset as usize),
                    },
                    Line {
                        file,
                        number: number as usize,
                        bank: row[1].as_u64().unwrap_or(0),
                        text: row[5].as_str().unwrap_or("").to_owned(),
                        cycles: row[6].as_u64().unwrap_or(0),
                    },
                );
            }
        }
        // Preserve linked IDs and also expose files containing only types,
        // constants or eliminated functions when the build recorded them.
        if let Some(files) = map["source_crc32"].as_object() {
            for name in files.keys() {
                if !file_ids.contains_key(name.as_str()) {
                    listing.files.push(name.clone());
                }
            }
        }
        listing.linked_axiom = listing
            .files
            .iter()
            .map(|name| navigation::axiom_file(name))
            .collect();
        for (&site, line) in &listing.code {
            if line.number > 0 {
                listing
                    .by_line
                    .entry((line.file, line.number))
                    .or_default()
                    .push(site);
            }
        }
        for (file, name) in listing.files.iter().enumerate() {
            listing.linked_axiom[file] &= listing
                .by_line
                .range((file, 0)..=(file, usize::MAX))
                .next()
                .is_some();
            let crc = &map["source_crc32"][name];
            let hex = crc
                .as_str()
                .filter(|s| s.len() == 8)
                .and_then(|s| u32::from_str_radix(s, 16).ok());
            if let Some(value) = hex.or_else(|| crc.as_u64().and_then(|v| v.try_into().ok())) {
                listing.checksums.insert(file, value);
            }
        }
        listing.read_locals(map);
        if let Some(syms) = map["symbols"].as_object() {
            for (name, value) in syms {
                if let Some(pc) = value.as_u64().and_then(|v| u16::try_from(v).ok()) {
                    listing.symbols.insert(name.clone(), pc);
                    if !name.starts_with("__") {
                        let bank = map["banks"][name].as_u64();
                        if let Some(bank) = bank
                            && pc >= 0x8000
                        {
                            listing.symbol_banks.insert(name.clone(), bank);
                        }
                        listing
                            .labels
                            .entry((pc, bank))
                            .or_insert_with(|| name.clone());
                    }
                }
            }
        }
        listing
    }

    fn ensure_source(&mut self, site: Site) {
        if let Some(line) = self.code.get(&site) {
            self.read_file(line.file);
        }
    }

    fn read_file(&mut self, file: usize) {
        if self.source.contains_key(&file) {
            return;
        }
        if self.source.len() >= 16 {
            self.source.clear();
        }
        let name = &self.files[file];
        let from_disk = || {
            let file = Path::new(name);
            let full = self
                .roots
                .iter()
                .map(|root| root.join(file))
                .find(|p| p.is_file());
            read_source(full.as_deref().unwrap_or(file)).map(std::borrow::Cow::Owned)
        };
        let text = crate::project::embedded(name)
            .map(std::borrow::Cow::Borrowed)
            .or_else(from_disk);
        self.drift.remove(&file);
        let lines = text.map_or_else(Vec::new, |s| {
            if let Some(&expected) = self.checksums.get(&file) {
                let actual = crc32fast::hash(s.as_bytes());
                if actual != expected {
                    self.drift.insert(file, actual);
                    return Vec::new();
                }
            }
            source_lines(&s)
        });
        self.source.insert(file, lines);
    }

    fn label(&self, site: Site) -> &str {
        let bank = self.code.get(&site).map(|v| v.bank);
        self.labels
            .get(&(site.pc, bank))
            .or_else(|| self.labels.get(&(site.pc, None)))
            .map_or("", String::as_str)
    }

    fn nearest_label(&self, site: Site) -> String {
        let Some(line) = self.code.get(&site) else {
            return self.label(site).to_owned();
        };
        let nearest = self
            .labels
            .range(..=(site.pc, Some(line.bank)))
            .rev()
            .find(|((pc, bank), _)| *pc >= 0x8000 && *bank == Some(line.bank));
        match nearest {
            Some(((pc, _), name)) if *pc != site.pc => format!("{name}+{:X}", site.pc - *pc),
            Some((_, name)) => name.clone(),
            None => String::new(),
        }
    }

    fn location(&self, site: Site) -> Option<(usize, usize)> {
        self.code
            .get(&site)
            .filter(|l| l.number != 0)
            .map(|l| (l.file, l.number))
    }

    fn address(&self, arg: &str) -> Result<u16, String> {
        if let Some(&pc) = self.symbols.get(arg) {
            return Ok(pc);
        }
        if let Some(address) = self.locals.get(arg) {
            return address.ok_or_else(|| format!("No unique local RAM location for {arg}"));
        }
        let digits = arg
            .strip_prefix("0x")
            .or_else(|| arg.strip_prefix('$'))
            .unwrap_or(arg);
        u16::from_str_radix(digits, 16).map_err(|_| format!("Unknown symbol or hex address {arg}"))
    }
}

struct Display {
    data: Vec<u32>,
}
impl Display {
    fn new() -> Self {
        Self {
            data: vec![BACK; WIDTH * HEIGHT],
        }
    }
    fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: u32) {
        if x >= WIDTH || y >= HEIGHT {
            return;
        }
        let end = WIDTH.min(x + w);
        for row in y..HEIGHT.min(y + h) {
            self.data[row * WIDTH + x..row * WIDTH + end].fill(color);
        }
    }
    fn outline(&mut self, x: usize, y: usize, w: usize, h: usize, color: u32) {
        if w == 0 || h == 0 {
            return;
        }
        self.rect(x, y, w, 1, color);
        self.rect(x, y + h - 1, w, 1, color);
        self.rect(x, y, 1, h, color);
        self.rect(x + w - 1, y, 1, h, color);
    }
    fn panel(&mut self, x: usize, y: usize, w: usize, h: usize) {
        self.rect(x, y, w, h, SURFACE);
        self.outline(x, y, w, h, EDGE);
    }
    fn write(&mut self, x: usize, y: usize, color: u32, text: &str, scale: usize) {
        for (i, ch) in text
            .chars()
            .take((WIDTH.saturating_sub(x)) / (8 * scale))
            .enumerate()
        {
            if ch == ' ' {
                continue;
            }
            let glyph = BASIC_FONTS
                .get(ch)
                .or_else(|| BASIC_FONTS.get('?'))
                .unwrap();
            for (dy, mut pixels) in glyph.into_iter().enumerate() {
                while pixels != 0 {
                    let dx = pixels.trailing_zeros() as usize;
                    self.rect(
                        x + (i * 8 + dx) * scale,
                        y + dy * scale,
                        scale,
                        scale,
                        color,
                    );
                    pixels &= pixels - 1;
                }
            }
        }
    }
    fn text(&mut self, x: usize, y: usize, color: u32, text: impl AsRef<str>) {
        self.write(x, y, color, text.as_ref(), 1);
    }
    fn big(&mut self, x: usize, y: usize, color: u32, text: impl AsRef<str>) {
        self.write(x, y, color, text.as_ref(), 2);
    }
    fn screen(&mut self, pixels: &[u8]) {
        for (y, src) in pixels.as_chunks::<{ 256 * 4 }>().0.iter().enumerate() {
            let start = (HEADER + 2 * y) * WIDTH + 16;
            for (pixel, chunk) in self.data[start..start + 512]
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(src.as_chunks::<4>().0)
            {
                pixel.fill(u32::from_be_bytes([0, chunk[0], chunk[1], chunk[2]]));
            }
            self.data.copy_within(start..start + 512, start + WIDTH);
        }
        self.outline(15, HEADER - 1, 514, 482, EDGE);
    }
}

fn clip(s: &str, columns: usize) -> String {
    let mut chars = s.chars();
    let mut text: String = chars.by_ref().take(columns).collect();
    if chars.next().is_some() && columns > 3 {
        text.truncate(
            text.char_indices()
                .nth(columns - 3)
                .map_or(text.len(), |p| p.0),
        );
        text.push_str("...");
    }
    text
}

#[derive(Clone)]
struct Break {
    target: Target,
    description: String,
    raw: Option<String>,
    condition: Option<Condition>,
    enabled: bool,
}
impl Break {
    fn matches(&self, m: &Machine, site: Site, entry: Option<Position>) -> bool {
        self.enabled
            && self.target.matches(site, entry)
            && self.condition.as_ref().is_none_or(|e| e.test(m))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Goal {
    Paused,
    Play,
    Instruction,
    Source {
        pos: Option<Position>,
        depth: Option<usize>,
        axiom_only: bool,
    },
    Over(usize),
    Out(usize),
    Scanline(u16),
    NextLine(u16),
    Frame(u64),
    Cycles(u64),
    Cursor(Site),
    Until(Target),
    Replay,
}

const MOVIE_LIMIT: usize = 65_536;
struct Movie {
    checkpoint: Checkpoint,
    expected: Option<(Snapshot, FrameDigest)>,
    changes: VecDeque<(u64, [u8; 2])>,
    frames: Vec<FrameDigest>,
    end: u64,
    recording: bool,
    // A paused replay can be stepped and inspected before resuming. The
    // recording keeps ownership of controller inputs during that time.
    replaying: bool,
    index: usize,
    frame_index: usize,
}
impl Movie {
    fn finish(&mut self, m: &mut Machine) {
        if self.recording {
            self.recording = false;
            self.expected = Some((m.snapshot(), m.frame_digest()));
        }
    }
    fn set_inputs(&mut self, m: &mut Machine) {
        while let Some(&(step, pad)) = self.changes.get(self.index) {
            if step > m.instructions() {
                break;
            }
            m.pad(0, pad[0]);
            m.pad(1, pad[1]);
            self.index += 1;
        }
    }
    fn check_frame(a: FrameDigest, b: FrameDigest) -> Option<String> {
        if a == b {
            return None;
        }
        let reason = if a.pads != b.pads {
            format!("pads {:02X?} expected, got {:02X?}", a.pads, b.pads)
        } else if (a.frame, a.cycles, a.instructions, a.scanline, a.dot)
            != (b.frame, b.cycles, b.instructions, b.scanline, b.dot)
        {
            format!(
                "timing {} cycles {}:{} expected, got {} cycles {}:{}",
                a.cycles, a.scanline, a.dot, b.cycles, b.scanline, b.dot
            )
        } else if a.frame_crc32 != b.frame_crc32 {
            format!(
                "RGBA {:08x} expected, got {:08x}",
                a.frame_crc32, b.frame_crc32
            )
        } else {
            format!(
                "PCM {:08x} ({} samples) expected, got {:08x} ({})",
                a.pcm_crc32, a.samples, b.pcm_crc32, b.samples
            )
        };
        Some(format!("Replay diverged at frame {}   {reason}", b.frame))
    }
    fn boundary(&mut self, m: &mut Machine, replay: bool) -> Option<String> {
        if self.recording {
            self.frames.push(m.frame_digest());
            if self.frames.len() >= MOVIE_LIMIT {
                self.finish(m);
                return Some("Recording ended at the 65536-frame limit. P replays it.".into());
            }
        } else if replay {
            let Some(expected) = self.frames.get(self.frame_index) else {
                return Some(format!(
                    "Replay diverged at frame {}   Unexpected frame",
                    m.cpu().frame
                ));
            };
            self.frame_index += 1;
            return Self::check_frame(*expected, m.frame_digest());
        }
        None
    }
    fn verify_end(&mut self, m: &mut Machine) -> Option<String> {
        // A breakpoint may have captured changed input at the terminal
        // instruction boundary, without executing another opcode.
        self.set_inputs(m);
        if self.frame_index != self.frames.len() {
            return Some(format!(
                "Replay diverged after {} of {} frames",
                self.frame_index,
                self.frames.len()
            ));
        }
        let Some((snapshot, expected)) = &self.expected else {
            return Some("Replay diverged. Missing terminal snapshot.".into());
        };
        Self::check_frame(*expected, m.frame_digest()).or_else(|| {
            (snapshot != &m.snapshot()).then(|| "Replay diverged from the terminal snapshot".into())
        })
    }
}

struct Probe {
    debug: bool,
    page: usize,
    goal: Goal,
    cursor: Option<Site>,
    memory: u16,
    palette: usize,
    nametable: usize,
    sprite: usize,
    breaks: Vec<Break>,
    selected_stop: usize,
    selected_call: usize,
    diff_offset: usize,
    bus_offset: usize,
    bus_stop: Option<u64>,
    caret: usize,
    command: Option<String>,
    notice: String,
    listing: Listing,
    timeline: TimeTravel,
    selected_visit: usize,
    browser: Browser,
    find: String,
    locals: Option<locals::Locals>,
    movie: Option<Movie>,
    timing: Timing,
    muted: bool,
    volume: u8,
    audio_ok: bool,
    until: u64,
    stop_after: u64,
    path: SourcePath,
    stopped_break: Option<(u64, Site)>,
}
impl Probe {
    fn new(debug: bool, map: &Value) -> Self {
        Self {
            debug,
            page: 0,
            goal: if debug { Goal::Paused } else { Goal::Play },
            cursor: None,
            memory: 0,
            palette: 0,
            nametable: 0,
            sprite: 0,
            breaks: Vec::new(),
            selected_stop: 0,
            selected_call: 0,
            diff_offset: 0,
            bus_offset: 0,
            bus_stop: None,
            caret: 0,
            command: None,
            notice: "F1 Help    / Command    Tab Game view    Esc Close".into(),
            listing: Listing::new(map),
            timeline: TimeTravel::default(),
            selected_visit: 0,
            browser: Browser::default(),
            find: String::new(),
            locals: None,
            movie: None,
            timing: Timing::default(),
            muted: false,
            volume: 100,
            audio_ok: false,
            until: 0,
            stop_after: 0,
            path: SourcePath::default(),
            stopped_break: None,
        }
    }
    fn pause(&mut self, message: impl Into<String>) {
        self.goal = Goal::Paused;
        self.notice = message.into();
        self.cursor = None;
    }
    fn begin(&mut self, m: &Machine, goal: Goal) {
        if matches!(self.page, SOURCE_PAGE | HISTORY_PAGE) {
            self.select_pane(0);
        }
        self.bus_offset = 0;
        self.bus_stop = None;
        self.until = m.cpu().cycles + 36_000_000;
        self.stop_after = m.instructions();
        self.goal = goal;
        if goal == Goal::Play
            && let Some(movie) = &mut self.movie
        {
            movie.replaying = false;
        }
        self.notice = match goal {
            Goal::Play => "Running. Space pauses at the next instruction.",
            Goal::Replay => "Replaying recording. Space pauses, Y resumes.",
            _ => "Seeking. Space cancels the operation.",
        }
        .into();
        self.cursor = None;
    }
    fn cursor(&self, m: &Machine) -> Site {
        self.cursor
            .or_else(|| {
                if self.page == HISTORY_PAGE {
                    self.visit_site()
                } else {
                    None
                }
            })
            .unwrap_or_else(|| Site::here(m))
    }
    fn clear_timeline(&mut self) {
        if matches!(self.page, SOURCE_PAGE | HISTORY_PAGE) {
            self.select_pane(0);
        }
        self.selected_visit = 0;
        self.path = SourcePath::default();
        self.stopped_break = None;
        self.bus_offset = 0;
        self.bus_stop = None;
        self.timing = Timing::default();
        self.timeline.clear();
    }
    fn action(&mut self, m: &mut Machine, key: Key) -> Result<(), String> {
        match key {
            Key::Tab => {
                self.debug = !self.debug;
                self.notice = "Tab switches between the game and Probe".into();
            }
            Key::Space | Key::F5 => {
                if self.goal == Goal::Paused {
                    self.begin(m, Goal::Play);
                } else {
                    self.pause("Paused");
                }
            }
            Key::M => self.muted = !self.muted,
            Key::Minus | Key::NumPadMinus => self.set_volume(self.volume.saturating_sub(10)),
            Key::Equal | Key::NumPadPlus => self.set_volume((self.volume + 10).min(100)),
            Key::F1 => {
                self.debug = true;
                self.page = 7;
                self.pause("Help open. Select a pane with 1-9, 0, C or V.");
            }
            Key::Slash => {
                self.debug = true;
                self.pause("Type a command and press Enter");
                self.command = Some(String::new());
                self.caret = 0;
            }
            Key::F2 => {
                self.timeline.saved = Some((Checkpoint::now(m, &self.path)?, m.snapshot()));
                self.diff_offset = 0;
                self.notice = format!(
                    "Saved frame {}. Press 0 to compare memory and registers.",
                    m.cpu().frame
                );
            }
            Key::F3 => {
                let (cp, _) = self
                    .timeline
                    .saved
                    .as_ref()
                    .ok_or("F2 saves an in-memory checkpoint first")?;
                m.restore_debug_checkpoint(&cp.data)?;
                let path = cp.path.clone();
                self.movie = None;
                self.clear_timeline();
                self.path = path;
                self.pause("Checkpoint restored");
            }
            _ if !self.debug => {}
            Key::F4 if self.page == HISTORY_PAGE => self.select_pane(0),
            Key::F4 => self.history_table(0),
            key if self.page == HISTORY_PAGE && self.history_key(m, key)? => {}
            Key::F6 if self.page == SOURCE_PAGE => self.select_pane(0),
            Key::F6 => self.browse(m, "")?,
            key if self.page == SOURCE_PAGE && self.browser_key(m, key)? => {}
            Key::Key1
            | Key::Key2
            | Key::Key3
            | Key::Key4
            | Key::Key5
            | Key::Key6
            | Key::Key7
            | Key::Key8 => {
                self.select_pane(key as usize - Key::Key1 as usize);
            }
            Key::Key9 => self.select_pane(8),
            Key::Key0 => self.select_pane(9),
            Key::L => {
                if self.page == 0 && self.locals.is_some() {
                    self.select_pane(0);
                } else if self.locals.is_some() {
                    self.page = 0;
                } else {
                    self.open_locals(None)?;
                }
            }
            Key::J => {
                if self.page == 5 && self.timing.offset.is_some() {
                    self.select_pane(5)
                } else {
                    self.nmi_table(0)?;
                }
            }
            Key::K if self.page == STACK_PAGE => self.call_action(m, "ram", 0)?,
            Key::K => self.call_table(m, 0)?,
            Key::C => self.select_pane(10),
            Key::V => self.select_pane(11),
            Key::E if self.page == 8 => {
                let (id, _, text) = self
                    .stop_record(m, self.selected_stop)
                    .ok_or("Select a stop first")?;
                let command = format!("edit {id} {text}");
                self.caret = command.len();
                self.command = Some(command);
                self.pause("Edit stop");
            }
            Key::T | Key::Delete if self.page == 8 => {
                let (id, enabled, _) = self
                    .stop_record(m, self.selected_stop)
                    .ok_or("Select a stop first")?;
                let verb = if key == Key::Delete {
                    "delete"
                } else if enabled {
                    "disable"
                } else {
                    "enable"
                };
                self.execute(m, &format!("{verb} {id}"))?;
            }
            Key::Home => {
                if let Some(page) = &mut self.timing.offset {
                    *page = 0;
                }
                if let Some(panel) = &mut self.locals {
                    panel.offset = 0;
                }
                self.cursor = None;
                self.memory = 0;
                self.sprite = 0;
                self.nametable = 0;
                self.palette = 0;
                self.selected_stop = 0;
                self.selected_call = 0;
                self.diff_offset = 0;
                self.bus_offset = 0;
            }
            Key::PageDown | Key::RightBracket => self.navigate(m, 1),
            Key::PageUp | Key::LeftBracket => self.navigate(m, -1),
            Key::I | Key::F11 => self.begin(m, Goal::Instruction),
            Key::O | Key::F10 => {
                let cpu = m.cpu();
                if m.peek(cpu.pc) == 0x20 {
                    self.begin(m, Goal::Over(m.call_depth()))
                } else {
                    self.begin(m, Goal::Instruction)
                }
            }
            Key::U | Key::F12 if self.page == STACK_PAGE => {
                self.call_action(m, "out", self.selected_call)?
            }
            Key::U | Key::F12 => {
                let depth = m.call_depth();
                if depth == 0 {
                    return Err("No recorded caller to return to".into());
                }
                self.begin(m, Goal::Out(depth));
            }
            Key::S | Key::D | Key::F7 | Key::F8 => self.source_step(
                m,
                matches!(key, Key::D | Key::F8),
                matches!(key, Key::F7 | Key::F8),
            )?,
            Key::N => self.begin(m, Goal::NextLine(m.cpu().scanline)),
            Key::F => self.begin(m, Goal::Frame(m.cpu().frame + 1)),
            Key::G => self.begin(m, Goal::Cursor(self.cursor(m))),
            Key::B | Key::F9 => {
                let site = self.cursor(m);
                let target = if site.offset.is_some() {
                    Target::Linked(site)
                } else {
                    Target::Virtual(site.pc)
                };
                self.add_break(target, format!("{:04X}", site.pc), None, None)?;
            }
            Key::Backspace => self.reverse(m, Rewind::Instructions(1))?,
            Key::Q => self.reverse(m, Rewind::Source)?,
            Key::H => self.reverse(m, Rewind::Frame)?,
            Key::W => {
                self.pause("Watchpoint");
                self.command = Some("watch w ".into());
                self.caret = 8;
            }
            Key::R => {
                if self.goal != Goal::Paused && self.replaying() {
                    return Err("Pause replay before starting a recording".into());
                }
                if let Some(movie) = &mut self.movie
                    && movie.recording
                {
                    movie.finish(m);
                    self.notice = format!(
                        "Recorded {} frames and {} instructions. P verifies replay.",
                        movie.frames.len(),
                        movie.end - movie.checkpoint.count
                    );
                } else {
                    self.movie = Some(Movie {
                        checkpoint: Checkpoint::now(m, &self.path)?,
                        expected: None,
                        changes: VecDeque::new(),
                        frames: Vec::new(),
                        frame_index: 0,
                        end: m.instructions(),
                        recording: true,
                        replaying: false,
                        index: 0,
                    });
                    self.notice = "Recording both controllers. Press R to finish.".into();
                }
            }
            Key::Y => self.resume_replay(m)?,
            Key::P => {
                let movie = self
                    .movie
                    .as_mut()
                    .filter(|v| v.end > v.checkpoint.count)
                    .ok_or("Use R to record inputs first")?;
                movie.finish(m);
                m.restore_debug_checkpoint(&movie.checkpoint.data)?;
                movie.index = 0;
                movie.frame_index = 0;
                movie.replaying = true;
                let path = movie.checkpoint.path.clone();
                self.clear_timeline();
                self.path = path;
                self.begin(m, Goal::Replay);
            }
            _ => {}
        }
        Ok(())
    }

    fn set_volume(&mut self, percent: u8) {
        self.volume = percent.min(100);
        self.notice = if self.muted {
            format!("Output level {}%. M unmutes the speaker.", self.volume)
        } else {
            format!(
                "Output level {}%. The emulated mix is unchanged.",
                self.volume
            )
        };
    }
    fn navigate(&mut self, m: &Machine, delta: i16) {
        let d = i32::from(delta);
        match self.page {
            HISTORY_PAGE => self.history_move(delta as isize),
            SOURCE_PAGE => {
                if let Err(msg) = self.browser_key(m, if delta > 0 { Key::Down } else { Key::Up }) {
                    self.pause(msg);
                }
            }
            0 => {
                if let Some(panel) = &mut self.locals {
                    panel.navigate(delta);
                    return;
                }
                let cursor = self.cursor(m);
                self.cursor = if delta < 0 {
                    self.listing.previous(m, cursor)
                } else {
                    self.listing.following(m, cursor).or(Some(cursor))
                };
            }
            STACK_PAGE => {
                self.selected_call = self
                    .selected_call
                    .saturating_add_signed(isize::from(delta))
                    .min(m.call_depth().saturating_sub(1))
            }
            1 => self.memory = self.memory.wrapping_add_signed(delta * 256),
            2 => self.palette = (self.palette as i32 + d).rem_euclid(8) as usize,
            3 => self.nametable = (self.nametable as i32 + d).rem_euclid(4) as usize,
            4 => self.sprite = (self.sprite as i32 + d).rem_euclid(64) as usize,
            5 => self.timing.navigate(delta),
            8 => {
                let count = self.breaks.len() + m.watchpoints().len();
                self.selected_stop = self
                    .selected_stop
                    .saturating_add_signed(delta as isize)
                    .min(count.saturating_sub(1));
            }
            9 => {
                self.diff_offset = self
                    .diff_offset
                    .saturating_add_signed(delta as isize * DIFF_ROWS as isize)
            }
            11 => {
                let count = m.bus_events(0, 0)["retained"].as_u64().unwrap_or(0) as usize;
                let max = count.saturating_sub(1) / BUS_ROWS * BUS_ROWS;
                self.bus_offset = self
                    .bus_offset
                    .saturating_add_signed(-(delta as isize) * BUS_ROWS as isize)
                    .min(max);
            }
            _ => (),
        }
    }

    fn select_pane(&mut self, page: usize) {
        if page == 0 {
            self.locals = None;
        }
        self.page = page;
        if page == 5 {
            self.timing.offset = None;
        }
        if page == 8 {
            self.pause("Stops. Brackets select. E edits, T toggles, Delete removes.");
        } else if page == 9 {
            self.pause("F2 saves a reference. Brackets page through changed bytes.");
        } else if page == 11 {
            self.bus_offset = 0;
            self.pause("CPU bus. /bus starts capture. [ older, ] newer. /bus off disables it.");
        }
    }

    fn stop_record(&self, m: &Machine, index: usize) -> Option<(String, bool, String)> {
        if let Some(b) = self.breaks.get(index) {
            let when = b
                .raw
                .as_ref()
                .map_or(String::new(), |expr| format!(" if {expr}"));
            return Some((
                format!("B{}", index + 1),
                b.enabled,
                format!("break {}{when}", b.description),
            ));
        }
        let i = index.checked_sub(self.breaks.len())?;
        let w = m.watchpoints().get(i)?;
        Some((format!("W{}", i + 1), w.enabled, watch_text(w)))
    }

    fn stop_id(&self, m: &Machine, text: Option<&str>) -> Result<(bool, usize), String> {
        let text = text.ok_or("Specify B1, W1 or another stop ID")?;
        let (prefix, suffix) = text.split_at_checked(1).ok_or("Invalid stop ID")?;
        let watch = match prefix {
            "B" | "b" => false,
            "W" | "w" => true,
            _ => return Err("Stop ID starts with B or W".into()),
        };
        let len = if watch {
            m.watchpoints().len()
        } else {
            self.breaks.len()
        };
        let n = suffix
            .parse::<usize>()
            .ok()
            .filter(|i| (1..=len).contains(i))
            .ok_or("Unknown stop ID")?;
        Ok((watch, n - 1))
    }

    fn bus_command(&mut self, m: &mut Machine, words: Vec<&str>) -> Result<(), String> {
        let span = |word: &str| -> Result<(u16, u16), String> {
            let (a, b) = word.split_once('-').unwrap_or((word, word));
            Ok((self.listing.address(a)?, self.listing.address(b)?))
        };
        let byte = |word: &str| -> Result<u8, String> {
            u8::try_from(self.listing.address(word)?).map_err(|_| "Expected a hex byte".to_owned())
        };
        let note = match words.as_slice() {
            ["off"] => {
                m.set_bus_trace(None)?;
                "Bus capture disabled".to_owned()
            }
            ["clear"] => {
                m.clear_bus_events();
                "Bus history and counters cleared".to_owned()
            }
            _ => {
                let append = words.first() == Some(&"+");
                let mut cfg = if append {
                    m.bus_config().cloned().unwrap_or_default()
                } else {
                    BusConfig::default()
                };
                let mut filter = BusFilter::default();
                let mut range = false;
                let mut access = false;
                let mut capacity = false;
                for word in words.iter().skip(usize::from(append)) {
                    match *word {
                        "stop" if !filter.stop => filter.stop = true,
                        "r" | "w" | "rw" if !access => {
                            filter.access = (*word).to_owned();
                            access = true;
                        }
                        _ => match word.split_once('=') {
                            Some(("pc", v)) if filter.pc.is_none() => {
                                let (first, last) = span(v)?;
                                filter.pc = Some(first);
                                filter.pc_end = Some(last);
                            }
                            Some(("opcode", v)) if filter.opcode.is_none() => {
                                filter.opcode = Some(byte(v)?)
                            }
                            Some(("value", v)) if filter.value.is_none() => {
                                filter.value = Some(byte(v)?)
                            }
                            Some(("kind", v)) if filter.kind.is_none() => {
                                filter.kind = Some(v.to_owned())
                            }
                            Some(("capacity", v)) if !capacity => {
                                capacity = true;
                                cfg.capacity = v
                                    .parse()
                                    .map_err(|_| "Expected decimal capacity 1..65536")?;
                            }
                            None if !range => {
                                (filter.start, filter.end) = span(word)?;
                                range = true;
                            }
                            _ => return Err(format!("Unknown or repeated bus argument {word}")),
                        },
                    }
                }
                // Keep an explicit match-all rule so /bus + ... can
                // append a stop without losing the surrounding context.
                cfg.filters.push(filter);
                let stops = cfg.filters.iter().filter(|r| r.stop).count();
                let count = cfg.filters.len();
                m.set_bus_trace(Some(cfg))?;
                format!(
                    "Bus recording restarted. {count} filter(s), {stops} stop rule(s). [ older, ] newer."
                )
            }
        };
        self.page = 11;
        self.bus_offset = 0;
        self.bus_stop = None;
        self.pause(note);
        Ok(())
    }

    fn execute(&mut self, m: &mut Machine, command: &str) -> Result<(), String> {
        let mut fields = command.split_ascii_whitespace();
        let mut op = fields.next().unwrap_or_default().to_lowercase();
        let edit = if op == "edit" {
            let (watch, index) = self.stop_id(m, fields.next())?;
            op = fields.next().unwrap_or_default().to_lowercase();
            if (watch && op != "watch") || (!watch && op != "break") {
                return Err("Use edit B1 break address or edit W1 watch r address".into());
            }
            Some(index)
        } else {
            None
        };
        let addr = |arg: Option<&str>| {
            self.listing
                .address(arg.ok_or("Specify a symbol or hex address")?)
        };
        let number = |arg: Option<&str>| {
            arg.ok_or("Specify a decimal count")
                .and_then(|s| s.parse::<u64>().map_err(|_| "Expected decimal count"))
        };
        let condition =
            |words: std::str::SplitAsciiWhitespace<'_>| -> Result<Option<String>, String> {
                let raw = words.collect::<Vec<_>>().join(" ");
                if raw.is_empty() {
                    return Ok(None);
                }
                let expr = raw
                    .strip_prefix("if ")
                    .ok_or("Use 'if' before the condition")?;
                Ok(Some(expr.to_owned()))
            };
        match op.as_str() {
            "source" | "find" => {
                let arg = command
                    .trim_start()
                    .split_once(char::is_whitespace)
                    .map_or("", |(_, s)| s.trim());
                if op == "source" {
                    self.browse(m, arg)?;
                } else {
                    self.source_find(m, arg)?;
                }
            }
            "volume" => {
                let percent = number(fields.next())?;
                if percent > 100 || fields.next().is_some() {
                    return Err("Use volume with a decimal percentage from 0 to 100".into());
                }
                self.set_volume(percent as u8);
            }
            "resume" | "replay" => {
                if fields.next().is_some() {
                    return Err("Use replay or resume without arguments".into());
                }
                if op == "resume" {
                    self.resume_replay(m)?;
                } else {
                    self.action(m, Key::P)?;
                }
            }
            "locals" => {
                let owner = fields.next();
                if fields.next().is_some() {
                    return Err("Use locals or locals function".into());
                }
                self.open_locals(owner)?;
            }
            "stops" => self.select_pane(8),
            "diff" => {
                self.diff_offset = fields
                    .next()
                    .map(|s| s.parse::<usize>())
                    .transpose()
                    .map_err(|_| "Use a decimal change offset")?
                    .unwrap_or(0);
                self.select_pane(9);
            }
            "calls" | "caller" | "entry" | "return" | "live-return" | "out" => {
                let index = stack::parse_index(fields)?;
                self.call_action(m, &op, index)?;
            }
            "cart" => self.select_pane(10),
            "bus" => self.bus_command(m, fields.collect())?,
            "enable" | "disable" | "delete" => {
                let (watch, index) = self.stop_id(m, fields.next())?;
                if fields.next().is_some() {
                    return Err("Specify a single stop ID".into());
                }
                if watch {
                    let mut specs = m.watchpoints().to_vec();
                    if op == "delete" {
                        specs.remove(index);
                    } else {
                        specs[index].enabled = op == "enable";
                    }
                    m.set_watchpoints(&specs)?;
                } else if op == "delete" {
                    self.breaks.remove(index);
                } else {
                    self.breaks[index].enabled = op == "enable";
                }
                let count = self.breaks.len() + m.watchpoints().len();
                self.selected_stop = self.selected_stop.min(count.saturating_sub(1));
                self.notice = format!("Updated stops. {count} configured.");
            }
            "mem" | "ram" => {
                self.memory = addr(fields.next())?;
                self.page = 1;
                self.notice = format!("Memory at {:04X}. Page keys move 256 bytes.", self.memory);
            }
            "goto" | "until" => {
                let arg = fields
                    .next()
                    .ok_or("Specify a symbol, address or file.ax:line")?;
                if fields.next().is_some() {
                    return Err("Specify one location".into());
                }
                let target = self.command_target(m, arg)?;
                if op == "until" {
                    self.begin(m, Goal::Until(target));
                } else {
                    let site = target.cursor(&self.listing, m)?;
                    self.select_pane(0);
                    self.cursor = Some(site);
                    self.notice = format!("Cursor at {:04X}. G runs to this instruction.", site.pc);
                }
            }
            "history" => return self.history_command(m, false, fields),
            "nmis" => {
                let offset = fields
                    .next()
                    .unwrap_or("0")
                    .parse::<usize>()
                    .map_err(|_| "Use nmis with an optional decimal index")?;
                if fields.next().is_some() {
                    return Err("Use nmis with an optional index".into());
                }
                self.nmi_table(offset)?;
            }
            "back" => {
                let by = match fields.next() {
                    None => Rewind::Instructions(1),
                    Some("source") => Rewind::Source,
                    Some("history") => return self.history_command(m, true, fields),
                    Some("ax") => {
                        if fields.next().is_some() {
                            return Err("Use back ax without a count.".into());
                        }
                        return self.back_axiom(m);
                    }
                    Some("frame") => Rewind::Frame,
                    Some("call") => {
                        return self.call_action(m, "back", stack::parse_index(fields)?);
                    }
                    Some("nmi") => {
                        let offset = fields
                            .next()
                            .unwrap_or("0")
                            .parse::<usize>()
                            .map_err(|_| "Use back nmi with an optional decimal index")?;
                        if fields.next().is_some() {
                            return Err("Use back nmi with an optional index".into());
                        }
                        return self.back_nmi(m, offset);
                    }
                    arg => Rewind::Instructions(number(arg)?),
                };
                if fields.next().is_some() {
                    return Err(
                        "Use back [N], back source, back ax, back frame, back history N, back call N or back nmi N"
                            .into(),
                    );
                }
                self.reverse(m, by)?;
            }
            "step" | "next" => {
                let axiom_only = match fields.next() {
                    None => false,
                    Some("ax") if fields.next().is_none() => true,
                    _ => return Err("Use step, next, step ax or next ax".into()),
                };
                self.source_step(m, op == "next", axiom_only)?;
            }
            "cycles" => {
                let count = number(fields.next())?;
                if !(1..=36_000_000).contains(&count) {
                    return Err("Use 1 to 36000000 cycles".into());
                }
                self.begin(m, Goal::Cycles(m.cpu().cycles + count));
            }
            "frame" => {
                let count = number(fields.next())?;
                if !(1..=900).contains(&count) {
                    return Err("Use 1 to 900 frames".into());
                }
                self.begin(m, Goal::Frame(m.cpu().frame + count));
            }
            "scan" => {
                let scan = number(fields.next())?;
                if scan
                    > m.info()["ppu"]["prerender_scanline"]
                        .as_u64()
                        .unwrap_or(261)
                {
                    return Err("Scanline exceeds current video profile".into());
                }
                self.begin(m, Goal::Scanline(scan as u16));
            }
            "break" => {
                let arg = fields
                    .next()
                    .ok_or("Specify a symbol, address or file.ax:line")?;
                let mut target = self.command_target(m, arg)?;
                if let Some(index) = edit
                    && self.breaks[index].description == arg
                {
                    target = self.breaks[index].target;
                }
                let description = if let Target::Line(pos) = target {
                    self.listing.line_name(pos)
                } else {
                    arg.to_owned()
                };
                self.add_break(target, description, condition(fields)?, edit)?;
            }
            "watch" => {
                let mode = fields.next().ok_or("Use watch r/w/rw address")?;
                let range = fields
                    .next()
                    .ok_or("Specify a hex address or start-end range")?;
                let (a, b) = range.split_once('-').unwrap_or((range, range));
                let when = condition(fields)?
                    .map(|expr| self.listing.expression(&expr))
                    .transpose()?;
                let start = addr(Some(a))?;
                let end = addr(Some(b))?;
                if let Some(index) = edit {
                    let mut specs = m.watchpoints().to_vec();
                    specs[index] = Watchpoint {
                        start,
                        end,
                        access: mode.into(),
                        condition: when,
                        enabled: specs[index].enabled,
                    };
                    m.set_watchpoints(&specs)?;
                    self.notice = format!("Updated watchpoint W{}", index + 1);
                } else {
                    m.watch(start, end, mode, when.as_deref())?;
                    self.selected_stop = self.breaks.len() + m.watchpoints().len() - 1;
                    self.notice = format!("{} data watchpoints configured", m.watchpoints().len());
                }
            }
            "eval" => {
                let expression = fields.collect::<Vec<_>>().join(" ");
                let value = m.evaluate(&self.listing.expression(&expression)?)?;
                self.notice = format!("{expression} = {value} (hex {value:X})");
            }
            "clear" => {
                self.breaks.clear();
                self.selected_stop = 0;
                m.clear_watches();
                self.notice = "Breakpoints and watchpoints cleared".into();
            }
            "profile" => {
                self.timing = Timing::default();
                self.page = 5;
                self.notice = "Cycle profiler restarted".into();
            }
            "reset" | "soft-reset" => {
                if fields.next().is_some() {
                    return Err("Use reset or soft-reset without arguments".into());
                }
                let soft = op == "soft-reset";
                if soft {
                    m.soft_reset();
                } else {
                    m.reset();
                }
                self.clear_timeline();
                self.movie = None;
                self.pause(if soft {
                    "Console reset. RAM retained."
                } else {
                    "Power reset"
                });
            }
            "" => self.notice.clear(),
            _ => return Err("Unknown command. F1 lists commands.".into()),
        }
        Ok(())
    }

    fn replaying(&self) -> bool {
        self.movie.as_ref().is_some_and(|movie| movie.replaying)
    }

    fn resume_replay(&mut self, m: &Machine) -> Result<(), String> {
        if self.goal != Goal::Paused || !self.replaying() {
            return Err("Pause a replay before resuming. P restarts the recording.".into());
        }
        self.begin(m, Goal::Replay);
        Ok(())
    }

    // A logical or physical watch can stop on the last instruction of
    // a recording. Verify before fetching another opcode in that case.
    fn finish_replay(&mut self, m: &mut Machine) -> bool {
        let Some(movie) = self
            .movie
            .as_mut()
            .filter(|v| v.replaying && m.instructions() >= v.end)
        else {
            return false;
        };
        movie.replaying = false;
        let message = if let Some(reason) = movie.verify_end(m) {
            self.debug = true;
            reason
        } else {
            format!(
                "Replay matched {} frames of RGBA, PCM, inputs and timing, plus the terminal snapshot",
                movie.frames.len()
            )
        };
        self.pause(message);
        true
    }

    fn controllers(&mut self, m: &mut Machine, input: [u8; 2]) {
        if self.replaying() {
            return;
        }
        if let Some(movie) = &mut self.movie
            && movie.recording
            && movie.changes.back().is_none_or(|c| c.1 != input)
        {
            if movie.changes.len() >= MOVIE_LIMIT {
                movie.finish(m);
                self.notice = "Recording ended at the 65536-change limit".into();
            } else {
                movie.changes.push_back((m.instructions(), input));
            }
        }
        m.pad(0, input[0]);
        m.pad(1, input[1]);
    }

    // A seek never monopolizes the event loop. Run at most one video frame
    // per update. Breakpoints stop before fetch and data watches after access.
    fn advance(&mut self, m: &mut Machine, input: [u8; 2]) -> Result<(), String> {
        if self.goal == Goal::Paused {
            return Ok(());
        }
        self.controllers(m, input);
        if !self.debug
            && self.goal == Goal::Play
            && self.breaks.is_empty()
            && m.watchpoints().is_empty()
            && !m
                .bus_config()
                .is_some_and(|c| c.filters.iter().any(|rule| rule.stop))
            && self.movie.is_none()
        {
            self.timeline.clear();
            self.path = SourcePath::default();
            self.stopped_break = None;
            self.timing = Timing::default();
            return m.frames(1);
        }
        let start = m.cpu();
        let replay = self.replaying();
        if replay && self.finish_replay(m) {
            return Ok(());
        }
        self.path.align(m);
        self.timeline.remember(m, &self.path)?;
        loop {
            let before = m.cpu();
            if replay && let Some(movie) = &mut self.movie {
                let prior = movie.index;
                movie.set_inputs(m);
                if prior != movie.index {
                    self.timeline.movie_input(m);
                }
            }
            let site = Site::at(m, before.pc);
            let entry = self.listing.statement_entry(self.path.previous, site);
            let resumed = self.stopped_break.take() == Some((m.instructions(), site));
            if (!resumed
                && (m.instructions() != self.stop_after
                    || matches!(self.goal, Goal::Play | Goal::Replay)))
                && let Some(stop) = self.breaks.iter().find(|b| b.matches(m, site, entry))
            {
                self.debug = true;
                self.stopped_break = Some((m.instructions(), site));
                self.pause(format!(
                    "Breakpoint at {:04X}   {}",
                    before.pc, stop.description
                ));
                break;
            }
            let op = if self.timing.in_nmi() {
                m.peek(before.pc)
            } else {
                0
            };
            m.step()?;
            if entry.is_some() {
                self.timeline
                    .statement(m.instructions() - 1, before, site, self.path.depth());
            }
            self.path.retired(m, site);
            self.timing.count(m, before, site, op == 0x40)?;
            if let Some(movie) = &mut self.movie
                && movie.recording
            {
                movie.end = m.instructions();
            }
            let after = m.cpu();
            if after.frame != before.frame
                && let Some(movie) = &mut self.movie
                && let Some(reason) = movie.boundary(m, replay)
            {
                m.hit();
                m.bus_hit();
                self.debug = true;
                movie.replaying = false;
                self.pause(reason);
                break;
            }
            let logical = if m.watchpoints().is_empty() {
                None
            } else {
                m.hit()
            };
            if let Some(event) = m.bus_hit() {
                self.debug = true;
                self.page = 11;
                let offset = m.bus_tail(2048).rev().position(|e| e.id == event.id);
                self.bus_stop = Some(event.id);
                self.bus_offset = offset.unwrap_or(0) / BUS_ROWS * BUS_ROWS;
                self.memory = event.addr & 0xff00;
                self.pause(format!(
                    "Bus #{} {} {:04X} = {:02X}, cycle {}, PC {:04X}{}{}",
                    event.id,
                    transfer_label(&event),
                    event.addr,
                    event.value,
                    event.cycle,
                    event.pc,
                    if offset.is_none() { " (evicted)" } else { "" },
                    if logical.is_some() {
                        " (also a logical watch)"
                    } else {
                        ""
                    }
                ));
                break;
            }
            if let Some(hit) = logical {
                self.debug = true;
                self.pause(format!(
                    "Watch {} {:04X} = {:02X}, instruction {:04X}",
                    hit["access"].as_str().unwrap_or("?"),
                    hit["addr"].as_u64().unwrap_or(0),
                    hit["value"].as_u64().unwrap_or(0),
                    before.pc
                ));
                break;
            }
            if replay && self.finish_replay(m) {
                break;
            }
            let reached = match self.goal {
                Goal::Paused | Goal::Instruction => true,
                Goal::Play | Goal::Replay => false,
                Goal::Cycles(n) => after.cycles >= n,
                Goal::Frame(n) => after.frame >= n,
                Goal::NextLine(n) => after.scanline != n,
                Goal::Scanline(n) => after.scanline == n,
                Goal::Cursor(s) => Site::here(m) == s,
                Goal::Until(target) => {
                    let dest = Site::here(m);
                    target.matches(dest, self.listing.statement_entry(self.path.previous, dest))
                }
                // A callee can change the saved return or discard it. Follow
                // the observed frame lifetime even when control resumes elsewhere.
                Goal::Over(depth) => m.call_depth() <= depth,
                Goal::Out(depth) => m.call_depth() < depth,
                Goal::Source {
                    pos,
                    depth,
                    axiom_only,
                } => {
                    let dest = Site::here(m);
                    depth.is_none_or(|base| m.call_depth() <= base)
                        && self.listing.location(dest).is_some_and(|next| {
                            // Reuse the breakpoint path. A deeper call can enter
                            // the very same source line at a higher CPU address.
                            (!axiom_only || self.listing.linked_axiom[next.0])
                                && (Some(next) != pos
                                    || self
                                        .listing
                                        .statement_entry(self.path.previous, dest)
                                        .is_some())
                        })
                }
            };
            if reached {
                self.pause(format!(
                    "Paused at {:04X}   {} instructions from previous stop",
                    after.pc,
                    m.instructions() - self.stop_after
                ));
                break;
            }
            if !matches!(self.goal, Goal::Play | Goal::Replay) && after.cycles >= self.until {
                self.pause("Seek stopped after 36 million cycles");
                break;
            }
            if after.frame != start.frame {
                break;
            }
        }
        Ok(())
    }
}

fn watch_text(w: &Watchpoint) -> String {
    let range = if w.start == w.end {
        format!("{:04X}", w.start)
    } else {
        format!("{:04X}-{:04X}", w.start, w.end)
    };
    let when = w
        .condition
        .as_ref()
        .map_or(String::new(), |c| format!(" if {c}"));
    format!("watch {} {range}{when}", w.access)
}

fn instruction(m: &Machine, site: Site, listing: &Listing) -> (String, String, u64) {
    let data = Listing::bytes(m, site);
    let op = forge_asm::opcode(data[0]);
    let length = usize::from(op.len);
    let bytes = data[..length]
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    let mapped = listing.code.get(&site);
    let code = mapped.filter(|r| !r.text.is_empty()).map_or_else(
        || {
            forge_asm::decode(&data, site.pc)
                .map(|v| v.0)
                .unwrap_or_default()
        },
        |r| r.text.clone(),
    );
    let cycles = mapped.map_or(u64::from(op.cycles), |r| r.cycles);
    (bytes, code, cycles)
}

fn label(v: &Value) -> &str {
    v.as_str().unwrap_or("-")
}
fn val(v: &Value) -> u64 {
    v.as_u64().unwrap_or_default()
}
fn on(v: &Value) -> &str {
    if v.as_bool() == Some(true) {
        "ON"
    } else {
        "OFF"
    }
}

fn cart_ram_label(info: &Value) -> String {
    let model = label(&info["mapping"]["registers"]["ram_model"]);
    match model {
        "absent" => "absent".into(),
        "fixed" => "8 KiB".into(),
        "sorom" => "16 KiB".into(),
        "sxrom" => "32 KiB".into(),
        _ => format!("{} KiB", val(&info["prg_ram_bytes"]) / 1024),
    }
}

fn mapper1_summary(r: &Value) -> String {
    let ram = match (label(&r["ram_model"]), r["ram_bank"].as_u64()) {
        ("absent", _) => "RAM absent".into(),
        ("fixed", Some(_)) => "RAM fixed".into(),
        (model, Some(bank)) => format!("{} RAM bank {bank}", model.to_uppercase()),
        (model, None) => format!("{} RAM off", model.to_uppercase()),
    };
    format!(
        "MMC1 {}   PRG mode {}   CHR mode {}   {ram}",
        label(&r["revision"]),
        on(&r["prg_mode"]),
        on(&r["chr_mode"])
    )
}

fn mapper4_summary(info: &Value) -> String {
    let r = &info["mapping"]["registers"];
    let name = if r["kind"] == "sl5020b" {
        format!("SL-5020B  $4132=${:02X}", val(&r["outer_chr"]))
    } else if let Some(acc) = r.get("mc_acc") {
        format!(
            "MC-ACC  A12 {}  phase {}",
            on(&acc["a12_high"]),
            val(&acc["phase"])
        )
    } else if r.get("mmc6_ram").is_some() {
        "MMC6".to_owned()
    } else if info["mmc3_board"]["approximate"] == true {
        "MMC3 fallback".to_owned()
    } else {
        format!("MMC3 {}", label(&r["revision"]))
    };
    format!(
        "{name}   R{}   PRG mode {}   CHR inversion {}",
        val(&r["selected"]),
        on(&r["prg_mode"]),
        on(&r["chr_inversion"])
    )
}

fn mapper5_lines(r: &Value) -> [String; 3] {
    // $5130 affects later writes. Already latched pages retain their high bits.
    let latches = &r["chr_latches_1k"];
    let pages = |start, end| {
        (start..end)
            .map(|n: usize| format!("{:03X}", val(&latches[n])))
            .collect::<Vec<_>>()
            .join(" ")
    };
    [
        format!(
            "MMC5 ELROM   PRG {}   CHR {}   Active {}   $5130 {}   ExRAM {}",
            val(&r["prg_mode"]),
            val(&r["chr_mode"]),
            label(&r["chr_set"]).to_uppercase(),
            val(&r["chr_hi"]),
            val(&r["exram_mode"])
        ),
        format!("CHR regs   A  {}    B  {}", pages(0, 8), pages(8, 12)),
        format!(
            "IRQ {}   Target {}   Line {}   Pending {}   In frame {}",
            on(&r["irq_enabled"]),
            val(&r["irq_target"]),
            val(&r["scanline"]),
            on(&r["irq_pending"]),
            on(&r["in_frame"])
        ),
    ]
}

fn vrc4a_lines(r: &Value) -> [String; 3] {
    [
        format!(
            "VRC4a  021:1   PRG mode {}   $8000 #{:02X}   $A000 #{:02X}   A1/A2",
            val(&r["prg_mode"]),
            val(&r["prg_banks"][0]),
            val(&r["prg_banks"][1])
        ),
        format!(
            "CHR latches  {}",
            (0..8)
                .map(|i| format!("${:03X}", val(&r["chr_latches_1k"][i])))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        format!(
            "IRQ {}   {}   Latch {:02X}   Counter {:02X}   Pending {}",
            on(&r["irq_enabled"]),
            if r["irq_cycle_mode"] == true {
                "CPU"
            } else {
                "scanline"
            },
            val(&r["irq_latch"]),
            val(&r["irq_counter"]),
            on(&r["irq_pending"])
        ),
    ]
}

fn cart_footer(info: &Value) -> Option<(u32, String)> {
    let mut items = Vec::new();
    let mut color = CYAN;
    if let Some(board) = info.get("mmc3_board") {
        let sub = val(&board["submapper"]);
        if board["model"] == "sl5020b" {
            let high_bits = &info["mapping"]["registers"]["chr_a18"];
            return Some((
                GOLD,
                format!(
                    "012:0 MMC3A   A18 $0000={} $1000={}   Language D0 assumed high",
                    val(&high_bits[0]),
                    val(&high_bits[1])
                ),
            ));
        }
        if board["approximate"] == true {
            return Some((
                RED,
                format!("004:{sub} approx.   {}", label(&board["limitation"])),
            ));
        }
        let name = match sub {
            1 => "MMC6",
            2 => "fixed NT",
            4 => "NEC MMC3",
            _ => "MMC3",
        };
        items.push(format!("004:{sub} {name}"));
        if board["overridden"] == true {
            color = GOLD;
            items.push(format!(
                "IRQ override {}",
                label(&info["mmc3_revision"]).to_uppercase()
            ));
        }
        if let Some(byte) = info["mapping"]["registers"]["prg_ram_control"].as_u64() {
            items.push(format!("$A001 {byte:02X}"));
        }
        if let Some(gates) = info["mapping"]["registers"].get("mmc6_ram") {
            let access = |read: &str, write: &str| {
                if gates[write] == true {
                    "RW"
                } else if gates[read] == true {
                    "R-"
                } else {
                    "--"
                }
            };
            items.push(if gates["master"] == true {
                format!(
                    "Lo {} Hi {}",
                    access("lower_read", "lower_write"),
                    access("upper_read", "upper_write")
                )
            } else {
                "RAM off".to_owned()
            });
        }
    }
    if let Some(nv) = info.get("declared_nvram") {
        items.push(format!(
            "Save {} PRG + {} CHR",
            val(&nv["prg_bytes"]),
            val(&nv["chr_bytes"])
        ));
    }
    (!items.is_empty()).then(|| (color, items.join("  ")))
}

impl Display {
    fn paint(&mut self, p: &mut Probe, m: &mut Machine) {
        let cpu = m.cpu();
        let at = p.cursor(m);
        let info = m.info();
        let running = p.goal != Goal::Paused;
        let selected = if cpu.halted {
            RED
        } else if running {
            MINT
        } else {
            GOLD
        };
        self.data.fill(BACK);
        self.rect(0, 0, WIDTH, 42, SURFACE);
        self.rect(0, 0, 6, 42, MINT);
        self.big(16, 13, INK, "PROBE");
        self.text(106, 17, MUTED, "FORGE6502");
        self.rect(207, 10, 94, 22, selected);
        self.text(
            222,
            17,
            BACK,
            if cpu.halted {
                "HALTED"
            } else if running {
                "RUNNING"
            } else {
                "PAUSED"
            },
        );
        self.text(320, 17, INK, format!("PC {:04X}", cpu.pc));
        self.text(405, 17, MUTED, format!("FRAME {:>7}", cpu.frame));
        self.text(542, 17, MUTED, format!("CPU {:>12} CYC", cpu.cycles));
        self.text(
            736,
            17,
            CYAN,
            format!(
                "{} +{}  MAPPER {}",
                label(&info["region"]).to_uppercase(),
                val(&info["phase"]),
                val(&info["mapper"])
            ),
        );
        if let Some(movie) = &p.movie {
            self.text(
                924,
                17,
                if movie.recording { RED } else { MINT },
                if movie.recording {
                    "* RECORDING"
                } else if movie.replaying && p.goal == Goal::Paused {
                    "Y RESUME"
                } else if movie.replaying {
                    "REPLAY"
                } else {
                    "REC READY"
                },
            );
        }
        self.text(
            1038,
            17,
            if p.audio_ok && !p.muted && p.volume != 0 {
                MINT
            } else {
                MUTED
            },
            if !p.audio_ok {
                "AUDIO OFF".to_owned()
            } else if p.muted {
                "MUTED".to_owned()
            } else {
                format!("VOL {:3}%", p.volume)
            },
        );
        self.text(1128, 17, INK, "F1 HELP");
        for (i, (name, _)) in TOOLBAR.iter().enumerate() {
            let x = 16 + 117 * i;
            self.rect(x, 49, 112, 24, if i == 0 { SELECT } else { SURFACE });
            let title = if i == 0 && running {
                "Space Pause"
            } else {
                name
            };
            self.text(
                x + (112 - title.len() * 8) / 2,
                57,
                if i == 0 { MINT } else { INK },
                title,
            );
        }
        self.screen(m.rgba());
        self.panel(RX, HEADER, RWIDTH, 480);
        for (i, name) in TABS.iter().enumerate() {
            let tx = RX + (i * RWIDTH).div_ceil(TABS.len());
            let width = RWIDTH / TABS.len();
            let stack_tab = p.page == STACK_PAGE && i == 1;
            let source_tab = p.page == SOURCE_PAGE && i == 0;
            let history_tab = p.page == HISTORY_PAGE && i == 0;
            let active = i == p.page || stack_tab || source_tab || history_tab;
            let name = if history_tab {
                "F4 Log"
            } else if source_tab {
                "F6 Src"
            } else if stack_tab {
                "K Stk"
            } else {
                *name
            };
            if active {
                self.rect(tx + 1, HEADER + 1, width - 2, 29, SELECT);
                self.rect(tx + 1, HEADER + 29, width - 2, 2, MINT);
            }
            self.text(
                tx + width.saturating_sub(name.len() * 8) / 2,
                HEADER + 11,
                if active { MINT } else { MUTED },
                name,
            );
        }
        if p.page == SOURCE_PAGE {
            p.listing.read_file(p.browser.pos.0);
        } else {
            p.listing.ensure_source(at);
        }
        match p.page {
            0 => {
                if let Some(panel) = &p.locals {
                    self.local_storage(p, m, panel);
                } else {
                    self.code(p, m, at);
                }
            }
            HISTORY_PAGE => self.history_view(p, m),
            SOURCE_PAGE => self.file_view(p, m),
            STACK_PAGE => self.call_view(p, m),
            1 => self.memory(p, m),
            2 => self.patterns(p, m),
            3 => self.map_view(p, m, &info["ppu"]),
            4 => self.oam(p, m, &info["ppu"]),
            5 => self.profile(p, &info),
            6 => self.audio(p, m, &info["apu"]),
            8 => self.stops(p, m),
            9 => self.diff(p, m),
            10 => self.cart(&info),
            11 => self.bus_view(p, m),
            _ => self.help(),
        }
        self.registers(p, m, cpu, &info);
        self.bottom(p, m, &info);
        self.rect(0, HEIGHT - 32, WIDTH, 32, INSET);
        if let Some(buffer) = &p.command {
            self.text(16, HEIGHT - 20, MINT, "COMMAND");
            let caret = p.caret.min(buffer.len());
            let first = caret.saturating_sub(98);
            self.text(90, HEIGHT - 20, INK, clip(&buffer[first..], 107));
            self.rect(88 + (caret - first) * 8, HEIGHT - 23, 2, 14, MINT);
            self.text(992, HEIGHT - 20, MUTED, "Enter Apply  Esc Cancel");
        } else {
            self.text(
                16,
                HEIGHT - 20,
                if cpu.halted { RED } else { INK },
                clip(&p.notice, 109),
            );
            self.text(914, HEIGHT - 20, MUTED, "Arrows  Z/B  X/A  Shift  Enter");
        }
    }

    fn registers(&mut self, p: &Probe, m: &Machine, c: CpuState, info: &Value) {
        self.panel(16, 574, 512, 106);
        for (i, (name, value)) in [("A", c.a), ("X", c.x), ("Y", c.y), ("SP", c.sp), ("P", c.p)]
            .iter()
            .enumerate()
        {
            let x = 30 + i * 67;
            self.text(x, 587, MUTED, *name);
            self.big(x, 605, INK, format!("{value:02X}"));
        }
        for (i, flag) in "NV-BDIZC".chars().enumerate() {
            let set = c.p & (0x80 >> i) != 0;
            let x = 360 + i * 19;
            self.rect(x, 586, 17, 33, if set { SELECT } else { INSET });
            self.text(x + 5, 591, if set { MINT } else { FAINT }, flag.to_string());
            self.text(
                x + 5,
                605,
                if set { INK } else { MUTED },
                if set { "1" } else { "0" },
            );
        }
        let inhibit = info["ppu"]["write_inhibit"] == true;
        self.text(
            30,
            636,
            if inhibit { GOLD } else { CYAN },
            if inhibit {
                format!(
                    "PPU  {:03} / {:03}    Warmup   Ignoring $2000/1/5/6 writes",
                    c.scanline, c.dot
                )
            } else {
                format!(
                    "PPU  {:03} / {:03}    VBlank {}   NMI {}   Render {}",
                    c.scanline,
                    c.dot,
                    on(&info["ppu"]["vblank"]),
                    on(&info["ppu"]["nmi"]),
                    on(&info["ppu"]["rendering"])
                )
            },
        );
        let banks = &info["prg_banks_8k"];
        let buttons = m.pads();
        self.text(
            30,
            657,
            MUTED,
            format!(
                "PRG  {:02X} {:02X} {:02X} {:02X}    Pad {:02X} {:02X}    Break {}   Watch {}",
                val(&banks[0]),
                val(&banks[1]),
                val(&banks[2]),
                val(&banks[3]),
                buttons[0],
                buttons[1],
                p.breaks.len(),
                m.watchpoints().len()
            ),
        );
    }
    fn bottom(&mut self, p: &Probe, m: &Machine, info: &Value) {
        self.panel(RX, 574, RWIDTH, 106);
        self.text(X, 587, MINT, "F4 LOG");
        let h = m.history();
        let text = h
            .as_array()
            .map(|a| {
                a.iter()
                    .skip(a.len().saturating_sub(12))
                    .map(|v| format!("{:04X}", val(v)))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        self.text(
            X + 80,
            587,
            MUTED,
            if text.is_empty() { "--" } else { &text },
        );
        self.text(X, 608, CYAN, "K CALLS");
        let calls = m.calls();
        let trail = calls
            .as_array()
            .map(|rows| {
                rows.iter()
                    .rev()
                    .take(6)
                    .rev()
                    .map(|c| format!("{} {:04X}", label(&c["kind"]), val(&c["entry"])))
                    .collect::<Vec<_>>()
                    .join(" > ")
            })
            .unwrap_or_default();
        self.text(
            X + 80,
            608,
            INK,
            if trail.is_empty() {
                "No active calls recorded"
            } else {
                &trail
            },
        );
        let timing = &p.timing;
        self.text(
            X,
            629,
            MUTED,
            format!(
                "NMI last {:4}   peak {:4}    frame {:5}    rewind {} stops",
                timing.last_cycles(),
                timing.max_nmi,
                timing.frame_cycles,
                p.timeline.past.len()
            ),
        );
        let budget = if info["region"] == "pal" { 7459 } else { 2273 };
        let bar = timing.last_cycles();
        self.rect(X, 648, 603, 10, INSET);
        self.rect(
            X,
            648,
            ((bar.min(budget) * 603) / budget) as usize,
            10,
            if timing.last_late() { RED } else { MINT },
        );
        self.text(
            X,
            664,
            if timing.last_late() { RED } else { FAINT },
            if timing.last_late() {
                "RTI missed the VBlank deadline. J shows service history and return dots."
                    .to_owned()
            } else {
                format!(
                    "NMI service / {budget} nominal VBlank cycles. Includes vector, DMA and RTI."
                )
            },
        );
    }
    fn code(&mut self, p: &Probe, m: &Machine, at: Site) {
        let current = Site::here(m);
        let listing = &p.listing;
        let mapped = listing.code.get(&at);
        let source = mapped
            .and_then(|l| listing.source.get(&l.file))
            .filter(|v| !v.is_empty());
        if let Some(line) = mapped {
            let name = listing.file_caption(line.file);
            let title = format!(
                "{}   line {}   bank {}{}",
                name,
                line.number,
                line.bank,
                if Listing::active(m, at) {
                    ""
                } else {
                    "   inactive"
                }
            );
            self.text(X, BODY + 4, CYAN, clip(&title, 64));
            if let Some(actual) = listing.drift.get(&line.file) {
                self.text(
                    X,
                    BODY + 23,
                    RED,
                    format!(
                        "Source changed ({actual:08x} vs {:08x}). Rebuild to view matching text.",
                        listing.checksums[&line.file]
                    ),
                );
            } else if source.is_none() && line.number > 0 {
                self.text(
                    X,
                    BODY + 23,
                    FAINT,
                    "Source text unavailable. Showing the linked instructions.",
                );
            }
        } else {
            self.text(
                X,
                BODY + 4,
                CYAN,
                "Assembly only. Source location unavailable for this PC and bank.",
            );
        }
        if !listing.files.is_empty() {
            self.text(X + 530, BODY + 4, MINT, "F6 Source");
        }
        if let (Some(line), Some(lines)) = (mapped, source) {
            let first = line.number.saturating_sub(3);
            for (i, s) in lines.iter().enumerate().skip(first).take(6) {
                let y = BODY + 26 + (i - first) * 17;
                let marked = i + 1 == line.number;
                if marked {
                    self.rect(X - 4, y - 4, 611, 15, SELECT);
                }
                self.text(
                    X,
                    y,
                    if marked { MINT } else { FAINT },
                    format!("{:>5}", i + 1),
                );
                let pos = (line.file, i + 1);
                if let Some(stop) = p.breaks.iter().find(|b| b.target == Target::Line(pos)) {
                    self.rect(X + 44, y + 1, 7, 7, if stop.enabled { RED } else { FAINT });
                } else if listing.by_line.contains_key(&pos) {
                    self.rect(X + 46, y + 3, 3, 3, FAINT);
                }
                self.text(X + 56, y, if marked { INK } else { MUTED }, clip(s, 68));
            }
        }
        let title = if source.is_some() {
            BODY + 137
        } else {
            BODY + 50
        };
        self.rect(X - 5, title - 6, 616, 21, INSET);
        self.text(
            X,
            title,
            FAINT,
            "   PC     BYTES       INSTRUCTION           BASE   SYMBOL",
        );
        let mut site = at;
        let count = (END - title - 47) / 17;
        for i in 0..count {
            let y = title + 24 + i * 17;
            let (bytes, code, cycles) = instruction(m, site, listing);
            let marked = site == current;
            if i == 0 || marked {
                self.rect(X - 4, y - 4, 611, 16, if marked { SELECT } else { EDGE });
            }
            if p.breaks
                .iter()
                .any(|b| b.enabled && b.target.matches(site, None))
            {
                self.rect(X, y + 1, 7, 7, RED);
            }
            if marked {
                self.text(X + 11, y, MINT, ">");
            }
            self.text(
                X + 24,
                y,
                if marked { MINT } else { INK },
                format!("{:04X}", site.pc),
            );
            self.text(X + 80, y, MUTED, bytes);
            self.text(X + 176, y, INK, clip(&code, 20));
            self.text(X + 361, y, GOLD, format!("{cycles:>2}"));
            self.text(X + 400, y, CYAN, clip(listing.label(site), 25));
            let Some(next) = listing.following(m, site) else {
                break;
            };
            site = next;
        }
        self.text(
            X,
            543,
            FAINT,
            "S Into  D Over  F7/F8 AXIOM only    Q Back   F4 History   L Locals",
        );
    }
    fn memory(&mut self, p: &Probe, m: &Machine) {
        let page = p.memory;
        self.text(
            X,
            BODY + 4,
            CYAN,
            format!(
                "CPU {:04X}-{:04X}     /mem address     [ ] Page",
                page,
                page.wrapping_add(255)
            ),
        );
        self.text(
            X + 55,
            152,
            FAINT,
            " 0  1  2  3  4  5  6  7  8  9  A  B  C  D  E  F    ASCII",
        );
        for row in 0..16 {
            let y = 173 + row * 18;
            let first = page.wrapping_add((row * 16) as u16);
            if row % 2 == 0 {
                self.rect(X - 4, y - 4, 610, 16, INSET);
            }
            self.text(X, y, CYAN, format!("{first:04X}"));
            let mut ascii = String::new();
            for col in 0..16 {
                let addr = first.wrapping_add(col as u16);
                let v = m.peek(addr);
                ascii.push(if v.is_ascii_graphic() { v as char } else { '.' });
                let changed = addr < 0x2000
                    && p.timeline
                        .saved
                        .as_ref()
                        .is_some_and(|(_, saved)| saved.ram[usize::from(addr & 2047)] != v);
                let sp = addr == 0x100 + u16::from(m.cpu().sp);
                self.text(
                    X + 55 + 24 * col,
                    y,
                    if changed {
                        GOLD
                    } else if sp {
                        MINT
                    } else if v == 0 {
                        FAINT
                    } else {
                        INK
                    },
                    format!("{v:02X}"),
                );
            }
            self.text(X + 463, y, MUTED, ascii);
        }
        self.text(
            X,
            468,
            MUTED,
            "Zero page 0000    Stack 0100    I/O peeks leave latches unchanged",
        );
        if let Some((_, saved)) = &p.timeline.saved {
            let differences = m
                .wram()
                .iter()
                .zip(saved.ram.iter())
                .filter(|(a, b)| a != b)
                .count();
            self.text(
                X,
                490,
                GOLD,
                format!("{differences} changed bytes of 2048 RAM bytes since F2 checkpoint"),
            );
        } else {
            self.text(
                X,
                490,
                FAINT,
                "F2 Snapshot   F3 Restore   Changed RAM bytes are highlighted in gold",
            );
        }
        self.text(
            X,
            514,
            MINT,
            format!(
                "{} watches active",
                m.watchpoints().iter().filter(|w| w.enabled).count()
            ),
        );
        self.text(
            X,
            536,
            MUTED,
            m.watchpoints().last().map_or_else(
                || "W Add data watch    /clear Remove all stops".into(),
                |w| clip(&watch_text(w), 72),
            ),
        );
    }
}

fn palette(m: &Machine, slot: usize) -> [u32; 4] {
    std::array::from_fn(|i| {
        let index = if i == 0 { 0 } else { slot * 4 + i };
        Machine::palette_rgb(m.ppu_peek(0x3f00 + index as u16))
    })
}
impl Display {
    // Decode the same pair of 8-byte bitplanes as a PPU pattern fetch. For
    // sprite previews leave color zero transparent against the checkerboard.
    fn tile(
        &mut self,
        m: &Machine,
        addr: u16,
        colors: [u32; 4],
        xy: (usize, usize),
        scale: usize,
        sprite: Option<u8>,
    ) {
        let flags = sprite.unwrap_or(0);
        for row in 0..8 {
            let lo = m.ppu_peek(addr + row);
            let hi = m.ppu_peek(addr + row + 8);
            for col in 0..8 {
                let index = usize::from((lo >> col & 1) | ((hi >> col & 1) << 1));
                if index != 0 || sprite.is_none() {
                    let x = if flags & 64 != 0 { col } else { 7 - col };
                    let y = if flags & 128 != 0 { 7 - row } else { row };
                    self.rect(
                        xy.0 + x * scale,
                        xy.1 + usize::from(y) * scale,
                        scale,
                        scale,
                        colors[index],
                    );
                }
            }
        }
    }
    fn patterns(&mut self, p: &Probe, m: &Machine) {
        let colors = palette(m, p.palette);
        for table in 0..2 {
            let x = X + 30 + table * 284;
            self.text(
                x,
                BODY + 4,
                CYAN,
                format!("CHR {:04X}   256 tiles", table * 4096),
            );
            self.outline(x - 1, 145, 258, 258, EDGE);
            for i in 0..256 {
                self.tile(
                    m,
                    (table * 4096 + i * 16) as u16,
                    colors,
                    (x + (i % 16) * 16, 146 + i / 16 * 16),
                    2,
                    None,
                );
            }
        }
        self.text(
            X,
            421,
            INK,
            "PPU palette RAM  3F00-3F1F                         [ ] Select",
        );
        for slot in 0..8 {
            let x = X + (slot % 4) * 151;
            let y = 445 + (slot / 4) * 45;
            if slot == p.palette {
                self.outline(x - 4, y - 4, 148, 39, MINT);
            }
            self.text(
                x,
                y + 12,
                if slot == p.palette { MINT } else { MUTED },
                format!("{}{}", if slot < 4 { "B" } else { "S" }, slot % 4),
            );
            for i in 0..4 {
                let index = m.ppu_peek(0x3f00 + (slot * 4 + i) as u16);
                let color = Machine::palette_rgb(index);
                let tx = x + 23 + i * 29;
                self.rect(tx, y, 27, 17, color);
                self.text(tx + 5, y + 22, MUTED, format!("{index:02X}"));
            }
        }
        self.text(
            X,
            540,
            FAINT,
            "Nominal RGB preview. Tile color zero uses the backdrop.",
        );
    }
    fn map_view(&mut self, p: &Probe, m: &Machine, ppu: &Value) {
        let base = 0x2000 + (p.nametable as u16) * 0x400;
        let pattern = val(&ppu["bg_pattern"]) as u16;
        self.text(
            X,
            BODY + 4,
            CYAN,
            format!(
                "Nametable {}    {:04X}   {} mirroring   [ ] Switch",
                p.nametable,
                base,
                label(&ppu["mirroring"])
            ),
        );
        let colors: [[u32; 4]; 4] = std::array::from_fn(|i| palette(m, i));
        self.outline(X + 2, 155, 258, 242, EDGE);
        self.outline(X + 317, 155, 258, 242, EDGE);
        for y in 0..30 {
            for x in 0..32 {
                let id = m.ppu_peek(base + (y * 32 + x) as u16);
                let attr = m.ppu_peek(base + 960 + (y / 4 * 8 + x / 4) as u16);
                let slot = usize::from((attr >> ((y & 2) * 2 + (x & 2))) & 3);
                self.tile(
                    m,
                    pattern + u16::from(id) * 16,
                    colors[slot],
                    (X + 3 + x * 8, 156 + y * 8),
                    1,
                    None,
                );
                let shade = [0x79cfaa, 0x6daae4, 0xd290d2, 0xf4c471][slot];
                self.rect(
                    X + 318 + x * 8,
                    156 + y * 8,
                    8 - usize::from(x % 2 == 1),
                    8 - usize::from(y % 2 == 1),
                    shade,
                );
            }
        }
        self.text(X + 3, 407, MUTED, format!("Background table {pattern:04X}"));
        self.text(
            X + 318,
            407,
            MUTED,
            format!("Attributes {:04X}-{:04X}", base + 960, base + 1023),
        );
        self.text(
            X,
            436,
            INK,
            format!(
                "v {:04X}    t {:04X}    fine X {}    write toggle {}    mask {:02X}",
                val(&ppu["v"]),
                val(&ppu["t"]),
                val(&ppu["fine_x"]),
                on(&ppu["latch"]),
                val(&ppu["mask"])
            ),
        );
        for i in 0..4 {
            self.text(
                X,
                460 + i * 18,
                FAINT,
                format!("{:04X}", base + 960 + (i * 16) as u16),
            );
            for j in 0..16 {
                let addr = base + 960 + (i * 16 + j) as u16;
                self.text(
                    X + 60 + j * 32,
                    460 + i * 18,
                    INK,
                    format!("{:02X}", m.ppu_peek(addr)),
                );
            }
        }
        self.text(
            X,
            540,
            MUTED,
            "Palette slots   0 mint   1 blue   2 lilac   3 amber",
        );
    }
    fn oam(&mut self, p: &Probe, m: &Machine, ppu: &Value) {
        let h = if val(&ppu["sprite_height"]) == 16 {
            16
        } else {
            8
        };
        let pattern = val(&ppu["sprite_pattern"]) as usize;
        self.text(
            X,
            BODY + 4,
            CYAN,
            format!(
                "64 sprites   8x{h}   OAMADDR {:02X}    Zero hit {}   Overflow {}",
                val(&ppu["oam_addr"]),
                on(&ppu["sprite0_hit"]),
                on(&ppu["sprite_overflow"])
            ),
        );
        self.text(X, 156, FAINT, " ID     X     Y   TILE   ATTR   FLAGS");
        let base = p.sprite / 16 * 16;
        let colors: [[u32; 4]; 4] = std::array::from_fn(|i| palette(m, i + 4));
        for i in 0..64 {
            let index = (i * 4) as u8;
            let (y, id, a, x) = (
                m.oam(index),
                usize::from(m.oam(index + 1)),
                m.oam(index + 2),
                m.oam(index + 3),
            );
            let flags = format!(
                "{}{}{} S{}",
                if a & 128 != 0 { "V" } else { "-" },
                if a & 64 != 0 { "H" } else { "-" },
                if a & 32 != 0 { "B" } else { "-" },
                a & 3
            );
            if (base..base + 16).contains(&i) {
                let ty = 179 + (i - base) * 20;
                if i == p.sprite {
                    self.rect(X - 5, ty - 5, 311, 17, SELECT);
                }
                self.text(
                    X,
                    ty,
                    if i == p.sprite {
                        MINT
                    } else if y >= 239 {
                        FAINT
                    } else {
                        INK
                    },
                    format!("{i:3}   {x:3}   {y:3}    {id:02X}     {a:02X}    {flags}"),
                );
            }
            let ax = X + 335 + (i % 8) * 33;
            let ay = 161 + (i / 8) * 42;
            self.rect(
                ax,
                ay,
                30,
                40,
                if (i + i / 8) % 2 == 0 { INSET } else { EDGE },
            );
            if i == p.sprite {
                self.outline(ax, ay, 30, 40, MINT);
            }
            for j in 0..h / 8 {
                let tile_addr = if h == 16 {
                    let half = if a & 128 != 0 { 1 - j } else { j };
                    (id & 1) * 4096 + ((id & 254) + half) * 16
                } else {
                    pattern + id * 16
                };
                self.tile(
                    m,
                    tile_addr as u16,
                    colors[(a & 3) as usize],
                    (ax + 7, ay + (20 - h) + j * 16),
                    2,
                    Some(a),
                );
            }
        }
        self.text(
            X,
            512,
            MUTED,
            "[ ] Select sprite    V vertical   H horizontal   B behind background",
        );
        self.text(
            X,
            538,
            FAINT,
            "Y is the raw OAM coordinate. Top visible pixel is at Y+1.",
        );
    }
    fn audio(&mut self, p: &Probe, m: &Machine, apu: &Value) {
        let stats = m.audio_stats();
        self.text(
            X,
            BODY + 4,
            CYAN,
            format!(
                "APU    $4015 {:02X}     {} samples, mono 44.1 kHz     PCM CRC {:08x}",
                val(&apu["status"]),
                stats.samples,
                stats.pcm_crc32
            ),
        );
        self.rect(X, 150, 606, 126, INSET);
        self.rect(X, 212, 606, 1, EDGE);
        let mut previous = 212;
        let sound = m.audio();
        if !sound.is_empty() {
            for x in 0..606 {
                let y = (212.0 - sound[x * sound.len() / 606].clamp(-1.0, 1.0) * 61.0) as usize;
                self.rect(X + x, y.min(previous), 1, y.abs_diff(previous) + 1, MINT);
                previous = y;
            }
        }
        self.text(
            X,
            294,
            FAINT,
            "CHANNEL        STATUS      TIMER     LENGTH    DETAIL",
        );
        for (i, name) in ["pulse1", "pulse2", "triangle", "noise", "dmc"]
            .iter()
            .enumerate()
        {
            let c = &apu[*name];
            let active = val(&apu["status"]) & (1 << i) != 0;
            let y = 321 + i * 37;
            if i % 2 == 0 {
                self.rect(X - 3, y - 9, 608, 27, INSET);
            }
            self.text(X, y, INK, name.to_uppercase());
            self.text(
                X + 122,
                y,
                if active { MINT } else { MUTED },
                if active { "ON" } else { "OFF" },
            );
            let timer = c["real_period"]
                .as_u64()
                .unwrap_or_else(|| val(&c["timer"]["period"]));
            self.text(X + 211, y, CYAN, format!("{timer:>6}"));
            if i != 4 {
                self.text(
                    X + 293,
                    y,
                    INK,
                    format!("{:>5}", val(&c["length"]["counter"])),
                );
            }
            let detail = match i {
                0 | 1 => format!("Duty {}   Phase {}", val(&c["duty"]), val(&c["duty_cycle"])),
                2 => format!("Phase {}", val(&c["sequence"])),
                3 => format!("LFSR {:04X}", val(&c["shift"])),
                _ => format!(
                    "Addr {:04X}    Left {}",
                    val(&c["addr"]),
                    val(&c["bytes_remaining"])
                ),
            };
            self.text(X + 373, y, MUTED, detail);
        }
        self.text(
            X,
            499,
            if stats.clipped_samples > 0 { RED } else { CYAN },
            format!(
                "Before gain    Peak {:.4}     RMS {:.4}     Over range {}",
                stats.peak, stats.rms, stats.clipped_samples
            ),
        );
        self.text(
            X,
            526,
            if p.muted { GOLD } else { INK },
            format!(
                "M {}    - / +    Volume {:3}%",
                if p.muted { "Unmute" } else { "Mute  " },
                p.volume
            ),
        );
        self.rect(X + 281, 521, 320, 18, INSET);
        self.rect(
            X + 281,
            521,
            320 * usize::from(p.volume) / 100,
            18,
            if p.muted { MUTED } else { MINT },
        );
        self.text(
            X,
            548,
            FAINT,
            "Click the level bar or use /volume 0 through 100. Output only.",
        );
    }

    fn bus_view(&mut self, p: &Probe, m: &Machine) {
        let Some(cfg) = m.bus_config() else {
            self.text(X, 130, CYAN, "CPU BUS     Capture disabled");
            for (i, row) in [
                "Press / and type one of these commands, then Enter.",
                "bus                     Capture all CPU transfers",
                "bus w 2000-2007 stop    Pause after the matching instruction",
                "bus r 4016 kind=dummy_read",
                "bus pc=8000-80ff opcode=06 value=80",
                "bus + kind=oam_write stop     Append a filter, restart recording",
                "bus capacity=8192             Set decimal ring size, 1..65536",
                "bus clear                     Empty the ring and pending stop",
                "bus off                       Disable the recorder",
                "",
                "Filters use hex addresses or symbols, r/w/rw, and optional kind.",
                "opcode    operand    read    write    vector    dummy_read    dummy_write",
                "dma_halt  dma_dummy  dma_hold  oam_read  oam_write  dmc_read",
                "",
                "Stop notices report the matching cycle. CPU state is displayed",
                "after the complete instruction, including DMA and interrupt entry.",
            ]
            .iter()
            .enumerate()
            {
                self.text(
                    X,
                    160 + i * 24,
                    if i == 0 || i > 9 { MUTED } else { INK },
                    *row,
                );
            }
            return;
        };
        let stats = m.bus_events(0, 0);
        let count = stats["retained"].as_u64().unwrap_or(0) as usize;
        let offset = p
            .bus_offset
            .min(count.saturating_sub(1) / BUS_ROWS * BUS_ROWS);
        let stops = cfg.filters.iter().filter(|r| r.stop).count();
        self.text(
            X,
            130,
            CYAN,
            format!(
                "CPU BUS    {count}/{} kept    {} evicted    {} lost    {stops} stops",
                cfg.capacity, stats["dropped"], stats["lost"]
            ),
        );
        self.rect(X - 5, 151, 614, 20, INSET);
        self.text(
            X,
            157,
            MUTED,
            "        ID          CPU CYCLE     PC   OP    ADDRESS   DATA    KIND",
        );
        let rows = m
            .bus_tail(offset + BUS_ROWS)
            .rev()
            .skip(offset)
            .take(BUS_ROWS);
        for (i, e) in rows.enumerate() {
            let y = 185 + i * 21;
            let selected = p.bus_stop == Some(e.id);
            if selected || i % 2 == 0 {
                self.rect(X - 5, y - 6, 614, 20, if selected { SELECT } else { INSET });
            }
            let color = if selected {
                RED
            } else if e.access == "w" {
                GOLD
            } else if e.dmc_overlap.is_some() {
                CYAN
            } else if e.kind == "opcode" {
                MINT
            } else {
                INK
            };
            let text = format!(
                "{:>10} {:>18}   {:04X}   {:02X}    {} {:04X}     {:02X}    {}",
                e.id,
                e.cycle,
                e.pc,
                e.opcode,
                e.access,
                e.addr,
                e.value,
                transfer_label(e)
            );
            self.text(X, y, color, text);
        }
        if count == 0 {
            self.text(
                X,
                210,
                INK,
                "No matching transfers yet. I steps one instruction, Space runs.",
            );
        }
        self.text(
            X,
            512,
            MUTED,
            format!(
                "Newest first    [ older    ] newer    Page {} of {}    /bus clear",
                1 + offset / BUS_ROWS,
                count.div_ceil(BUS_ROWS).max(1)
            ),
        );
        self.text(
            X,
            537,
            MINT,
            "/bus off    /bus w 2004 stop    /bus + kind=dummy_write    /bus",
        );
    }

    fn stops(&mut self, p: &Probe, m: &Machine) {
        let all = m.watchpoints();
        let total = p.breaks.len() + all.len();
        let active = p.breaks.iter().filter(|b| b.enabled).count()
            + all.iter().filter(|w| w.enabled).count();
        let first = p.selected_stop / STOP_ROWS * STOP_ROWS;
        self.text(
            X,
            130,
            CYAN,
            format!("EXECUTION STOPS     {active} armed / {total} configured"),
        );
        self.text(
            X + 431,
            130,
            MUTED,
            format!(
                "Page {} of {}",
                first / STOP_ROWS + 1,
                total.div_ceil(STOP_ROWS).max(1)
            ),
        );
        self.rect(X - 5, 150, 614, 20, INSET);
        self.text(
            X,
            156,
            MUTED,
            "ID      STATE    MATCH                                        PRG OFFSET",
        );
        if total == 0 {
            self.big(X + 20, 209, INK, "No stops configured");
            self.text(
                X + 20,
                250,
                MUTED,
                "B toggles a breakpoint at the code cursor. W adds a data watch.",
            );
            self.text(X + 20, 293, CYAN, "/break 8000 if x == 1");
            self.text(X + 256, 293, INK, "Stop before the opcode fetch");
            self.text(X + 20, 322, CYAN, "/watch w 2000-2007");
            self.text(X + 256, 322, INK, "Stop after writing a PPU register");
            self.text(X + 20, 351, CYAN, "/watch rw 51 if a > 0");
            self.text(X + 256, 351, INK, "Read or write with a condition");
        }
        for row in 0..STOP_ROWS {
            let index = first + row;
            let Some((id, enabled, text)) = p.stop_record(m, index) else {
                break;
            };
            let y = 184 + row * 21;
            if index == p.selected_stop {
                self.rect(X - 4, y - 5, 612, 19, SELECT);
                self.rect(X - 4, y - 5, 3, 19, MINT);
            } else if row % 2 == 1 {
                self.rect(X - 4, y - 5, 612, 19, INSET);
            }
            self.text(X + 6, y, CYAN, id);
            self.text(
                X + 64,
                y,
                if enabled { MINT } else { FAINT },
                if enabled { "ON" } else { "OFF" },
            );
            self.text(
                X + 136,
                y,
                if enabled { INK } else { MUTED },
                clip(&text, 44),
            );
            if let Some(b) = p.breaks.get(index) {
                self.text(X + 496, y, GOLD, b.target.offset_text());
            }
        }
        self.rect(X, 468, 604, 1, EDGE);
        self.text(
            X,
            485,
            MINT,
            "[ ] Select    E Edit    T On/off    Delete Remove    /clear Remove all",
        );
        self.text(
            X,
            510,
            MUTED,
            "/edit B1 break 8000 if a == 2    /disable W1    /enable B1",
        );
        self.text(
            X,
            534,
            MUTED,
            "IDs follow list order. Editing a stop preserves its enabled state.",
        );
    }

    fn diff(&mut self, p: &mut Probe, m: &Machine) {
        self.text(X, 130, CYAN, "SNAPSHOT COMPARISON");
        let Some((_, saved)) = &p.timeline.saved else {
            self.big(X + 20, 206, INK, "Capture a reference with F2");
            self.text(
                X + 20,
                252,
                MUTED,
                "Advance the game, pause, then return here with 0 to see changes.",
            );
            self.text(
                X + 20,
                282,
                MUTED,
                "Compare registers and inputs alongside RAM, OAM, palettes,",
            );
            self.text(
                X + 20,
                303,
                MUTED,
                "nametables, pattern tables and physical cartridge RAM.",
            );
            self.text(
                X + 20,
                356,
                MINT,
                "F2  Capture      F3  Restore      [ ]  Page results",
            );
            return;
        };
        let Ok(mut d) = m.diff_snapshot(saved, p.diff_offset, DIFF_ROWS) else {
            self.text(
                X,
                190,
                RED,
                "Snapshot hardware profile changed. Press F2 to capture again.",
            );
            return;
        };
        let total = val(&d["total"]) as usize;
        if p.diff_offset >= total && p.diff_offset != 0 {
            p.diff_offset = total.saturating_sub(1) / DIFF_ROWS * DIFF_ROWS;
            if let Ok(last) = m.diff_snapshot(saved, p.diff_offset, DIFF_ROWS) {
                d = last;
            }
        }
        self.text(
            X + 288,
            130,
            MUTED,
            format!("Frame {}  ->  {}", saved.cpu.frame, m.cpu().frame),
        );
        self.text(
            X,
            154,
            FAINT,
            "           PC      A     X     Y     SP    P       P1  P2     CYCLES",
        );
        for (row, (name, cpu, pads)) in
            [("Saved", saved.cpu, saved.pads), ("Now", m.cpu(), m.pads())]
                .into_iter()
                .enumerate()
        {
            let y = 176 + row * 20;
            self.text(X, y, if row == 0 { MUTED } else { MINT }, name);
            let old = saved.cpu;
            for (pos, col, value, prev) in [
                (11, 4, cpu.pc, old.pc),
                (19, 2, cpu.a.into(), old.a.into()),
                (25, 2, cpu.x.into(), old.x.into()),
                (31, 2, cpu.y.into(), old.y.into()),
                (37, 2, cpu.sp.into(), old.sp.into()),
                (43, 2, cpu.p.into(), old.p.into()),
                (51, 2, pads[0].into(), saved.pads[0].into()),
                (55, 2, pads[1].into(), saved.pads[1].into()),
            ] {
                self.text(
                    X + pos * 8,
                    y,
                    if value == prev { INK } else { GOLD },
                    format!("{value:0col$X}"),
                );
            }
            self.text(X + 62 * 8, y, INK, format!("{}", cpu.cycles));
        }
        self.rect(X - 4, 218, 612, 41, INSET);
        let counts = &d["counts"];
        self.text(
            X + 4,
            225,
            CYAN,
            format!(
                "{} changes  RAM {}  OAM {}  Palette {}  NT {}  Patterns {}",
                total,
                counts["ram"],
                counts["oam"],
                counts["palette"],
                counts["nametable"],
                counts["pattern"]
            ),
        );
        self.text(
            X + 4,
            244,
            MUTED,
            format!(
                "PRG-RAM {}  CHR-RAM {}  Mapper {}  PPU {}  Page {}/{}",
                val(&counts["prg_ram"]),
                val(&counts["chr_ram"]),
                if d["mapper_changed"] == true {
                    "changed"
                } else {
                    "same"
                },
                if d["ppu_changed"] == true {
                    "changed"
                } else {
                    "same"
                },
                p.diff_offset / DIFF_ROWS + 1,
                total.div_ceil(DIFF_ROWS).max(1)
            ),
        );
        self.text(
            X,
            275,
            MUTED,
            "AREA             ADDRESS    OLD     NEW      CHANGED BITS       XOR",
        );
        if let Some(rows) = d["changes"].as_array() {
            for (i, change) in rows.iter().enumerate() {
                let y = 298 + i * 21;
                let old = val(&change["before"]);
                let new = val(&change["after"]);
                let xor = old ^ new;
                if i % 2 == 0 {
                    self.rect(X - 4, y - 5, 612, 18, INSET);
                }
                self.text(X, y, CYAN, label(&change["kind"]).to_uppercase());
                self.text(X + 136, y, INK, format!("{:04X}", val(&change["addr"])));
                self.text(X + 224, y, MUTED, format!("{old:02X}"));
                self.text(X + 288, y, GOLD, format!("{new:02X}"));
                for bit in 0..8 {
                    self.rect(
                        X + 360 + bit * 12,
                        y,
                        9,
                        9,
                        if xor & (128 >> bit) == 0 { EDGE } else { MINT },
                    );
                }
                self.text(X + 504, y, MINT, format!("{xor:02X}"));
            }
        }
        if total == 0 {
            self.text(X, 313, MUTED, "No bytes changed since F2.");
        }
        self.text(
            X,
            520,
            MINT,
            "[ ] Page     F2 Replace reference     F3 Restore reference",
        );
        self.text(
            X,
            541,
            MUTED,
            "PPU uses active banks. PRG_RAM and CHR_RAM use physical byte offsets.",
        );
    }

    fn cart(&mut self, info: &Value) {
        let state = &info["mapping"];
        let r = &state["registers"];
        let ppu = &info["ppu"];
        self.text(X, 130, CYAN, clip(label(&info["board"]), 52));
        self.text(
            X + 407,
            130,
            MUTED,
            format!("CRC32  {}", label(&info["rom_crc32"])),
        );
        self.text(
            X,
            155,
            INK,
            format!(
                "PRG {} KiB    CHR {} KiB    RAM {}    Battery {}",
                val(&info["prg_bytes"]) / 1024,
                val(&info["chr_bytes"]) / 1024,
                cart_ram_label(info),
                on(&info["battery"])
            ),
        );
        for (row, (name, banks, base, stride, n)) in [
            ("PRG 8K", &state["prg_8k"], 0x8000, 8192, 4),
            ("CHR 1K", &state["chr_1k"], 0, 1024, 8),
            ("NT  1K", &state["nametable_1k"], 0x2000, 1024, 4),
        ]
        .into_iter()
        .enumerate()
        {
            let y = 181 + row * 55;
            self.text(X, y + 16, CYAN, name);
            for i in 0..n {
                let w = 536 / n;
                let x = X + 68 + w * i;
                self.rect(x, y, w - 4, 45, INSET);
                self.text(x + 8, y + 7, MUTED, format!("{:04X}", base + i * stride));
                self.text(
                    x + 8,
                    y + 27,
                    MINT,
                    banks[i].as_u64().map_or("--".into(), |b| format!("#{b}")),
                );
            }
        }
        self.text(
            X,
            355,
            INK,
            format!(
                "NT {}   CHR {}   $6000 {}   IRQ {}",
                label(&state["mirroring"]),
                if state["chr_writable"] == true {
                    "RAM"
                } else {
                    "ROM"
                },
                if r.get("mmc6_ram").is_some()
                    || r["ram_model"] == "absent"
                    || r["kind"] == "sl5020b"
                {
                    "open bus"
                } else if state["ram_writable"] == true {
                    "RW"
                } else {
                    "RO / unmapped"
                },
                on(&state["irq_pending"])
            ),
        );
        self.rect(X, 378, 604, 1, EDGE);
        let lines = match label(&r["kind"]) {
            "mmc5" => mapper5_lines(r),
            "vrc4a" => vrc4a_lines(r),
            "mmc3" | "sl5020b" => [
                mapper4_summary(info),
                (0..8)
                    .map(|i| format!("R{i} {:02X}  ", val(&r["banks"][i])))
                    .collect(),
                format!(
                    "IRQ {}   Latch {:02X}   Counter {:02X}   Reload {}   Pending {}",
                    on(&r["irq_enabled"]),
                    val(&r["irq_latch"]),
                    val(&r["irq_counter"]),
                    on(&r["irq_reload"]),
                    on(&r["irq_pending"])
                ),
            ],
            "mmc1" => [
                mapper1_summary(r),
                format!(
                    "PRG {:02X}   CHR0 {:02X}   CHR1 {:02X}   $E000.4 {}",
                    val(&r["prg"]),
                    val(&r["chr0"]),
                    val(&r["chr1"]),
                    on(&r["ram_disabled"])
                ),
                format!(
                    "Serial writes {} / 5    Shift register {:02X}",
                    val(&r["bits"]),
                    val(&r["shift"])
                ),
            ],
            "uxrom" | "axrom" | "cnrom" => {
                let reg = if r["kind"] == "cnrom" { "chr" } else { "prg" };
                let profile = match label(&r["conflict_profile"]) {
                    "and" => "Bus conflicts enabled. Mapper latches CPU data AND mapped PRG.",
                    "none" => "Bus conflicts disabled by header. Mapper latches CPU data.",
                    "unspecified" => {
                        "Unspecified bus wiring. Assuming no conflicts for legacy ROMs."
                    }
                    _ => "Unrecognized submapper. Assuming no conflicts.",
                };
                [
                    format!(
                        "{}    Submapper {}    {} register {:02X}",
                        label(&r["kind"]).to_uppercase(),
                        val(&r["submapper"]),
                        reg.to_uppercase(),
                        val(&r[reg])
                    ),
                    profile.into(),
                    if r["bus_conflicts"] == true {
                        "V Bus shows WR&ROM>result. OLD marks an RMW dummy write.".into()
                    } else {
                        String::new()
                    },
                ]
            }
            "nrom" => [
                "NROM    Fixed cartridge mapping".into(),
                String::new(),
                String::new(),
            ],
            _ => [
                "No register decoder for this board".into(),
                String::new(),
                String::new(),
            ],
        };
        for (i, line) in lines.iter().enumerate() {
            self.text(
                X,
                398 + 24 * i,
                if i == 0 { MINT } else { INK },
                clip(line, 74),
            );
        }
        self.rect(X, 475, 604, 1, EDGE);
        self.text(
            X,
            493,
            CYAN,
            format!(
                "PPU   v {:04X}   t {:04X}   fine X {}   latch {}   mask {:02X}",
                val(&ppu["v"]),
                val(&ppu["t"]),
                val(&ppu["fine_x"]),
                on(&ppu["latch"]),
                val(&ppu["mask"])
            ),
        );
        self.text(
            X,
            523,
            MUTED,
            format!(
                "Sprite zero {}   Sprite overflow {}   VRAM banks are shown in decimal",
                on(&ppu["sprite0_hit"]),
                on(&ppu["sprite_overflow"])
            ),
        );
        if let Some((color, description)) = cart_footer(info) {
            self.text(X, 548, color, clip(&description, 74));
        }
    }

    fn help(&mut self) {
        let rows = [
            (
                "P1",
                "Arrows D-pad    X A    Z B    Shift Select    Enter Start",
            ),
            (
                "P2",
                "Keypad 8/2/4/6 D-pad   3 A   1 B   7 Select   9 Start",
            ),
            ("", "Tab Game / Probe    Space Pause    M Mute    Esc Close"),
            (
                "PROBE",
                "I Op   S Into   D Over   F7/F8 AXIOM   O Call over   U Out",
            ),
            (
                "",
                "F Frame   N Line   Backspace Back   Q Source back   H Frame back",
            ),
            (
                "",
                "[ ] Move  B Stop  L Locals  K Stack  F4 History  F6 Source",
            ),
            (
                "",
                "G Cursor    R Record    P Replay    Y Resume recorded input",
            ),
            (
                "",
                "F2 Capture   F3 Restore   9 Stops   0 Diff   C Cart   V Bus",
            ),
            (
                "COMMANDS",
                "Press / to type. Addresses are hex or symbol names.",
            ),
            ("", "Counts are decimal. Enter applies and Esc cancels."),
            (
                "",
                "break main.ax:9 if @score == 2   Conditional source stop",
            ),
            (
                "",
                "watch w 2000-2007          Watch reads (r), writes (w), rw",
            ),
            (
                "",
                "watch rw 51 if x > 0       Stop after matching instruction",
            ),
            (
                "",
                "clear                      Clear logical stops. /bus off",
            ),
            (
                "",
                "goto main   until E210     Move cursor or run to address",
            ),
            ("", "mem 100   eval mem[1]   calls 2   back call 0   out 1"),
            (
                "",
                "cycles 400  scan 241       Advance at instruction boundaries",
            ),
            ("", "frame 60   J NMI list   back nmi 0   profile Reset"),
            (
                "",
                "reset    Power cycle      soft-reset    Keep console RAM",
            ),
        ];
        for (i, (title, line)) in rows.iter().enumerate() {
            let y = BODY + 9 + i * 23;
            if !title.is_empty() {
                self.rect(X - 5, y - 7, 614, 21, INSET);
            }
            self.text(X, y, MINT, *title);
            self.text(
                X + 87,
                y,
                if !title.is_empty() { INK } else { MUTED },
                *line,
            );
        }
    }
}

#[cfg(windows)]
mod speaker {
    use cpal::{
        SampleFormat,
        traits::{DeviceTrait, HostTrait, StreamTrait},
    };
    use std::{
        collections::VecDeque,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    const RATE: usize = forge_emulator::SAMPLE_RATE as usize;
    const LIMIT: usize = RATE / 10;
    const PREROLL: usize = RATE / 40;
    pub(super) struct Queue {
        samples: VecDeque<f32>,
        primed: bool,
        phase: f64,
        gain: f32,
    }
    impl Default for Queue {
        fn default() -> Self {
            Self {
                samples: VecDeque::with_capacity(LIMIT),
                primed: false,
                phase: 0.0,
                gain: 1.0,
            }
        }
    }
    impl Queue {
        pub(super) fn clear(&mut self) {
            self.samples.clear();
            self.phase = 0.0;
            self.primed = false;
        }
        pub(super) fn set_volume(&mut self, percent: u8) {
            self.gain = f32::from(percent.min(100)) / 100.0;
        }
        pub(super) fn push(&mut self, data: &[f32]) {
            let data = &data[data.len().saturating_sub(LIMIT)..];
            let excess = (self.samples.len() + data.len()).saturating_sub(LIMIT);
            self.samples.drain(..excess);
            self.samples.extend(data.iter().copied());
        }
        pub(super) fn render<T: cpal::SizedSample + cpal::FromSample<f32>>(
            &mut self,
            out: &mut [T],
            channels: usize,
            rate: f64,
        ) {
            // The UI supplies one block on each video frame, rounded up to
            // a 120 Hz poll. Leave enough lead for the next late poll.
            if !self.primed {
                let block = ((out.len() / channels) as f64 * rate).ceil() as usize;
                let needed = block
                    .saturating_add(RATE.div_ceil(120) + 1)
                    .clamp(PREROLL, LIMIT);
                if self.samples.len() < needed {
                    out.fill(T::from_sample(0.0));
                    return;
                }
                self.primed = true;
            }
            for frame in out.chunks_mut(channels) {
                frame.fill(T::from_sample(self.next(rate)));
            }
        }
        pub(super) fn next(&mut self, rate: f64) -> f32 {
            if self.samples.len() < 2 {
                if self.primed {
                    // Drop the lone interpolation endpoint on starvation.
                    // Do not blend stale data into the resumed stream.
                    self.clear();
                }
                return 0.0;
            }
            let a = self.samples[0];
            let out = a + (self.samples[1] - a) * self.phase as f32;
            self.phase += rate;
            while self.phase >= 1.0 {
                self.samples.pop_front();
                self.phase -= 1.0;
            }
            (out * self.gain).clamp(-1.0, 1.0)
        }
    }
    pub(super) struct Speaker {
        _stream: cpal::Stream,
        pending: Arc<Mutex<Queue>>,
        alive: Arc<AtomicBool>,
    }
    fn stream<T: cpal::SizedSample + cpal::FromSample<f32>>(
        dev: &cpal::Device,
        config: &cpal::StreamConfig,
        pending: Arc<Mutex<Queue>>,
        alive: Arc<AtomicBool>,
    ) -> Option<cpal::Stream> {
        let channels = usize::from(config.channels);
        let ratio = forge_emulator::SAMPLE_RATE as f64 / f64::from(config.sample_rate.0);
        if channels == 0 || !ratio.is_finite() {
            return None;
        }
        dev.build_output_stream(
            config,
            move |out: &mut [T], _| {
                let Ok(mut queue) = pending.try_lock() else {
                    out.fill(T::from_sample(0.0));
                    return;
                };
                queue.render(out, channels, ratio);
            },
            move |_| alive.store(false, Ordering::Relaxed),
            None,
        )
        .ok()
    }

    impl Speaker {
        pub(super) fn open() -> Option<Self> {
            let device = cpal::default_host().default_output_device()?;
            let output = device.default_output_config().ok()?;
            let config = output.config();
            let pending = Arc::new(Mutex::new(Queue::default()));
            let alive = Arc::new(AtomicBool::new(true));
            let stream = match output.sample_format() {
                SampleFormat::F32 => {
                    stream::<f32>(&device, &config, pending.clone(), alive.clone())
                }
                SampleFormat::I16 => {
                    stream::<i16>(&device, &config, pending.clone(), alive.clone())
                }
                SampleFormat::U16 => {
                    stream::<u16>(&device, &config, pending.clone(), alive.clone())
                }
                _ => None,
            }?;
            stream.play().ok()?;
            Some(Self {
                _stream: stream,
                pending,
                alive,
            })
        }
        pub(super) fn submit(&self, frame: Option<&[f32]>, volume: u8) -> bool {
            if let Ok(mut queue) = self.pending.lock() {
                queue.set_volume(volume);
                if let Some(samples) = frame {
                    queue.push(samples)
                } else {
                    queue.clear();
                }
            }
            self.alive.load(Ordering::Relaxed)
        }
    }
}

struct Typed(Rc<RefCell<String>>);
impl InputCallback for Typed {
    fn add_char(&mut self, value: u32) {
        if let Some(ch) = char::from_u32(value)
            && (' '..='~').contains(&ch)
        {
            let mut buffer = self.0.borrow_mut();
            if buffer.len() < 256 {
                buffer.push(ch);
            }
        }
    }
}

// Keep each port in NES serial order. Use keypad scan codes so the
// second D-pad never shares the normal arrow keys or Probe pane shortcuts.
fn keyboard_pads(held: impl Fn(Key) -> bool) -> [u8; 2] {
    let keys = [
        [
            Key::X,
            Key::Z,
            Key::RightShift,
            Key::Enter,
            Key::Up,
            Key::Down,
            Key::Left,
            Key::Right,
        ],
        [
            Key::NumPad3,
            Key::NumPad1,
            Key::NumPad7,
            Key::NumPad9,
            Key::NumPad8,
            Key::NumPad2,
            Key::NumPad4,
            Key::NumPad6,
        ],
    ];
    let mut pads = keys.map(|port| {
        let mut buttons = 0;
        for (i, key) in port.into_iter().enumerate() {
            if held(key) {
                buttons |= 1 << i;
            }
        }
        for pair in [0x30, 0xc0] {
            if buttons & pair == pair {
                buttons &= !pair;
            }
        }
        buttons
    });
    if held(Key::LeftShift) {
        pads[0] |= 4;
    }
    pads
}

fn mouse_xy(w: &Window) -> Option<(usize, usize)> {
    let (x, y) = w.get_unscaled_mouse_pos(MouseMode::Discard)?;
    let (width, height) = w.get_size();
    let scale = (width as f32 / WIDTH as f32).min(height as f32 / HEIGHT as f32);
    if scale <= 0.0 {
        return None;
    }
    let x = (x - (width as f32 - WIDTH as f32 * scale) / 2.0) / scale;
    let y = (y - (height as f32 - HEIGHT as f32 * scale) / 2.0) / scale;
    (x >= 0.0 && y >= 0.0 && x < WIDTH as f32 && y < HEIGHT as f32)
        .then_some((x as usize, y as usize))
}

impl Probe {
    fn handle_click(&mut self, m: &mut Machine, x: usize, y: usize) -> Result<(), String> {
        if (1034..1120).contains(&x) && (8..34).contains(&y) {
            self.action(m, Key::M)?;
        } else if self.page == 6 && (X + 281..=X + 601).contains(&x) && (517..543).contains(&y) {
            self.set_volume((((x - X - 281) * 100 + 160) / 320) as u8);
        } else if (49..73).contains(&y) && x >= 16 {
            if let Some((_, key)) = TOOLBAR.get((x - 16) / 117) {
                self.action(m, *key)?;
            }
        } else if (HEADER..HEADER + 31).contains(&y) && (RX..RX + RWIDTH).contains(&x) {
            self.select_pane((x - RX) * TABS.len() / RWIDTH);
        } else if (X..X + 604).contains(&x) && (579..601).contains(&y) {
            self.history_table(0);
        } else if self.page == HISTORY_PAGE && (X..X + 610).contains(&x) && (BODY..END).contains(&y)
        {
            self.history_click(m, x, y)?;
        } else if (X..X + 604).contains(&x) && (601..622).contains(&y) {
            self.call_table(m, 0)?;
        } else if self.page == SOURCE_PAGE && (X..X + 610).contains(&x) {
            self.browser_click(m, x, y)?;
        } else if self.page == STACK_PAGE && (X..X + 604).contains(&x) {
            self.click_call(m, x, y)?;
        } else if self.page == 5 && (X..X + 604).contains(&x) {
            self.timing_click(x, y)?;
        } else if self.page == 8
            && (X..X + 604).contains(&x)
            && (179..179 + STOP_ROWS * 21).contains(&y)
        {
            let total = self.breaks.len() + m.watchpoints().len();
            let row = (y - 179) / 21;
            let index = self.selected_stop / STOP_ROWS * STOP_ROWS + row;
            if index < total {
                self.selected_stop = index;
                if x < X + 105 {
                    self.action(m, Key::T)?;
                }
            }
        } else if self.page == 0 && (X..X + 610).contains(&x) {
            if self.locals.is_some() {
                return self.click_local(m, x, y);
            }
            if (BODY..BODY + 18).contains(&y) && x >= X + 529 && !self.listing.files.is_empty() {
                return self.browse(m, "");
            }
            let at = self.cursor(m);
            let has_source = self.listing.code.get(&at).is_some_and(|line| {
                self.listing
                    .source
                    .get(&line.file)
                    .is_some_and(|lines| !lines.is_empty())
            });
            if has_source && (BODY + 22..BODY + 22 + 6 * 17).contains(&y) {
                return self.click_source(m, at, (y - BODY - 22) / 17, x < X + 51);
            }
            let first = BODY + if has_source { 137 } else { 50 } + 20;
            if (first..535).contains(&y) {
                let mut site = at;
                for _ in 0..(y - first) / 17 {
                    let Some(next) = self.listing.following(m, site) else {
                        return Ok(());
                    };
                    site = next;
                }
                self.cursor = Some(site);
                if x < X + 24 {
                    self.action(m, Key::B)?;
                }
            }
        } else if self.page == 4 && (X + 335..X + 599).contains(&x) && (161..497).contains(&y) {
            self.sprite = (x - X - 335) / 33 + 8 * ((y - 161) / 42);
        } else if self.page == 2 && (X..X + 604).contains(&x) && (445..535).contains(&y) {
            self.palette = (x - X) / 151 + 4 * ((y - 445) / 45);
        }
        Ok(())
    }
}

fn render_game(output: &mut [u32], m: &mut Machine, paused: bool) {
    for (dst, pixel) in output.iter_mut().zip(m.rgba().as_chunks::<4>().0) {
        *dst = u32::from_be_bytes([0, pixel[0], pixel[1], pixel[2]]);
    }
    if paused {
        for row in output.as_chunks_mut::<256>().0.iter_mut().take(17) {
            row.fill(BACK);
        }
        for (i, ch) in "PAUSED    Space Run   Tab Probe".chars().enumerate() {
            if let Some(glyph) = BASIC_FONTS.get(ch) {
                for (y, mask) in glyph.into_iter().enumerate() {
                    for x in 0..8 {
                        if mask & (1 << x) != 0 {
                            output[(y + 5) * 256 + 4 + i * 8 + x] = MINT;
                        }
                    }
                }
            }
        }
    }
}

/// Opens the interactive console. Cartridge I/O and save RAM persistence
/// remain the caller's responsibility. The host audio device is optional.
pub fn show(m: &mut Machine, debug: bool, map: &Value) -> Result<(), String> {
    let mut p = Probe::new(debug, map);
    let (width, height) = if debug { (WIDTH, HEIGHT) } else { (768, 720) };
    let mut window = Window::new(
        "FORGE6502  |  Probe    -    Tab view    F1 help    Esc close",
        width,
        height,
        WindowOptions {
            resize: true,
            scale_mode: ScaleMode::AspectRatioStretch,
            ..WindowOptions::default()
        },
    )
    .map_err(|e| format!("Cannot open Probe window: {e}"))?;
    let typed = Rc::new(RefCell::new(String::new()));
    window.set_input_callback(Box::new(Typed(typed.clone())));
    let info = m.info();
    let fps = match label(&info["region"]) {
        // 341 dots per scanline, 312 scanlines, five master clocks per dot.
        "pal" | "dendy" => 26_601_712.5 / (341.0 * 312.0 * 5.0),
        _ => 60.0988,
    };
    let interval = Duration::from_secs_f64(1.0 / fps);
    let mut next_frame = Instant::now();
    window.set_target_fps(120);
    let mut display = Display::new();
    let mut game = vec![0; 256 * 240];
    let mut mouse_down = false;
    #[cfg(windows)]
    let speaker = if cfg!(test) {
        None // Native window tests must never open a playback stream.
    } else {
        speaker::Speaker::open()
    };
    let mut dirty = true;
    while window.is_open() {
        let keys = window.get_keys_pressed(KeyRepeat::No);
        let chars = typed.take();
        let pressed = |key| keys.contains(&key);
        let down = window.get_mouse_down(MouseButton::Left);
        let wheel = window.get_scroll_wheel().map_or(0.0, |(_, y)| y);
        let active = window.is_active();
        let mut input = [0; 2];
        dirty |= !keys.is_empty() || !chars.is_empty() || down != mouse_down || wheel != 0.0;
        if let Some(buffer) = &mut p.command {
            if pressed(Key::Escape) {
                p.command = None;
                p.notice = "Command canceled".into();
            } else if pressed(Key::Enter) || pressed(Key::NumPadEnter) {
                let command = p.command.take().unwrap();
                if let Err(e) = p.execute(m, command.trim()) {
                    p.pause(e);
                }
            } else {
                let before = p.caret;
                let count = buffer.len();
                let held = |k| window.is_key_pressed(k, KeyRepeat::Yes);
                if held(Key::Left) {
                    p.caret = p.caret.saturating_sub(1);
                }
                if held(Key::Right) {
                    p.caret = (p.caret + 1).min(buffer.len());
                }
                if pressed(Key::Home) {
                    p.caret = 0;
                }
                if pressed(Key::End) {
                    p.caret = buffer.len();
                }
                if held(Key::Backspace) && p.caret > 0 {
                    p.caret -= 1;
                    buffer.remove(p.caret);
                }
                if held(Key::Delete) && p.caret < buffer.len() {
                    buffer.remove(p.caret);
                }
                for ch in chars.chars().take(192usize.saturating_sub(buffer.len())) {
                    buffer.insert(p.caret, ch);
                    p.caret += 1;
                }
                dirty |= before != p.caret || count != buffer.len();
            }
        } else if active {
            if pressed(Key::Escape) {
                break;
            }
            for key in keys.iter().copied() {
                if let Err(e) = p.action(m, key) {
                    p.pause(e);
                }
            }
            if p.debug {
                if down
                    && !mouse_down
                    && let Some((x, y)) = mouse_xy(&window)
                    && let Err(e) = p.handle_click(m, x, y)
                {
                    p.pause(e);
                }
                if wheel != 0.0 {
                    p.navigate(m, if wheel > 0.0 { -1 } else { 1 });
                }
            }
            if p.command.is_none() {
                input = keyboard_pads(|key| window.is_key_down(key));
            }
        }
        mouse_down = down;
        let now = Instant::now();
        let playback = matches!(p.goal, Goal::Play | Goal::Replay);
        let mut updated = false;
        if p.goal != Goal::Paused && (!playback || now >= next_frame) {
            dirty = true;
            let frame = m.cpu().frame;
            if let Err(err) = p.advance(m, input) {
                p.debug = true;
                p.pause(err);
            }
            updated = m.cpu().frame != frame;
            if playback {
                next_frame += interval;
                if now.saturating_duration_since(next_frame) > interval * 2 {
                    next_frame = now + interval;
                }
            }
        } else if !playback {
            next_frame = now;
        }
        #[cfg(windows)]
        if let Some(s) = &speaker {
            if !playback || p.muted || p.volume == 0 || p.goal == Goal::Paused {
                p.audio_ok = s.submit(None, p.volume);
            } else if updated {
                p.audio_ok = s.submit(Some(m.audio()), p.volume);
            }
        }
        #[cfg(not(windows))]
        let _ = updated;
        if dirty {
            let result = if p.debug {
                display.paint(&mut p, m);
                window.update_with_buffer(&display.data, WIDTH, HEIGHT)
            } else {
                render_game(&mut game, m, p.goal == Goal::Paused);
                window.update_with_buffer(&game, 256, 240)
            };
            result.map_err(|e| format!("Probe display error: {e}"))?;
            dirty = false;
        } else {
            window.update();
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;

    #[test]
    fn cart_pane_identifies_ram_bank_and_chip_enable_on_mmc1() {
        for (size, expected) in [
            (0, "RAM absent"),
            (7, "RAM fixed"),
            (0x77, "SOROM RAM bank 1"),
            (0x90, "SXROM RAM bank 3"),
        ] {
            let mut rom = vec![0; 16 + 32768];
            rom[..5].copy_from_slice(b"NES\x1a\x02");
            rom[6..12].copy_from_slice(&[if size >= 0x10 { 0x12 } else { 0x10 }, 8, 0, 0, size, 7]);
            rom[16 + 32764..16 + 32766].copy_from_slice(&[0, 0xe1]);
            let mut index = 16 + 0x6100;
            for (page, bits) in [(0xa0, 12), (0xe0, 16)] {
                for bit in 0..5 {
                    rom[index..index + 5].copy_from_slice(&[
                        0xa9,
                        (bits >> bit) & 1,
                        0x8d,
                        0,
                        page,
                    ]);
                    index += 5;
                }
            }
            let mut m = Machine::new(&rom).unwrap();
            assert!(m.run_to_pc(0xe119, 64).unwrap());
            let summary = mapper1_summary(&m.mapper_info()["registers"]);
            assert!(summary.ends_with(expected), "{summary}");
            assert!(summary.len() <= 74);
            assert!(m.run_to_pc(0xe132, 64).unwrap());
            let off = mapper1_summary(&m.mapper_info()["registers"]);
            assert!(
                off.ends_with(if size == 0 { "RAM absent" } else { "RAM off" }),
                "{off}"
            );
        }
    }

    #[test]
    fn cart_panel_exposes_independent_outer_latches() {
        let mut rom = vec![0; 16 + 1024 * 1024];
        rom[..8].copy_from_slice(b"NES\x1a\x20\x40\xc1\x08");
        let start = 16 + 512 * 1024 - 8192;
        let program = [
            0xa9, 0x10, 0x8d, 0x32, 0x41, // high pattern table only
            0xa9, 0x80, 0x8d, 0x00, 0x80, // invert inner layout, leave A18 alone
            0xa9, 0xfe, 0x8d, 0x01, 0x80, // R0 selects 510/511
        ];
        rom[start..start + program.len()].copy_from_slice(&program);
        rom[start + 8188..start + 8190].copy_from_slice(&[0, 0xe0]);
        let mut machine = Machine::new(&rom).unwrap();
        assert!(
            machine
                .run_to_pc(0xe000 + program.len() as u16, 128)
                .unwrap()
        );
        let info = machine.info();
        let (color, footer) = cart_footer(&info).unwrap();
        let text = mapper4_summary(&info);
        assert_eq!(info["mapping"]["chr_1k"][5], 511);
        assert_eq!(color, GOLD);
        assert!(footer.starts_with("012:0 MMC3A"));
        assert!(footer.contains("$0000=0 $1000=1"));
        assert!(text.contains("SL-5020B  $4132=$10"));
        assert!(footer.len() <= 74 && text.len() <= 74);
    }

    #[test]
    fn cart_panel_preserves_all_nine_bits_of_vrc4a() {
        let mut rom = vec![0; 16 + 256 * 1024 + 512 * 1024];
        rom[..9].copy_from_slice(b"NES\x1a\x10\x40\x51\x18\x10");
        let start = 16 + 256 * 1024 - 8192;
        let program = [
            0xa9, 15, 0x8d, 0x00, 0xb0, 0x8d, 0x04, 0xb0, 0x8d, 0x02, 0xb0, 0xa9, 31, 0x8d, 0x06,
            0xb0,
        ];
        rom[start..start + program.len()].copy_from_slice(&program);
        rom[start + 8188..start + 8190].copy_from_slice(&[0, 0xe0]);
        let mut m = Machine::new(&rom).unwrap();
        assert!(m.run_to_pc(0xe000 + program.len() as u16, 128).unwrap());
        let info = m.info();
        let lines = vrc4a_lines(&info["mapping"]["registers"]);
        assert!(lines[0].contains("021:1"));
        assert!(lines[1].contains("$0FF $1FF"));
        assert!(lines.iter().all(|s| s.len() <= 74));
        assert_eq!(info["mapping"]["chr_1k"][1], 511);
    }

    #[test]
    fn cart_panel_shows_latched_upper_chr_after_clearing_the_high_selector() {
        let mut rom = vec![0; 16 + 1024 * 1024];
        rom[..8].copy_from_slice(b"NES\x1a\x20\x40\x50\x08");
        let start = 16 + 512 * 1024 - 8192;
        let program = [
            0xa9, 3, 0x8d, 0x01, 0x51, // one KiB CHR mode
            0xa9, 1, 0x8d, 0x30, 0x51, 0xa9, 255, 0x8d, 0x20, 0x51, // 511
            0xa9, 0, 0x8d, 0x30, 0x51, // affects future writes
            0xa9, 255, 0x8d, 0x21, 0x51, // 255
        ];
        rom[start..start + program.len()].copy_from_slice(&program);
        rom[start + 8188..start + 8190].copy_from_slice(&[0, 0xe0]);
        let mut m = Machine::new(&rom).unwrap();
        assert!(m.run_to_pc(0xe000 + program.len() as u16, 128).unwrap());
        let info = m.info();
        let lines = mapper5_lines(&info["mapping"]["registers"]);
        assert!(lines[0].contains("$5130 0"));
        assert!(lines[1].contains("1FF 0FF"));
        assert!(lines.iter().all(|s| s.len() <= 74));
        assert_eq!(info["mapping"]["chr_1k"][0], 511);
        Display::new().cart(&info);
    }

    #[test]
    fn cart_pane_marks_profile_overrides_fallbacks_and_dual_batteries() {
        for (sub, text, color) in [
            (0, "$A001 80", CYAN),
            (1, "MMC6", RED),
            (2, "fixed NT", GOLD),
            (3, "MC-ACC", RED),
            (4, "IRQ override BC", GOLD),
            (5, "T9552", RED),
            (15, "unknown", RED),
        ] {
            let mut rom = vec![0; 16 + 32768];
            rom[..8].copy_from_slice(b"NES\x1a\x02\x00\x42\x08");
            rom[8] = sub << 4;
            rom[10] = 0xe0;
            rom[11] = 0xe0;
            let mut m = Machine::new(&rom).unwrap();
            if color == GOLD {
                m.set_mmc3_revision(if sub == 4 { "bc" } else { "a" })
                    .unwrap();
            }
            let info = m.info();
            let (status, footer) = cart_footer(&info).unwrap();
            assert_eq!(status, color);
            assert!(footer.contains(text), "{footer}");
            let summary = mapper4_summary(&info);
            if sub == 3 {
                assert!(summary.starts_with("MC-ACC  A12"));
                assert!(summary.contains("phase 0"));
            }
            assert!(summary.len() <= 74, "{summary}");
            assert!(footer.len() <= 74, "{footer}");
            if color != RED {
                assert!(footer.contains("1048576 PRG + 1048576 CHR"));
            }
            let mut canvas = Display::new();
            canvas.cart(&info);
            assert!(canvas.data[548 * WIDTH..556 * WIDTH].contains(&color));
        }
    }

    #[test]
    fn mmc6_cart_pane_reports_live_independent_permissions() {
        let mut rom = vec![0; 16 + 32768];
        rom[..12].copy_from_slice(b"NES\x1a\x02\x00\x42\x08\x10\x00\x40\x07");
        rom[16 + 0x7ffc..16 + 0x7ffe].copy_from_slice(&[0, 0xe0]);
        rom[16 + 0x6000..16 + 0x600a]
            .copy_from_slice(&[0xa9, 0x20, 0x8d, 0, 0x80, 0xa9, 0xb0, 0x8d, 1, 0xa0]);
        let mut m = Machine::new(&rom).unwrap();
        for expected in ["RAM off", "Lo -- Hi --", "Lo RW Hi R-"] {
            let info = m.info();
            let (color, footer) = cart_footer(&info).unwrap();
            assert_eq!(color, CYAN);
            assert!(footer.contains(expected), "{footer}");
            assert!(footer.contains("004:1 MMC6"));
            assert!(footer.contains("1024 PRG"));
            assert!(footer.len() <= 74);
            let mut canvas = Display::new();
            canvas.cart(&info);
            assert!(canvas.data[548 * WIDTH..556 * WIDTH].contains(&color));
            if m.cpu().pc != 0xe00a {
                m.step().unwrap();
                m.step().unwrap();
            }
        }
    }

    #[test]
    fn source_view_resolves_embedded_standard_library() {
        let mut listing = Listing::new(&json!({
            "instructions":[[16,0,32768,"std/nes.ax",1,"RTS",6]]
        }));
        listing.ensure_source(Site {
            pc: 32768,
            offset: Some(0),
        });
        let src = crate::project::embedded("std/nes.ax").unwrap();
        assert!(!src.is_empty());
        assert_eq!(listing.source[&0], source_lines(src));
    }

    fn test_game() -> Machine {
        let mut rom = vec![0; 16 + 16384 + 8192];
        rom[..6].copy_from_slice(b"NES\x1a\x01\x01");
        // JSR $8010, JMP $8000. Subroutine increments byte $00.
        rom[16..22].copy_from_slice(&[0x20, 0x10, 0x80, 0x4c, 0, 0x80]);
        rom[32..35].copy_from_slice(&[0xe6, 0, 0x60]);
        rom[16 + 16384 - 6..16 + 16384].copy_from_slice(&[0x10, 0x80, 0, 0x80, 0x10, 0x80]);
        Machine::new(&rom).unwrap()
    }
    fn symbols() -> Value {
        json!({
            "symbols":{"main":32768,"update":32784,"counter":0},
            "banks":{"main":0,"update":0},
            "instructions":[
                [16,0,32768,"main.ax",1,"JSR update",6],
                [19,0,32771,"main.ax",2,"JMP main",3],
                [32,0,32784,"main.ax",3,"INC counter",5],
                [34,0,32786,"main.ax",3,"RTS",6]
            ],
        })
    }
    fn key(p: &mut Probe, m: &mut Machine, key: Key) {
        p.action(m, key).unwrap();
        p.advance(m, [0, 0]).unwrap();
    }

    #[test]
    fn bus_stops_in_game_view_and_replay_does_not_leave_pending_hits() {
        let mut m = test_game();
        let mut p = Probe::new(true, &symbols());
        key(&mut p, &mut m, Key::V);
        assert_eq!(p.page, 11);
        p.execute(&mut m, "bus capacity=64").unwrap();
        p.execute(
            &mut m,
            "bus + w counter pc=main-update opcode=e6 kind=dummy_write value=00 stop",
        )
        .unwrap();
        let before = m.bus_config().unwrap().clone();
        assert_eq!(before.filters.len(), 2);
        for bad in [
            "bus pc=update-main",
            "bus opcode=100",
            "bus w kind=read",
            "bus capacity=0",
            "bus r 0 1",
            "bus x=0",
        ] {
            assert!(p.execute(&mut m, bad).is_err());
            assert_eq!(m.bus_config().unwrap(), &before);
        }
        p.execute(&mut m, "watch w 0").unwrap();
        key(&mut p, &mut m, Key::Tab);
        assert!(!p.debug);
        key(&mut p, &mut m, Key::Space);
        assert!(p.debug && p.goal == Goal::Paused);
        assert_eq!(m.cpu().pc, 0x8012);
        assert_eq!(m.peek(0), 1);
        assert!(p.notice.contains("dummy_write"));
        assert!(p.notice.contains("also a logical watch"));
        assert!(m.hit().is_none() && m.bus_hit().is_none());
        assert_eq!(m.bus_tail(100).count(), 11);
        let mut display = Display::new();
        display.paint(&mut p, &mut m);
        assert!(display.data.contains(&GOLD));
        assert!(display.data.contains(&RED));
        assert_eq!(p.bus_stop, Some(10));
        key(&mut p, &mut m, Key::Backspace);
        assert_eq!(m.cpu().pc, 0x8010);
        assert!(m.bus_hit().is_none());
        p.execute(&mut m, "clear").unwrap();
        p.execute(&mut m, "bus").unwrap();
        for _ in 0..6 {
            key(&mut p, &mut m, Key::I);
        }
        key(&mut p, &mut m, Key::PageUp);
        assert_eq!(p.bus_offset, BUS_ROWS);
        display.paint(&mut p, &mut m);
        key(&mut p, &mut m, Key::PageDown);
        assert_eq!(p.bus_offset, 0);
        p.execute(&mut m, "bus clear").unwrap();
        assert!(m.bus_tail(1).next().is_none());
        p.execute(&mut m, "bus off").unwrap();
        assert!(m.bus_config().is_none());
    }

    #[test]
    fn dmc_stop_reports_the_external_byte_and_internal_register_result() {
        // Same alignment as the independent dmc_io test in forge-emulator.
        for (index, delay, label) in [(21, 9308, "DMC+4015>10"), (22, 9736, "DMC=4016>E0")] {
            let mut rom = vec![0; 16 + 32768];
            rom[..5].copy_from_slice(b"NES\x1a\x02");
            let prg = &mut rom[16..];
            prg.fill(0xea);
            prg[0x7ffa..].copy_from_slice(&[0, 0xe0, 0, 0x80, 0, 0xe0]);
            prg[0x4400..0x4421].fill(255);
            let init = [
                0x78, 0xa9, 0x40, 0x8d, 0x17, 0x40, 0xa9, 15, 0x8d, 0x10, 0x40, 0xa9, 16, 0x8d,
                0x12, 0x40, 0xa9, 2, 0x8d, 0x13, 0x40, 0xa9, 16, 0x8d, 0x15, 0x40,
            ];
            prg[..init.len()].copy_from_slice(&init);
            let i = init.len() + delay / 2;
            prg[i..i + 13].copy_from_slice(&[
                0xa9, 1, 0x8d, 0x16, 0x40, 0xa9, 0, 0x8d, 0x16, 0x40, 0xad, 0x16, 0x40,
            ]);
            let mut m = Machine::with_timing(&rom, "ntsc", 0, "mesen").unwrap();
            let mut p = Probe::new(true, &Value::Null);
            let addr = 0xc400 + index;
            p.execute(
                &mut m,
                &format!("bus r {addr:04X} kind=dmc_read value=ff stop"),
            )
            .unwrap();
            key(&mut p, &mut m, Key::Space);
            assert_eq!(p.page, 11);
            assert_eq!(m.cpu().pc, 0x8000 + i as u16 + 13);
            assert!(p.notice.contains(label), "{}", p.notice);
            assert!(p.notice.contains(&format!("{addr:04X} = FF")));
            let mut display = Display::new();
            display.paint(&mut p, &mut m);
            assert_eq!(transfer_label(m.bus_tail(1).next().unwrap()), label);
        }
    }

    #[test]
    fn discrete_board_trace_displays_cpu_rom_and_latch_on_both_rmw_writes() {
        let mut rom = vec![0; 16 + 4 * 16384];
        rom[..12].copy_from_slice(b"NES\x1a\x04\x00\x20\x08\x20\x00\x00\x07");
        rom[16] = 1;
        rom[16 + 16384] = 0x03;
        let fixed = 16 + 3 * 16384;
        rom[fixed..fixed + 3].copy_from_slice(&[0xee, 0, 0x80]);
        rom[fixed + 0x3ffd] = 0xc0;
        let mut m = Machine::new(&rom).unwrap();
        let mut p = Probe::new(true, &Value::Null);
        p.execute(&mut m, "bus w 8000 stop").unwrap();
        key(&mut p, &mut m, Key::Space);
        assert_eq!(p.page, 11);
        assert!(p.notice.contains("OLD&01>01"));
        let labels = m.bus_tail(2).map(transfer_label).collect::<Vec<_>>();
        assert_eq!(labels, ["OLD&01>01", "WR&03>02"]);
        let mut display = Display::new();
        display.paint(&mut p, &mut m);
        p.select_pane(10);
        display.paint(&mut p, &mut m);
        assert_eq!(m.mapper_info()["registers"]["prg"], 2);
    }

    #[test]
    fn dma_stop_selects_the_matching_page_or_reports_eviction() {
        for capacity in [1, 1024] {
            let mut bytes = vec![0; 16 + 16384];
            bytes[..6].copy_from_slice(b"NES\x1a\x01\x00");
            bytes[16..22].copy_from_slice(&[0xa9, 2, 0x8d, 0x14, 0x40, 0xea]);
            bytes[16 + 0x3ffd] = 0x80;
            let mut m = Machine::new(&bytes).unwrap();
            let mut p = Probe::new(true, &Value::Null);
            p.execute(&mut m, &format!("bus capacity={capacity}"))
                .unwrap();
            p.execute(&mut m, "bus + kind=oam_write stop").unwrap();
            key(&mut p, &mut m, Key::Space);
            assert_eq!(m.cpu().pc, 0x8006);
            assert!(p.notice.contains("oam_write"));
            assert_eq!(p.notice.contains("evicted"), capacity == 1);
            if capacity > 1 {
                assert_eq!(p.bus_offset, 512 / BUS_ROWS * BUS_ROWS);
                let rows = m.bus_tail(p.bus_offset + BUS_ROWS).rev().skip(p.bus_offset);
                assert!(rows.into_iter().any(|row| Some(row.id) == p.bus_stop));
            }
        }
    }

    #[test]
    fn headless_raster_and_interactive_selection() {
        let mut m = test_game();
        let mut p = Probe::new(true, &symbols());
        let mut surface = Display::new();
        p.listing.source.insert(
            0,
            vec!["main".into(), "loop".into(), "counter +%= 1".into()],
        );
        let mut unique = BTreeSet::new();
        for i in 0..TABS.len() {
            p.handle_click(&mut m, RX + RWIDTH * i / TABS.len() + 12, HEADER + 14)
                .unwrap();
            assert_eq!(p.page, i);
            surface.paint(&mut p, &mut m);
            let mut d = crc32fast::Hasher::new();
            for pixel in &surface.data {
                d.update(&pixel.to_le_bytes());
            }
            unique.insert(d.finalize());
            assert!(surface.data.contains(&MINT));
            assert!(surface.data.contains(&INK));
        }
        assert_eq!(unique.len(), TABS.len());
        p.page = 0;
        let at = Site::here(&m);
        assert_eq!(p.listing.label(at), "main");
        assert_eq!(instruction(&m, at, &p.listing).1, "JSR update");
        assert_eq!(
            p.listing.location(Site {
                pc: 0x8000,
                offset: Some(8192)
            }),
            None
        );
        p.action(&mut m, Key::RightBracket).unwrap();
        assert_eq!(p.cursor(&m).pc, 0x8003);
        p.action(&mut m, Key::LeftBracket).unwrap();
        assert_eq!(p.cursor(&m), at);
        let mut game = vec![0; 256 * 240];
        render_game(&mut game, &mut m, true);
        assert!(game.contains(&MINT));
    }

    #[test]
    fn step_over_out_watch_break_and_reverse() {
        let mut m = test_game();
        let mut p = Probe::new(true, &symbols());
        key(&mut p, &mut m, Key::O);
        assert_eq!(m.cpu().pc, 0x8003);
        assert_eq!(m.peek(0), 1);
        key(&mut p, &mut m, Key::Backspace);
        assert_eq!(m.cpu().pc, 0x8012);
        key(&mut p, &mut m, Key::Backspace);
        assert_eq!(m.cpu().pc, 0x8010);
        assert_eq!(m.peek(0), 0);
        key(&mut p, &mut m, Key::U);
        assert_eq!(m.cpu().pc, 0x8003);
        p.execute(&mut m, "break update if mem[0] == 2").unwrap();
        key(&mut p, &mut m, Key::Space);
        assert_eq!(m.cpu().pc, 0x8010);
        assert_eq!(m.peek(0), 2);
        p.execute(&mut m, "watch w counter if x == 0").unwrap();
        key(&mut p, &mut m, Key::Space);
        assert_eq!(m.cpu().pc, 0x8012);
        assert_eq!(m.peek(0), 3);
        assert!(p.notice.contains("Watch"));
        p.execute(&mut m, "clear").unwrap();
        key(&mut p, &mut m, Key::S);
        assert_eq!(m.cpu().pc, 0x8003);
        p.execute(&mut m, "mem 0100").unwrap();
        assert_eq!(p.memory, 256);
        assert!(p.execute(&mut m, "cycles 9999999999").is_err());
        assert!(p.execute(&mut m, "break foo").is_err());
        assert!(p.execute(&mut m, "scan 350").is_err());
        assert!(p.execute(&mut m, "watch x 00").is_err());
    }

    #[test]
    fn edit_stops_and_compare_without_running_the_emulator() {
        let mut m = test_game();
        let mut p = Probe::new(true, &symbols());
        let mut display = Display::new();
        p.action(&mut m, Key::F2).unwrap();
        p.execute(&mut m, "break update if mem[0] == 1").unwrap();
        p.execute(&mut m, "watch rw counter if x == 1").unwrap();
        p.action(&mut m, Key::Key9).unwrap();
        assert_eq!(p.page, 8);
        p.action(&mut m, Key::E).unwrap();
        assert_eq!(
            p.command.take().as_deref(),
            Some("edit W1 watch rw 0000 if x == 1")
        );
        p.execute(&mut m, "disable W1").unwrap();
        assert!(!m.watchpoints()[0].enabled);
        assert!(p.execute(&mut m, "edit W1 watch w 100-00").is_err());
        assert!(p.execute(&mut m, "edit B1 break update if (@@)").is_err());
        assert_eq!(m.watchpoints()[0].end, 0);
        assert_eq!(
            p.breaks[0].condition.as_ref().unwrap().source(),
            "mem[0] == 1"
        );
        p.execute(&mut m, "edit W1 watch w counter if a == 0")
            .unwrap();
        assert!(!m.watchpoints()[0].enabled);
        p.action(&mut m, Key::T).unwrap();
        assert!(m.watchpoints()[0].enabled);
        p.execute(&mut m, "edit B1 break update if mem[0] == 2")
            .unwrap();
        display.paint(&mut p, &mut m);
        key(&mut p, &mut m, Key::Space);
        assert!(p.notice.starts_with("Watch"));
        p.action(&mut m, Key::Delete).unwrap();
        assert!(m.watchpoints().is_empty());
        key(&mut p, &mut m, Key::Space);
        assert_eq!((m.peek(0), m.cpu().pc), (2, 0x8010));
        let before = m.state().unwrap();
        p.execute(&mut m, "diff 999999999").unwrap();
        display.paint(&mut p, &mut m);
        assert_eq!(p.diff_offset, 0);
        p.action(&mut m, Key::C).unwrap();
        assert_eq!(p.page, 10);
        display.paint(&mut p, &mut m);
        assert_eq!(m.state().unwrap(), before);
        p.execute(&mut m, "delete B1").unwrap();
        assert!(p.breaks.is_empty());
        assert!(p.execute(&mut m, "delete B1").is_err());
    }

    #[test]
    fn phase_aware_replay_rewind_and_reset_preserve_serial_inputs() {
        let mut bytes = vec![0; 16 + 16384];
        bytes[..6].copy_from_slice(b"NES\x1a\x01\x00");
        let code = [
            0xa9, 1, 0x8d, 0x16, 0x40, 0xa9, 0, 0x8d, 0x16, 0x40, 0xad, 0x16, 0x40, 0x85, 0x20,
            0xad, 0x17, 0x40, 0x85, 0x21, 0xad, 0x16, 0x40, 0x85, 0x22, 0xad, 0x17, 0x40, 0x85,
            0x23, 0x4c, 0, 0x80,
        ];
        bytes[16..16 + code.len()].copy_from_slice(&code);
        bytes[16 + 0x3ffd] = 0x80;
        for (region, phase) in [("ntsc", 5), ("pal", 15), ("dendy", 14)] {
            let mut m = Machine::with_region_phase(&bytes, region, phase).unwrap();
            let mut p = Probe::new(true, &Value::Null);
            let boot = m.state().unwrap();
            p.action(&mut m, Key::R).unwrap();
            for i in 0..12 {
                p.action(&mut m, Key::I).unwrap();
                p.advance(&mut m, if i < 8 { [1, 2] } else { [2, 1] })
                    .unwrap();
            }
            p.action(&mut m, Key::R).unwrap();
            let recorded = m.state().unwrap();
            assert_eq!(&m.wram()[0x20..0x24], &[0x41, 0x40, 0x40, 0x41]);
            p.action(&mut m, Key::P).unwrap();
            p.advance(&mut m, [0, 0]).unwrap();
            assert!(p.notice.starts_with("Replay matched"));
            assert!(recorded == m.state().unwrap());
            p.action(&mut m, Key::I).unwrap();
            p.advance(&mut m, [2, 1]).unwrap();
            p.action(&mut m, Key::Backspace).unwrap();
            assert!(recorded == m.state().unwrap());
            assert!(p.execute(&mut m, "soft-reset bad").is_err());
            assert!(recorded == m.state().unwrap());
            p.execute(&mut m, "soft-reset").unwrap();
            assert_eq!((m.cpu().pc, m.cpu().sp, m.cpu().cycles), (0x8000, 0xfa, 7));
            assert_eq!((m.phase(), m.pads()), (phase, [2, 1]));
            assert_eq!(m.peek(0x23), 0x41);
            assert!(p.movie.is_none() && p.timeline.past.is_empty());
            p.execute(&mut m, "reset").unwrap();
            assert!(boot == m.state().unwrap());
        }
    }

    #[test]
    fn checkpoints_and_recording_restore_machine_at_instruction_boundary() {
        let mut m = test_game();
        let mut p = Probe::new(true, &Value::Null);
        p.action(&mut m, Key::F2).unwrap();
        p.action(&mut m, Key::R).unwrap();
        p.action(&mut m, Key::Space).unwrap();
        p.advance(&mut m, [1, 0]).unwrap();
        p.advance(&mut m, [128, 2]).unwrap();
        p.pause("test");
        p.action(&mut m, Key::I).unwrap();
        p.advance(&mut m, [16, 0]).unwrap();
        p.action(&mut m, Key::R).unwrap();
        let after = m.cpu();
        let ram = *m.wram();
        p.action(&mut m, Key::P).unwrap();
        for _ in 0..4 {
            p.advance(&mut m, [0, 0]).unwrap();
        }
        assert!(p.goal == Goal::Paused);
        assert_eq!(after, m.cpu());
        assert_eq!(m.pads(), [16, 0]);
        assert_eq!(&ram, m.wram());
        assert!(p.notice.starts_with("Replay matched"));
        // The terminal check must catch a changed recording even in a
        // test program which never reads the controller ports.
        p.movie.as_mut().unwrap().changes.back_mut().unwrap().1 = [0, 0];
        p.action(&mut m, Key::P).unwrap();
        for _ in 0..4 {
            p.advance(&mut m, [16, 0]).unwrap();
        }
        assert!(p.notice.starts_with("Replay diverged"));
        p.action(&mut m, Key::F3).unwrap();
        assert_eq!(m.cpu().pc, 0x8000);
        assert_eq!(m.peek(0), 0);
    }

    #[test]
    fn both_keyboard_ports_reach_serial_reads_and_replay_at_nonzero_phase() {
        let held = |keys: &[Key]| keyboard_pads(|k| keys.contains(&k));
        assert_eq!(
            held(&[Key::LeftShift, Key::RightShift, Key::NumPad7]),
            [4, 4]
        );
        assert_eq!(
            held(&[Key::Up, Key::Down, Key::NumPad4, Key::NumPad6, Key::NumPad8]),
            [0, 16]
        );
        assert_eq!(
            held(&[Key::Left, Key::Right, Key::NumPad8, Key::NumPad2, Key::Up]),
            [16, 0]
        );
        let mut rom = vec![0; 16 + 16384];
        rom[..5].copy_from_slice(b"NES\x1a\x01");
        let code = [
            0x78, // SEI
            0xa9, 1, 0x8d, 0x16, 0x40, 0xa9, 0, 0x8d, 0x16, 0x40, // latch both pads
            0xa2, 8, 0xad, 0x16, 0x40, 0x4a, 0x66, 0x10, // LDA $4016, LSR A, ROR $10
            0xad, 0x17, 0x40, 0x4a, 0x66, 0x11, // same for port 2
            0xca, 0xd0, 0xf1, // repeat for all eight buttons
            0xa5, 0x10, 0x85, 0x12, 0xa5, 0x11, 0x85, 0x13, // publish complete samples
            0x4c, 1, 0x80,
        ];
        rom[16..16 + code.len()].copy_from_slice(&code);
        rom[16 + 0x3ffd] = 0x80;
        let mut m = Machine::with_timing(&rom, "ntsc", 5, "mesen").unwrap();
        let mut p = Probe::new(true, &Value::Null);
        p.action(&mut m, Key::R).unwrap();
        p.action(&mut m, Key::Space).unwrap();
        let inputs = [
            held(&[Key::X, Key::Right, Key::NumPad1, Key::NumPad4]),
            held(&[
                Key::Enter,
                Key::Z,
                Key::Up,
                Key::NumPad9,
                Key::NumPad3,
                Key::NumPad2,
            ]),
            held(&[Key::LeftShift, Key::NumPad6, Key::NumPad7]),
        ];
        assert_eq!(inputs, [[0x81, 0x42], [0x1a, 0x29], [4, 0x84]]);
        for buttons in inputs {
            p.advance(&mut m, buttons).unwrap();
            assert_eq!(&m.wram()[0x12..0x14], &buttons);
        }
        p.pause("test");
        p.action(&mut m, Key::R).unwrap();
        let end = m.state().unwrap();
        p.action(&mut m, Key::P).unwrap();
        for buttons in inputs {
            p.advance(&mut m, [0, 0]).unwrap();
            assert_eq!(&m.wram()[0x12..0x14], &buttons);
        }
        assert!(
            p.notice.starts_with("Replay matched 3 frames"),
            "{}",
            p.notice
        );
        assert!(m.state().unwrap() == end);
    }

    #[test]
    fn movie_checks_frame_boundaries_and_keeps_host_gain_out_of_the_machine() {
        let mut rom = vec![0; 16 + 16384];
        rom[..5].copy_from_slice(b"NES\x1a\x01");
        // Exercise the sample renderer with alternating writes to the DAC.
        let code = [
            0xa9, 0, 0x8d, 0x11, 0x40, 0xa2, 0x26, 0xca, 0xd0, 0xfd, 0xa9, 127, 0x8d, 0x11, 0x40,
            0xa2, 0x26, 0xca, 0xd0, 0xfd, 0x4c, 0, 0x80,
        ];
        rom[16..16 + code.len()].copy_from_slice(&code);
        rom[16 + 0x3ffd] = 0x80;
        let mut m = Machine::with_timing(&rom, "ntsc", 7, "mesen").unwrap();
        m.set_nmi_polling("mesen").unwrap();
        m.frames(1).unwrap();
        m.run_cycles(12_345).unwrap();
        let mut p = Probe::new(true, &Value::Null);
        p.action(&mut m, Key::R).unwrap();
        p.action(&mut m, Key::Space).unwrap();
        for buttons in [[1, 2], [2, 1], [0, 3]] {
            p.advance(&mut m, buttons).unwrap();
        }
        p.pause("test");
        p.action(&mut m, Key::R).unwrap();
        let recording = p.movie.as_ref().unwrap().frames.clone();
        assert_eq!(recording.len(), 3);
        assert_eq!(recording[1].frame, 3);
        assert!(m.audio_stats().rms > 0.001);
        let final_state = m.state().unwrap();
        p.execute(&mut m, "volume 37").unwrap();
        p.action(&mut m, Key::M).unwrap();
        assert!(m.state().unwrap() == final_state);
        p.action(&mut m, Key::P).unwrap();
        for _ in 0..3 {
            p.advance(&mut m, [0, 0]).unwrap();
        }
        assert!(
            p.notice.starts_with("Replay matched 3 frames"),
            "{}",
            p.notice
        );
        assert!(m.state().unwrap() == final_state);
        assert!(p.muted && p.volume == 37);
        for change in ["PCM", "RGBA", "timing", "pads"] {
            let record = &mut p.movie.as_mut().unwrap().frames[1];
            *record = recording[1];
            match change {
                "PCM" => record.pcm_crc32 ^= 1,
                "RGBA" => record.frame_crc32 ^= 1,
                "timing" => record.cycles += 1,
                _ => record.pads[1] ^= 1,
            }
            p.action(&mut m, Key::P).unwrap();
            p.advance(&mut m, [0, 0]).unwrap();
            assert!(p.goal == Goal::Replay);
            p.advance(&mut m, [0, 0]).unwrap();
            assert!(p.goal == Goal::Paused);
            assert_eq!(m.cpu().frame, 3);
            assert!(
                p.notice.starts_with("Replay diverged at frame 3") && p.notice.contains(change),
                "{}",
                p.notice
            );
        }
    }

    #[test]
    fn volume_edits_are_bounded_and_independent_of_mute() {
        let mut p = Probe::new(true, &Value::Null);
        let mut m = test_game();
        let before = m.state().unwrap();
        assert_eq!(p.volume, 100);
        p.action(&mut m, Key::Minus).unwrap();
        assert_eq!(p.volume, 90);
        p.action(&mut m, Key::NumPadPlus).unwrap();
        p.action(&mut m, Key::Equal).unwrap();
        assert_eq!(p.volume, 100);
        p.action(&mut m, Key::Key7).unwrap();
        p.handle_click(&mut m, X + 281 + 160, 526).unwrap();
        assert_eq!(p.volume, 50);
        p.handle_click(&mut m, 1060, 18).unwrap();
        assert!(p.muted);
        p.execute(&mut m, "volume 6").unwrap();
        for cmd in ["volume", "volume -1", "volume 101", "volume 6 extra"] {
            assert!(p.execute(&mut m, cmd).is_err());
            assert_eq!(p.volume, 6);
        }
        p.action(&mut m, Key::NumPadMinus).unwrap();
        assert!(p.muted && p.volume == 0);
        assert!(m.state().unwrap() == before);
    }

    #[test]
    #[cfg(windows)]
    fn pcm_gain_scales_interpolated_samples_before_output_clipping() {
        let mut queue = speaker::Queue::default();
        queue.push(&[1.0, -1.0, 3.0, 1.0, 0.5, 0.0]);
        queue.set_volume(25);
        assert_eq!(queue.next(0.5), 0.25);
        assert_eq!(queue.next(0.5), 0.0);
        assert_eq!(queue.next(1.0), -0.25);
        assert_eq!(queue.next(1.0), 0.75);
        queue.set_volume(0);
        assert_eq!(queue.next(1.0), 0.0);
        queue.set_volume(255);
        assert_eq!(queue.next(1.0), 0.5);
    }

    #[test]
    #[cfg(windows)]
    fn host_callbacks_stay_fed_with_frame_and_ui_poll_jitter() {
        // Deterministic 120 Hz UI ticks, mono source blocks and 10 ms
        // stereo output callbacks. No CPAL device or real clock is used.
        for fps in [60.0988, 50.006978908188586] {
            let mut queue = speaker::Queue::default();
            let mut next = 0;
            let mut blocks = 0;
            let mut seen = 0;
            let mut missed = 0;
            let mut frames = 0;
            let mut samples = 0;
            let mut out = [0.0_f32; 960];
            let source = [0.25_f32; 883];
            while frames < 1_200 {
                let update = (f64::from(frames) * 120.0 / fps).ceil() / 120.0;
                let callback = f64::from(next) / 100.0;
                if update <= callback {
                    frames += 1;
                    let count = (f64::from(frames) * 44_100.0 / fps).floor() as usize;
                    queue.push(&source[..count - samples]);
                    samples = count;
                } else {
                    next += 1;
                    queue.render(&mut out, 2, 44_100.0 / 48_000.0);
                    if seen == 0 && out[0] != 0.0 {
                        seen = next;
                    }
                    if seen != 0 {
                        if out.iter().any(|&sample| sample != 0.25) {
                            missed += 1;
                        }
                        blocks += 1;
                    }
                }
            }
            println!("{fps:.5} Hz, first callback {seen}, {missed} incomplete blocks of {blocks}");
            assert!(seen > 0 && seen <= 5 && blocks > 1900);
            assert_eq!(missed, 0);
        }
    }

    #[test]
    #[cfg(windows)]
    fn host_queue_reprimes_after_silence_or_underrun_without_stale_audio() {
        let mut queue = speaker::Queue::default();
        let mut block = [0.0_f32; 480];
        queue.set_volume(50);
        queue.push(&[0.5; 733]);
        queue.render(&mut block, 1, 1.0);
        assert_eq!(block, [0.0; 480]);
        queue.push(&[0.5; 734]);
        for _ in 0..3 {
            queue.render(&mut block, 1, 1.0);
            assert_eq!(block, [0.25; 480]);
        }
        // A gap exhausts the queue with one interpolation endpoint left.
        queue.render(&mut block, 1, 1.0);
        assert_eq!(block[..26], [0.25; 26]);
        assert_eq!(block[26..], [0.0; 454]);
        queue.push(&[-0.5; 882]);
        queue.render(&mut block, 1, 1.0);
        assert_eq!(block, [0.0; 480]);
        queue.push(&[-0.5; 882]);
        queue.render(&mut block, 1, 1.0);
        assert_eq!(block, [-0.25; 480]);
        queue.clear();
        let mut unsigned = [0u16; 960];
        queue.render(&mut unsigned, 2, 1.0);
        assert_eq!(unsigned, [0x8000; 960]);
        queue.push(&[1.0; 735]);
        queue.render(&mut block, 1, 1.0);
        assert_eq!(block, [0.0; 480]);
    }

    #[test]
    #[cfg(windows)]
    fn pcm_queue_is_bounded_and_interpolates() {
        let mut queue = speaker::Queue::default();
        queue.push(&[0.0, 1.0, -1.0]);
        assert_eq!(queue.next(0.5), 0.0);
        assert_eq!(queue.next(0.5), 0.5);
        assert_eq!(queue.next(0.5), 1.0);
        queue.push(&vec![3.0; 10_000]);
        for _ in 0..4409 {
            assert_eq!(queue.next(1.0), 1.0);
        }
        assert_eq!(queue.next(1.0), 0.0);
    }
}
