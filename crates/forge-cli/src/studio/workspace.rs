//! Project files live on disk. Keep the original bytes for conflict checks.
//! Opening a project and rendering a preview never writes any files.
use super::*;
use std::io::Cursor;

pub const START: &str = include_str!("../../../../docs/start.md");
const MAX_SOURCE: usize = 1 << 20;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Source,
    Tiles,
    Scene,
    Tests,
    Guide,
}
impl Tab {
    pub const ALL: [Self; 5] = [
        Self::Source,
        Self::Tiles,
        Self::Scene,
        Self::Tests,
        Self::Guide,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Source => "Code",
            Self::Tiles => "Tiles",
            Self::Scene => "Scene",
            Self::Tests => "Tests",
            Self::Guide => "Guide",
        }
    }
}

pub struct Page {
    pub label: String,
    pub tab: Tab,
    pub path: Option<PathBuf>,
    disk: Vec<u8>,
    pub text: String,
    pub art: Option<Atlas>,
    pub scene: Option<Scene>,
    pub selection: (u32, u32),
    pub top: usize,
    pub dirty: bool,
}
fn plain(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}
impl Page {
    fn text(label: String, tab: Tab, text: &str) -> Self {
        Self {
            label,
            tab,
            path: None,
            disk: Vec::new(),
            text: plain(text),
            art: None,
            scene: None,
            selection: (0, 0),
            top: 0,
            dirty: false,
        }
    }
    pub fn load(base: &Path, path: &Path, tab: Tab) -> R<Self> {
        let data = read_bounded(path, MAX_SOURCE)?;
        let label = path
            .strip_prefix(base)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let mut page = if tab == Tab::Tiles {
            let mut p = Self::text(label, tab, "");
            p.art = Some(Atlas::new(&data)?);
            p
        } else if tab == Tab::Scene {
            let mut p = Self::text(label, tab, "");
            p.scene = Some(Scene::new(&data)?);
            p
        } else {
            let text = std::str::from_utf8(&data)?;
            if text.contains('\0') {
                return Err("Studio cannot edit a file containing NUL bytes".into());
            }
            Self::text(label, tab, text)
        };
        page.path = Some(path.to_owned());
        page.disk = data;
        Ok(page)
    }
    pub fn update(&mut self, s: String) {
        if self.tab != Tab::Guide && self.art.is_none() && self.scene.is_none() {
            self.text = plain(&s);
            self.dirty = self.bytes() != self.disk;
        }
    }
    pub fn mark_art(&mut self) {
        if let Some(a) = &self.art {
            self.dirty = a.data != self.disk
        }
        if let Some(n) = &self.scene {
            self.dirty = n.data != self.disk
        }
    }
    fn bytes(&self) -> Vec<u8> {
        if let Some(a) = &self.art {
            return a.data.clone();
        }
        if let Some(n) = &self.scene {
            return n.data.to_vec();
        }
        if self.disk.windows(2).any(|s| s == b"\r\n") {
            self.text.replace('\n', "\r\n").into_bytes()
        } else {
            self.text.as_bytes().to_vec()
        }
    }
    fn check(&self) -> R<()> {
        if self.dirty
            && let Some(path) = &self.path
        {
            if path.symlink_metadata()?.file_type().is_symlink() {
                return Err("Edit the source file directly instead of a link".into());
            }
            if read_bounded(path, MAX_SOURCE)? != self.disk {
                return Err(format!("{} changed on disk. Copy your edits elsewhere before reopening. The disk copy is safe.",self.label).into());
            }
            if self.bytes().len() > MAX_SOURCE {
                return Err("Studio editing is limited to 1 MiB per file".into());
            }
        }
        Ok(())
    }
    pub fn save(&mut self) -> R<()> {
        if self.dirty {
            self.check()?;
            let data = self.bytes();
            output::write(self.path.as_deref().ok_or("read-only page")?, &data)?;
            self.disk = data;
            self.dirty = false;
        }
        Ok(())
    }
}

pub struct Book {
    pub entry: PathBuf,
    pub name: String,
    pub pages: Vec<Page>,
    pub page: usize,
}
impl Book {
    pub fn open(request: &Path) -> R<Self> {
        let path = std::path::absolute(request)?;
        let path = if path
            .file_name()
            .is_some_and(|f| f.eq_ignore_ascii_case("Forge.toml"))
        {
            path.parent().ok_or("missing project directory")?.to_owned()
        } else {
            path
        };
        let file = project::source(&args("build", &path))?;
        if !file
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("ax") || s.eq_ignore_ascii_case("asm"))
        {
            return Err("Choose an AXIOM .ax file, .asm file or Forge.toml".into());
        }
        let base = file.parent().ok_or("missing source folder")?;
        let mut pages = vec![Page::load(base, &file, Tab::Source)?];
        let mut push = |path: &Path, tab: Tab| {
            if pages.len() < 44
                && !pages.iter().any(|p| p.path.as_deref() == Some(path))
                && path
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && !m.is_symlink())
                && let Ok(p) = Page::load(base, path, tab)
            {
                pages.push(p)
            }
        };
        let own = file.with_extension("tests.json");
        let suite = if own.is_file() {
            own
        } else {
            base.join("tests.json")
        };
        push(&suite, Tab::Tests);
        push(&base.join("README.md"), Tab::Guide);
        push(&base.join("tiles.chr"), Tab::Tiles);
        for folder in [base.to_owned(), base.join("art"), base.join("src")] {
            if !folder
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && !m.is_symlink())
            {
                continue;
            }
            let mut paths: Vec<_> = fs::read_dir(&folder)?
                .flatten()
                .take(512)
                .map(|p| p.path())
                .collect();
            paths.sort();
            for path in paths {
                match path.extension().and_then(|n| n.to_str()) {
                    Some("ax" | "asm") => push(&path, Tab::Source),
                    Some("chr") => push(&path, Tab::Tiles),
                    _ => (),
                }
            }
        }
        if pages
            .iter()
            .any(|p| p.label == "tiles.chr" && p.art.as_ref().is_some_and(|a| a.len() == 512))
            && base
                .join("scene.nam")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && !m.is_symlink())
            && let Ok(p) = Page::load(base, &base.join("scene.nam"), Tab::Scene)
        {
            pages.push(p);
        }
        pages.push(Page::text("Getting started".into(), Tab::Guide, START));
        pages.push(Page::text(
            "AXIOM reference".into(),
            Tab::Guide,
            include_str!("../../../../docs/axiom.md"),
        ));
        pages.push(Page::text(
            "Hardware library".into(),
            Tab::Guide,
            include_str!("../../../../stdlib/README.md"),
        ));
        pages.push(Page::text(
            "Gameplay tests".into(),
            Tab::Guide,
            include_str!("../../../../docs/tests.md"),
        ));
        pages.push(Page::text(
            "CLI reference".into(),
            Tab::Guide,
            include_str!("../../../../docs/cli.md"),
        ));
        pages.push(Page::text(
            "Licenses".into(),
            Tab::Guide,
            crate::commands::LICENSES,
        ));
        let name = base
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        Ok(Self {
            entry: file,
            name,
            pages,
            page: 0,
        })
    }
    pub fn active(&self) -> &Page {
        &self.pages[self.page]
    }
    pub fn edit(&mut self) -> &mut Page {
        &mut self.pages[self.page]
    }
    pub fn dirty(&self) -> bool {
        self.pages.iter().any(|p| p.dirty)
    }
    pub fn save(&mut self) -> R<usize> {
        let count = self.pages.iter().filter(|p| p.dirty).count();
        for p in &self.pages {
            p.check()?
        }
        for p in &mut self.pages {
            p.save()?
        }
        Ok(count)
    }
    pub fn tab(&self, kind: Tab) -> Option<usize> {
        self.pages.iter().position(|p| p.tab == kind)
    }
}

#[derive(Clone)]
struct Revision {
    index: usize,
    bytes: [u8; 16],
}

pub struct Atlas {
    pub data: Vec<u8>,
    pub index: usize,
    pub ink: u8,
    pub palette: usize,
    undo: Vec<Revision>,
    redo: Vec<Revision>,
}
impl Atlas {
    pub fn new(bytes: &[u8]) -> R<Self> {
        if bytes.is_empty() || !bytes.len().is_multiple_of(16) {
            return Err("Expected complete 16-byte CHR tiles".into());
        }
        Ok(Self {
            data: bytes.to_vec(),
            index: usize::from(bytes.len() > 16),
            ink: 3,
            palette: 0,
            undo: vec![],
            redo: vec![],
        })
    }
    pub fn len(&self) -> usize {
        self.data.len() / 16
    }
    pub fn pixel(&self, tile: usize, x: usize, y: usize) -> usize {
        let off = 16 * tile + y;
        let shift = 7 - x;
        usize::from(((self.data[off] >> shift) & 1) | (((self.data[off + 8] >> shift) & 1) << 1))
    }
    fn current(&self) -> Revision {
        let at = self.index * 16;
        Revision {
            index: self.index,
            bytes: self.data[at..at + 16].try_into().unwrap(),
        }
    }
    pub fn begin(&mut self) {
        if self.undo.len() >= 128 {
            self.undo.remove(0);
        }
        self.undo.push(self.current());
        self.redo.clear();
    }
    pub fn paint(&mut self, x: usize, y: usize, color: u8) {
        if x >= 8 || y >= 8 || color > 3 {
            return;
        }
        for plane in 0..2 {
            let off = self.index * 16 + 8 * plane + y;
            let mask = 1 << (7 - x);
            self.data[off] = (self.data[off] & !mask) | (((color >> plane) & 1) << (7 - x));
        }
    }
    pub fn flip(&mut self, vertical: bool) {
        self.begin();
        let pos = self.index * 16;
        for plane in self.data[pos..pos + 16].chunks_mut(8) {
            if vertical {
                plane.reverse()
            } else {
                plane.iter_mut().for_each(|v| *v = v.reverse_bits())
            }
        }
    }
    pub fn undo(&mut self, redo: bool) {
        let next = if redo {
            self.redo.pop()
        } else {
            self.undo.pop()
        };
        if let Some(r) = next {
            self.index = r.index;
            let old = self.current();
            if redo {
                self.undo.push(old)
            } else {
                self.redo.push(old)
            }
            self.data[self.index * 16..self.index * 16 + 16].copy_from_slice(&r.bytes);
        }
    }
}

pub fn args(cmd: &str, path: &Path) -> Args {
    Args {
        cmd: cmd.to_string(),
        pos: vec![path.to_string_lossy().into_owned()],
        ..Default::default()
    }
}

pub fn create(dir: &Path, game: &str, mmc3: bool) -> R<Book> {
    let cmd = if game == "mmc3" && dir.is_dir() {
        "init"
    } else {
        "new"
    };
    let mut a = args(cmd, dir);
    a.flags.insert("example".into(), game.into());
    if mmc3 {
        a.flags.insert("mapper".into(), "mmc3".into());
    }
    commands::execute(&a)?;
    Book::open(dir)
}

pub struct Image {
    pub w: i32,
    pub h: i32,
    pub pixels: Vec<u32>,
}
impl Image {
    pub fn rgba(rgba: &[u8]) -> Self {
        let pixels = rgba
            .chunks_exact(4)
            .map(|p| u32::from_be_bytes([0, p[0], p[1], p[2]]))
            .collect();
        Self {
            w: 256,
            h: 240,
            pixels,
        }
    }
    pub fn embedded(bytes: &[u8]) -> Self {
        let mut png = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
        let mut rgb = vec![0; png.output_buffer_size()];
        let info = png.next_frame(&mut rgb).unwrap();
        assert_eq!((info.width, info.height), (256, 240));
        let channels = match info.color_type {
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            _ => panic!("expected RGB"),
        };
        let pixels = rgb
            .chunks_exact(channels)
            .map(|p| u32::from_be_bytes([0, p[0], p[1], p[2]]))
            .collect();
        Self {
            w: 256,
            h: 240,
            pixels,
        }
    }
}

// One standard 960-cell NES nametable followed by its 64 attribute bytes.
// Only the Startrail / Canvas tiles.chr + scene.nam convention enables this.
pub struct Scene {
    pub data: Vec<u8>,
    pub tile: usize,
    pub palette: usize,
    pub attributes: bool,
    pub grid: bool,
    undo: Vec<Vec<u8>>,
    redo: Vec<Vec<u8>>,
}
impl Scene {
    fn new(data: &[u8]) -> R<Self> {
        if data.len() != 1024 {
            return Err("A scene requires 1024 bytes".into());
        }
        Ok(Self {
            data: data.to_vec(),
            tile: 1,
            palette: 0,
            attributes: false,
            grid: false,
            undo: vec![],
            redo: vec![],
        })
    }
    pub fn begin(&mut self) {
        if self.undo.len() == 128 {
            self.undo.remove(0);
        }
        self.undo.push(self.data.clone());
        self.redo.clear()
    }
    pub fn undo(&mut self, redo: bool) {
        let (src, dst) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        if let Some(data) = src.pop() {
            dst.push(std::mem::replace(&mut self.data, data))
        }
    }
    fn attr(x: usize, y: usize) -> (usize, usize) {
        (960 + (y >> 2) * 8 + (x >> 2), (x & 2) + 2 * (y & 2))
    }
    pub fn group(&self, x: usize, y: usize) -> usize {
        let (a, k) = Self::attr(x, y);
        ((self.data[a] >> k) & 3) as usize
    }
    pub fn paint(&mut self, x: usize, y: usize, pick: bool) {
        if x >= 32 || y >= 30 {
            return;
        }
        if pick {
            self.tile = self.data[y * 32 + x] as usize;
            self.palette = self.group(x, y);
        } else if self.attributes {
            let (a, k) = Self::attr(x, y);
            self.data[a] = (self.data[a] & !(3 << k)) | ((self.palette as u8) << k);
        } else {
            self.data[y * 32 + x] = self.tile as u8;
        }
    }
    pub fn image(&self, atlas: &Atlas, colors: &[[u32; 4]; 8]) -> Image {
        let mut pixels = vec![0; 256 * 240];
        for y in 0..30 {
            for x in 0..32 {
                let t = 256 + self.data[32 * y + x] as usize;
                let pal = &colors[self.group(x, y)];
                for dy in 0..8 {
                    for dx in 0..8 {
                        pixels[256 * (y * 8 + dy) + x * 8 + dx] = pal[atlas.pixel(t, dx, dy)];
                    }
                }
            }
        }
        Image {
            w: 256,
            h: 240,
            pixels,
        }
    }
}
