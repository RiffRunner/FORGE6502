//! Offline desktop workspace. Uses the same build, test and emulator paths as the CLI.
use super::*;
use std::sync::mpsc::{self, Receiver};
mod platform;
mod view;
mod work;
mod workspace;
use platform::{Box2, Canvas, Event, Font, Window, rect};
use work::{Job, Reply};
use workspace::*;

const EDITOR: u32 = 0x141D2B;
const CODE: u32 = 0xDCE8F4;
const GAMES: [(&str, &str, &str, &[u8]); 4] = [
    (
        "startrail",
        "Startrail",
        "Fly, boost and catch six stars.",
        include_bytes!("studio/art/startrail.png"),
    ),
    (
        "glass",
        "Glass Shift",
        "Push gems into a pair of rings.",
        include_bytes!("studio/art/glass.png"),
    ),
    (
        "lumen",
        "Lumen Relay",
        "Catch sparks with a skiff.",
        include_bytes!("studio/art/lumen.png"),
    ),
    (
        "express",
        "Cloudwake Express",
        "Explore 128 banked skies.",
        include_bytes!("studio/art/express.png"),
    ),
];

pub fn is_project(s: &str) -> bool {
    let p = Path::new(s);
    p.file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("Forge.toml"))
        || p.extension()
            .is_some_and(|n| n.eq_ignore_ascii_case("ax") || n.eq_ignore_ascii_case("asm"))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    New,
    Mmc3Starter,
    Create(usize),
    Mmc3(bool),
    Open,
    Folder,
    Save,
    Job(Job),
    Tab(Tab),
    Files,
    Locate,
    Undo(bool),
    Flip(bool),
    Select(usize),
    Color(u8),
    Palette,
    Sheet(i32),
    Back,
    Reload,
    Zoom(i32),
    EditPixels,
    SceneTool(bool),
    Grid,
    CanvasProject,
}
struct App {
    book: Option<Book>,
    home: bool,
    mmc3: bool,
    covers: Vec<Image>,
    job: Option<(Job, Receiver<Reply>)>,
    last: Option<work::Built>,
    failure: Option<work::Failure>,
    player: Option<std::process::Child>,
    title: String,
    details: String,
    good: bool,
    hover: Option<Action>,
    hits: Vec<(Box2, Action)>,
    drawing: Option<u8>,
    pos: (usize, usize, usize),
    pending: bool,
}
impl App {
    fn new() -> Self {
        Self {
            book: None,
            home: true,
            mmc3: false,
            covers: GAMES.iter().map(|g| Image::embedded(g.3)).collect(),
            job: None,
            last: None,
            failure: None,
            player: None,
            title: String::new(),
            details: String::new(),
            good: true,
            hover: None,
            hits: vec![],
            drawing: None,
            pos: (0, 0, 0),
            pending: false,
        }
    }
    fn status(&mut self, good: bool, title: &str, details: &str) {
        self.good = good;
        self.title = title.into();
        self.details = details.into();
    }
    fn ready(&mut self, w: &mut Window, book: Book, shot: bool) -> R<()> {
        self.book = Some(book);
        self.home = false;
        self.pending = false;
        self.failure = None;
        self.last = None;
        self.show(w, 0)?;
        if shot {
            let r = work::run(&self.book.as_ref().unwrap().entry, Job::Preview);
            self.done(w, Job::Preview, r)
        } else {
            self.submit(w, Job::Preview)
        }
    }
    fn show(&mut self, w: &mut Window, index: usize) -> R<()> {
        let b = self.book.as_mut().unwrap();
        b.page = index;
        self.pending = false;
        if !matches!(b.active().tab, Tab::Tiles | Tab::Scene) {
            w.load(b.active())?;
        }
        self.resize(w);
        w.focus();
        Ok(())
    }
    fn resize(&self, w: &mut Window) {
        let visible = !self.home
            && self
                .book
                .as_ref()
                .is_some_and(|b| !matches!(b.active().tab, Tab::Tiles | Tab::Scene));
        w.edit(view::editor(w), visible);
        w.redraw()
    }
    fn collect(&mut self, w: &Window) {
        if !w.edit_visible {
            return;
        }
        if let Some(b) = self.book.as_mut() {
            let p = b.edit();
            if w.modified() && p.tab != Tab::Guide {
                p.update(w.text());
                w.clean();
            }
            p.top = w.first_line();
            p.selection = w.selection();
            self.pending = false;
        }
    }
    fn dirty(&self) -> bool {
        self.pending || self.book.as_ref().is_some_and(Book::dirty)
    }
    fn save(&mut self, w: &Window) -> R<()> {
        self.collect(w);
        if let Some(b) = &mut self.book {
            let n = b.save()?;
            let s = b.entry.display().to_string();
            self.status(
                true,
                if n == 0 {
                    "No unsaved edits"
                } else {
                    "Saved project"
                },
                &s,
            );
        }
        Ok(())
    }
    fn confirm(&mut self, w: &Window) -> R<bool> {
        self.collect(w);
        if self.dirty() {
            match w.confirm("Save your changes before leaving this project?") {
                None => return Ok(false),
                Some(true) => self.save(w)?,
                Some(false) => (),
            }
        }
        Ok(true)
    }
    fn submit(&mut self, w: &Window, j: Job) -> R<()> {
        if self.job.is_some() || self.home {
            return Ok(());
        }
        if matches!(j, Job::Play | Job::Debug) && self.player.is_some() {
            return Err("Close the current player with Esc before launching another game.".into());
        }
        if j != Job::Preview {
            self.save(w)?;
        }
        let path = self.book.as_ref().unwrap().entry.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("Studio build".into())
            .stack_size(16 << 20)
            .spawn(move || {
                let _ = tx.send(work::run(&path, j));
            })?;
        self.job = Some((j, rx));
        self.failure = None;
        self.status(true, j.message(), "Using the files saved on disk");
        Ok(())
    }
    fn done(&mut self, w: &mut Window, j: Job, r: Reply) -> R<()> {
        match r {
            Ok(data) => {
                self.status(data.success, &data.title, &data.details);
                self.last = Some(data);
                if matches!(j, Job::Play | Job::Debug) {
                    self.player = Some(work::player(
                        &self.last.as_ref().unwrap().output,
                        j == Job::Debug,
                    )?);
                }
            }
            Err(e) => {
                self.status(false, &e.title, &e.details);
                self.failure = Some(e);
                if !self.dirty() {
                    self.locate(w)?
                }
            }
        }
        w.redraw();
        Ok(())
    }
    fn locate(&mut self, w: &mut Window) -> R<()> {
        if let (Some(e), Some(b)) = (&self.failure, &self.book)
            && let Some(line) = e.line
        {
            let file = e.file.as_deref().map(Path::new).unwrap_or(&b.entry);
            if let Some(n) = b.pages.iter().position(|p| {
                p.path
                    .as_ref()
                    .is_some_and(|f| f == file || f.ends_with(file))
            }) {
                self.collect(w);
                self.show(w, n)?;
                w.select_line(line);
            }
        }
        Ok(())
    }
    fn tick(&mut self, w: &mut Window) -> R<()> {
        if let Some((j, rx)) = &self.job {
            let j = *j;
            match rx.try_recv() {
                Ok(r) => {
                    self.job = None;
                    self.done(w, j, r)?
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.job = None;
                    return Err("Build interrupted".into());
                }
                Err(_) => (),
            }
        }
        if let Some(player) = self.player.as_mut()
            && let Some(exit) = player.try_wait()?
        {
            self.player = None;
            if !exit.success() {
                self.status(
                    false,
                    "The player stopped",
                    "Use forge run from PowerShell for the full diagnostic.",
                );
            } else if self.title.ends_with("launched") {
                self.title = "Player closed".into();
            }
            w.redraw();
        }
        if w.edit_visible {
            let (l, c) = w.caret();
            let pos = (w.first_line(), l, c);
            if pos != self.pos {
                self.pos = pos;
                w.redraw()
            }
        }
        Ok(())
    }
    fn caption(&self) -> String {
        if self.home {
            return "FORGE6502 Studio   |   Start a game".into();
        }
        let b = self.book.as_ref().unwrap();
        format!(
            "{}{}   /   {}   |   {}   |   FORGE6502 Studio",
            if self.dirty() { "* " } else { "" },
            b.name,
            b.active().label,
            self.title.chars().take(86).collect::<String>()
        )
    }
    fn event(&mut self, w: &mut Window, event: Event) -> R<bool> {
        match event {
            Event::Close if self.job.is_some() => {
                self.status(
                    false,
                    "Working",
                    "Wait for the build or test to finish before closing Studio.",
                );
                w.redraw()
            }
            Event::Close => return self.confirm(w),
            Event::Resize => {
                w.resize();
                self.resize(w);
            }
            Event::Paint => {
                let canvas = Canvas::new(w)?;
                self.draw(w, &canvas);
                canvas.present();
            }
            Event::Changed => {
                if w.edit_visible && w.modified() {
                    self.pending = true;
                    w.redraw()
                }
            }
            Event::Timer => self.tick(w)?,
            Event::Click(x, y, right) => {
                // Refresh stale layout before clicks that precede WM_PAINT.
                {
                    let canvas = Canvas::new(w)?;
                    self.draw(w, &canvas);
                }
                let a = self.at(x, y);
                if a == Some(Action::EditPixels) {
                    if let Some(tile) = self.art() {
                        tile.begin();
                        self.drawing = Some(if right { 0 } else { tile.ink });
                        w.capture(true);
                        self.stroke(x, y);
                    } else if self.scene().is_some() {
                        if !right {
                            self.scene().unwrap().begin()
                        }
                        self.drawing = Some(u8::from(right));
                        w.capture(true);
                        self.stroke(x, y);
                    }
                } else if let Some(action) = a {
                    self.act(w, action)?;
                }
                w.redraw();
            }
            Event::Move(x, y) => {
                let hover = self.at(x, y);
                w.pointer(hover.is_some());
                if self.drawing.is_some() {
                    self.stroke(x, y);
                    w.redraw();
                }
                if hover != self.hover {
                    self.hover = hover;
                    w.redraw()
                }
            }
            Event::Release => {
                if self.drawing.take().is_some() {
                    w.capture(false);
                }
            }
            Event::Key(key, ctrl, shift) => {
                self.key(w, key, ctrl, shift)?;
                w.redraw();
            }
            Event::Wheel(n) => {
                if let Some(t) = self.art() {
                    let i = t.index.saturating_add_signed(if n > 0 { -1 } else { 1 });
                    t.index = i.min(t.len() - 1);
                    w.redraw();
                }
            }
        }
        Ok(false)
    }
    fn at(&self, x: i32, y: i32) -> Option<Action> {
        self.hits
            .iter()
            .rev()
            .find(|(b, _)| b.contains(x, y))
            .map(|item| item.1)
    }
    fn art(&mut self) -> Option<&mut Atlas> {
        if self.home {
            return None;
        }
        self.book.as_mut()?.edit().art.as_mut()
    }
    fn scene(&mut self) -> Option<&mut Scene> {
        if self.home {
            return None;
        }
        self.book.as_mut()?.edit().scene.as_mut()
    }
    fn stroke(&mut self, x: i32, y: i32) {
        let Some((box_, _)) = self.hits.iter().find(|(_, a)| *a == Action::EditPixels) else {
            return;
        };
        let b = *box_;
        if b.contains(x, y)
            && let Some(color) = self.drawing
            && let Some(t) = self.art()
        {
            t.paint(
                ((x - b.x) * 8 / b.w) as usize,
                ((y - b.y) * 8 / b.h) as usize,
                color,
            );
            self.book.as_mut().unwrap().edit().mark_art()
        } else if b.contains(x, y)
            && let Some(pick) = self.drawing
            && let Some(scene) = self.scene()
        {
            scene.paint(
                ((x - b.x) * 32 / b.w) as usize,
                ((y - b.y) * 30 / b.h) as usize,
                pick != 0,
            );
            self.book.as_mut().unwrap().edit().mark_art()
        }
    }
    fn act(&mut self, w: &mut Window, a: Action) -> R<()> {
        if self.job.is_some()
            && matches!(
                a,
                Action::CanvasProject
                    | Action::Mmc3Starter
                    | Action::New
                    | Action::Open
                    | Action::Reload
                    | Action::Create(_)
                    | Action::Job(_)
            )
        {
            return Ok(());
        }
        match a {
            Action::New => {
                self.collect(w);
                self.home = true;
                self.resize(w);
            }
            Action::Back => {
                self.home = false;
                self.resize(w);
            }
            Action::Mmc3(value) => self.mmc3 = value,
            Action::Mmc3Starter => {
                if let Some(dir) = w.mmc3_folder()?
                    && self.confirm(w)?
                {
                    self.ready(w, create(&dir, "mmc3", false)?, false)?;
                }
            }
            Action::CanvasProject => {
                if let Some(dir) = w.file(Some("My Game"))?
                    && self.confirm(w)?
                {
                    self.ready(w, create(&dir, "canvas", false)?, false)?;
                }
            }
            Action::SceneTool(attr) => {
                if let Some(s) = self.scene() {
                    s.attributes = attr
                }
            }
            Action::Grid => {
                if let Some(s) = self.scene() {
                    s.grid = !s.grid
                }
            }
            Action::Open => {
                if let Some(path) = w.file(None)?
                    && self.confirm(w)?
                {
                    let b = Book::open(&path)?;
                    self.ready(w, b, false)?
                }
            }
            Action::Reload => {
                if self.confirm(w)? {
                    let b = Book::open(&self.book.as_ref().unwrap().entry)?;
                    self.ready(w, b, false)?
                }
            }
            Action::Create(i) => {
                let (key, label, _, _) = GAMES[i];
                if let Some(dir) = w.file(Some(&format!("My {label}")))?
                    && self.confirm(w)?
                {
                    let b = create(&dir, key, self.mmc3 && i == 0)?;
                    self.ready(w, b, false)?;
                }
            }
            Action::Save => self.save(w)?,
            Action::Job(j) => self.submit(w, j)?,
            Action::Folder => {
                let folder = self
                    .book
                    .as_ref()
                    .unwrap()
                    .entry
                    .parent()
                    .ok_or("Missing folder")?;
                let win = std::env::var_os("SystemRoot").ok_or("Windows directory unavailable")?;
                std::process::Command::new(PathBuf::from(win).join("explorer.exe"))
                    .arg(folder)
                    .spawn()?;
            }
            Action::Tab(t) => {
                self.collect(w);
                let b = self.book.as_ref().unwrap();
                if b.active().tab == t {
                    return self.act(w, Action::Files);
                }
                if let Some(i) = b.tab(t) {
                    self.show(w, i)?;
                }
            }
            Action::Files => {
                self.collect(w);
                let b = self.book.as_ref().unwrap();
                let list = b
                    .pages
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.tab == b.active().tab)
                    .map(|(i, p)| (i, p.label.clone()))
                    .collect::<Vec<_>>();
                if let Some(i) = w.menu(&list, b.page, 24, 111) {
                    self.show(w, i)?;
                }
            }
            Action::Undo(redo) => {
                if let Some(t) = self.art() {
                    t.undo(redo)
                }
                if let Some(s) = self.scene() {
                    s.undo(redo)
                }
                if let Some(b) = &mut self.book {
                    b.edit().mark_art()
                }
            }
            Action::Flip(v) => {
                if let Some(t) = self.art() {
                    t.flip(v);
                    self.book.as_mut().unwrap().edit().mark_art();
                }
            }
            Action::Color(ink) => {
                if let Some(t) = self.art() {
                    t.ink = ink;
                } else if let Some(s) = self.scene() {
                    s.palette = usize::from(ink);
                    s.attributes = true;
                }
            }
            Action::Select(i) => {
                if let Some(t) = self.art() {
                    t.index = i.min(t.len() - 1);
                } else if let Some(s) = self.scene() {
                    s.tile = i.min(255);
                    s.attributes = false;
                }
            }
            Action::Palette => {
                if let Some(t) = self.art() {
                    t.palette = (t.palette + 1) % 4;
                }
            }
            Action::Sheet(dir) => {
                if let Some(t) = self.art() {
                    t.index = t
                        .index
                        .saturating_add_signed(dir as isize * 256)
                        .min(t.len() - 1);
                }
            }
            Action::Locate => self.locate(w)?,
            Action::Zoom(dir) => w.change_zoom(dir),
            Action::EditPixels => (),
        }
        w.redraw();
        Ok(())
    }
    fn key(&mut self, w: &mut Window, key: u32, ctrl: bool, shift: bool) -> R<()> {
        let act = match (key, ctrl) {
            (78, true) => Action::New,
            (79, true) => Action::Open,
            (27, _) if self.home && self.book.is_some() => Action::Back,
            (49..=52, false) if self.home => Action::Create((key - 49) as usize),
            (53, false) if self.home => Action::Mmc3Starter,
            _ if self.home || self.book.is_none() => return Ok(()),
            (49..=53, true) => Action::Tab(Tab::ALL[(key - 49) as usize]),
            (83, true) => Action::Save,
            (66, true) => Action::Job(Job::Build),
            (84, true) | (118, _) => Action::Job(Job::Test),
            (116, _) | (13, true) => Action::Job(Job::Play),
            (117, _) => Action::Job(Job::Debug),
            (112, _) => Action::Tab(Tab::Guide),
            (82, true) => Action::Reload,
            (187 | 107, true) => Action::Zoom(1),
            (189 | 109, true) => Action::Zoom(-1),
            (65, true) => {
                w.select((0, u32::MAX));
                return Ok(());
            }
            (90, true) => Action::Undo(shift),
            (89, true) => Action::Undo(true),
            (49..=52, false) => Action::Color((key - 49) as u8),
            (37..=40, false) if self.art().is_some() => {
                let d = [-1, -16, 1, 16][(key - 37) as usize];
                Action::Select(self.art().unwrap().index.saturating_add_signed(d))
            }
            (9, false) if w.edit_visible => {
                w.insert("    ");
                return Ok(());
            }
            _ => return Ok(()),
        };
        self.act(w, act)
    }
}

pub fn launch(a: &Args) -> R<Value> {
    let shot = a.val("screenshot");
    if a.pos.len() > 1 {
        return Err("Specify a single project folder or entry file".into());
    }
    if a.has("json") && shot.is_none() {
        return Err("Use studio --screenshot FILE --json to render a view without opening an interactive window".into());
    }
    if a.has("headless") && shot.is_none() {
        return Err("Studio is interactive. Use --screenshot FILE for an offline view.".into());
    }
    let mut win = Window::new(shot.is_none())?;
    let mut app = App::new();
    if let Some(p) = a.pos.first() {
        match Book::open(Path::new(p)) {
            Ok(b) => app.ready(&mut win, b, shot.is_some())?,
            Err(e) if shot.is_none() => win.notify(&e.to_string()),
            Err(e) => return Err(e),
        }
    }
    if let Some(tab) = a.val("tab") {
        let kind = match tab {
            "code" => Tab::Source,
            "tiles" => Tab::Tiles,
            "scene" => Tab::Scene,
            "tests" => Tab::Tests,
            "guide" => Tab::Guide,
            _ => return Err("Choose --tab code, tiles, scene, tests or guide".into()),
        };
        let index = app
            .book
            .as_ref()
            .ok_or("Specify a project for --tab")?
            .tab(kind)
            .ok_or("Tab unavailable for this project")?;
        app.collect(&win);
        app.show(&mut win, index)?;
    }
    if let Some(file) = shot {
        let frame = Canvas::new(&win)?;
        app.draw(&win, &frame);
        output::new_file(Path::new(file), &frame.capture()?)?;
        return Ok(
            json!({"output":file,"view":if app.home{"home"}else{a.val("tab").unwrap_or("code")},"ready":app.good}),
        );
    }
    let mut caption = app.caption();
    win.set_caption(&caption);
    while let Some(ev) = win.next() {
        match app.event(&mut win, ev) {
            Ok(true) => break,
            Ok(false) => (),
            Err(e) => {
                win.notify(&e.to_string());
                win.redraw();
            }
        }
        let now = app.caption();
        if caption != now {
            caption = now;
            win.set_caption(&caption)
        }
    }
    Ok(Value::Null)
}
