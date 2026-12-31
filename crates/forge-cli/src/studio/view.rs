//! CPU-rendered Studio surfaces. All hit boxes share the logical coordinate
//! system used for painting. The editor is the system multiline text control.
use super::*;
use Font::*;
const BG: u32 = 0x0D131F;
const PANEL: u32 = 0x182332;
const NAV: u32 = 0x111A28;
const BUTTON: u32 = 0x223247;
const EDGE: u32 = 0x2A3A50;
const SUB: u32 = 0x9CACBE;
const SOFT: u32 = 0x8191A9;
const INK: u32 = 0xF1F5FB;
const FIRE: u32 = 0xFF814D;
const MINT: u32 = 0x69E9C6;
const RED: u32 = 0xFF8C8C;
const SKY: u32 = 0x94BEFF;
const PAPER: u32 = 0x060F17;

pub fn editor(w: &Window) -> Box2 {
    rect(76, 130, w.w - 424, w.h - 248)
}

struct Ui<'a, 'b> {
    c: &'a Canvas<'b>,
    over: Option<Action>,
    hits: Vec<(Box2, Action)>,
}
impl Ui<'_, '_> {
    fn button(&mut self, b: Box2, name: &str, a: Action, accent: u32) {
        let hot = self.over == Some(a);
        let paper = if hot {
            if accent == 0 { 0x354862 } else { 0xFFE1AC }
        } else if accent != 0 {
            accent
        } else {
            BUTTON
        };
        let ink = if accent == 0 { INK } else { PAPER };
        self.c.fill(b, paper);
        self.c.center(b, name, Bold, ink);
        self.hits.push((b, a))
    }
    fn link(&mut self, b: Box2, name: &str, a: Action) {
        let on = self.over == Some(a);
        if on {
            self.c.fill(b, BUTTON)
        }
        self.c.center(b, name, Bold, if on { INK } else { SUB });
        self.hits.push((b, a))
    }
    fn emblem(&self, x: i32, y: i32) {
        let logo = [
            0b00110110, 0b01101100, 0b11011000, 0b01111110, 0b11100000, 0b01111100, 0b11000000,
            0b10000000,
        ];
        for (j, byte) in logo.into_iter().enumerate() {
            for i in 0..8 {
                if byte & (128 >> i) != 0 {
                    self.c.fill(
                        rect(x + 4 * i, y + 4 * j as i32, 4, 4),
                        if j < 3 { 0xFFD08A } else { FIRE },
                    )
                }
            }
        }
    }
    fn header(&mut self, w: &Window, app: &App) {
        self.c.fill(rect(0, 0, w.w, 64), NAV);
        self.c.fill(rect(0, 63, w.w, 1), EDGE);
        self.emblem(23, 16);
        self.c.text(rect(64, 5, 120, 33), "FORGE6502", Title, INK);
        self.c
            .text(rect(65, 31, 115, 22), "S T U D I O", Label, SUB);
        if app.home {
            let x = w.w - 194;
            if app.book.is_some() {
                self.link(rect(x - 186, 14, 170, 36), "Back to project", Action::Back);
            }
            self.button(
                rect(x, 14, 170, 36),
                "Open project    Ctrl O",
                Action::Open,
                0,
            )
        } else {
            self.link(rect(192, 15, 58, 34), "New", Action::New);
            self.link(rect(250, 15, 64, 34), "Open", Action::Open);
            self.link(rect(314, 15, 64, 34), "Save", Action::Save);
            self.link(rect(378, 15, 74, 34), "Folder", Action::Folder);
            let x = w.w - 452;
            self.button(rect(x, 14, 84, 36), "Build", Action::Job(Job::Build), 0);
            self.button(rect(x + 90, 14, 76, 36), "Test", Action::Job(Job::Test), 0);
            self.button(
                rect(x + 172, 14, 80, 36),
                "Profile",
                Action::Job(Job::Profile),
                0,
            );
            self.button(
                rect(x + 258, 14, 74, 36),
                "Debug",
                Action::Job(Job::Debug),
                0,
            );
            self.button(
                rect(x + 338, 14, 94, 36),
                "Play    F5",
                Action::Job(Job::Play),
                MINT,
            )
        }
    }
    fn welcome(&mut self, w: &Window, app: &App) {
        let width = (w.w - 60).clamp(820, 1228);
        let left = (w.w - width) / 2;
        let top = 66 + ((w.h - 630) / 5).clamp(4, 55);
        self.c
            .text(rect(left, top, 530, 49), "Start a game", Headline, INK);
        self.c.right(
            rect(w.w - left - 262, top + 13, 260, 26),
            "NES  /  NTSC  /  AXIOM",
            Label,
            MINT,
        );
        // The full-size board is independent of Startrail's mapper toggle.
        let starter = rect(left, top + 56, width, 58);
        let action = Action::Mmc3Starter;
        let hot = self.over == Some(action);
        self.hits.push((starter, action));
        self.c.panel(
            starter,
            if hot { BUTTON } else { PANEL },
            if hot { MINT } else { EDGE },
        );
        let row = starter.y;
        // Cartridge with a label and a gold edge connector.
        let x = left + 15;
        self.c.fill(rect(x, row + 13, 31, 32), SKY);
        self.c.fill(rect(x + 5, row + 13, 21, 17), NAV);
        self.c.fill(rect(x + 8, row + 17, 15, 3), MINT);
        self.c.fill(rect(x + 8, row + 23, 10, 3), SKY);
        self.c.fill(rect(x + 4, row + 37, 23, 8), PAPER);
        for i in 0..5 {
            self.c.fill(rect(x + 6 + 4 * i, row + 39, 3, 6), 0xFFCB7D);
        }
        self.c
            .text(rect(left + 60, row, 169, 58), "MMC3 Starter", Title, INK);
        self.c.fill(rect(left + 227, row + 12, 1, 34), EDGE);
        self.c.text(
            rect(left + 246, row + 6, width - 436, 23),
            "512 KiB PRG ROM   /   256 KiB CHR ROM",
            Label,
            MINT,
        );
        self.c.text(
            rect(left + 246, row + 29, width - 436, 22),
            "Two switchable 8 KiB PRG banks",
            Body,
            SUB,
        );
        self.button(
            rect(left + width - 178, row + 10, 166, 38),
            "Choose folder...",
            action,
            MINT,
        );
        let card_w = (width - 48) / 4;
        let y = row + starter.h + 16;
        let art_w = (card_w - 2).min(((w.h - y - 261) * 16 / 15).clamp(120, 272));
        let art_h = art_w * 15 / 16;
        let card_h = art_h + 147;
        for (idx, (_, name, blurb, _)) in GAMES.iter().enumerate() {
            let card = rect(left + idx as i32 * (card_w + 16), y, card_w, card_h);
            let action = Action::Create(idx);
            let hot = self.over == Some(action);
            self.hits.push((card, action));
            let x = card.x;
            self.c.panel(
                card,
                if hot { BUTTON } else { PANEL },
                if hot { MINT } else { EDGE },
            );
            self.c
                .fill(rect(x + 1, y + 1, card.w - 2, art_h + 1), PAPER);
            self.c.image(
                rect(x + (card_w - art_w) / 2, y + 1, art_w, art_h),
                &app.covers[idx],
            );
            let below = y + art_h + 11;
            let (label, color) = match idx {
                0 => {
                    if app.mmc3 {
                        ("FIRST GAME   /   MMC3", MINT)
                    } else {
                        ("FIRST GAME   /   NROM", MINT)
                    }
                }
                1 => ("PUZZLE   /   NROM", 0xF5A4D0),
                2 => ("ARCADE   /   NROM", 0xFFC177),
                _ => ("BANKS   /   MMC3", SKY),
            };
            self.c
                .text(rect(x + 14, below, card.w - 26, 20), label, Label, color);
            self.c
                .text(rect(x + 14, below + 21, card.w - 25, 31), name, Title, INK);
            self.c
                .text(rect(x + 14, below + 52, card.w - 23, 22), blurb, Small, SUB);
            self.button(
                rect(x + 13, y + card.h - 53, card.w - 26, 39),
                "Create project",
                action,
                if idx == 0 { MINT } else { 0 },
            );
        }
        let bar = y + card_h + 12;
        self.c
            .text(rect(left, bar, 117, 33), "Startrail board", Bold, INK);
        self.button(
            rect(left + 118, bar, 86, 34),
            "NROM",
            Action::Mmc3(false),
            if !app.mmc3 { SKY } else { 0 },
        );
        self.button(
            rect(left + 209, bar, 86, 34),
            "MMC3",
            Action::Mmc3(true),
            if app.mmc3 { SKY } else { 0 },
        );
        self.c.text(
            rect(left + 314, bar, width - 506, 33),
            if app.mmc3 {
                "Use mapper 4 with 32 KiB PRG and 8 KiB CHR."
            } else {
                "Choose a board for Startrail only."
            },
            Small,
            SUB,
        );
        self.button(
            rect(left + width - 175, bar, 175, 34),
            "+   Blank canvas",
            Action::CanvasProject,
            0,
        );
        self.c.fill(rect(left, w.h - 52, width, 1), EDGE);
        self.c.text(
            rect(left, w.h - 47, width - 188, 40),
            "Already have a game? Open its main.ax, assembly file or Forge.toml.",
            Body,
            SUB,
        );
        self.c.right(
            rect(left + width - 188, w.h - 47, 188, 40),
            "OFFLINE  /  PREVIEW 01",
            Label,
            SOFT,
        );
    }
    fn panel(&mut self, w: &Window, app: &App, b: &Book) {
        let p = b.active();
        let line = w.w - 322;
        let y = w.h - 105;
        self.c
            .panel(rect(18, 114, line - 28, y - 115), EDITOR, EDGE);
        self.c.text(
            rect(22, 72, if w.w < 1000 { 108 } else { 170 }, 34),
            &b.name,
            Bold,
            INK,
        );
        let mut tx = if w.w < 1000 { 134 } else { 196 };
        for t in Tab::ALL {
            if b.tab(t).is_none() {
                continue;
            }
            let r = rect(tx, 71, 65, 36);
            if t == p.tab {
                self.c.fill(r, PANEL);
                self.c.fill(rect(tx, 105, r.w, 2), MINT);
                self.c.center(r, t.label(), Bold, MINT);
                self.hits.push((r, Action::Files));
            } else {
                self.link(r, t.label(), Action::Tab(t))
            }
            tx += 69;
        }
        let section = rect(tx + 4, 72, line - tx - 14, 34);
        let title = format!("{}{}", if app.dirty() { "* " } else { "" }, p.label);
        let dropdown = b.pages.iter().filter(|file| file.tab == p.tab).count() > 1;
        if dropdown {
            self.button(section, &format!("{title}    ▾"), Action::Files, 0)
        } else {
            self.c
                .right(section, &title, Mono, if app.dirty() { FIRE } else { SUB })
        }
        if p.tab == Tab::Tiles {
            if let Some(t) = &p.art {
                self.atlas(
                    rect(19, 115, line - 30, y - 117),
                    t,
                    app.last.as_ref().map(|v| &v.colors),
                );
            }
        } else if let Some(scene) = &p.scene
            && let Some(chr) = b
                .pages
                .iter()
                .find(|a| a.label == "tiles.chr")
                .and_then(|p| p.art.as_ref())
        {
            let fallback = [[0x000000, 0x286A95, 0x60CDD4, 0xFFFFFF]; 8];
            self.scene(
                rect(19, 115, line - 30, y - 117),
                scene,
                chr,
                app.last.as_ref().map_or(&fallback, |v| &v.colors),
            );
        } else {
            let at = editor(w);
            self.c.fill(rect(19, 115, 54, y - 117), NAV);
            let first = w.first_line();
            let (caret, _) = w.caret();
            let lines = w.count();
            for i in 0.. {
                let row = first + i + 1;
                let yy = at.y + w.units(i as i32 * w.line_height);
                if yy >= at.y + at.h - 13 || row > lines {
                    break;
                }
                let height = w.units(w.line_height);
                self.c.right(
                    rect(20, yy, 43, height),
                    &row.to_string(),
                    Mono,
                    if row == caret { MINT } else { SOFT },
                );
            }
        }
        self.side(w, app);
        let status = rect(18, w.h - 96, w.w - 36, 66);
        self.c.fill(status, PANEL);
        self.c.fill(
            rect(18, status.y, 4, 66),
            if !app.good {
                RED
            } else if app.job.is_some() {
                FIRE
            } else {
                MINT
            },
        );
        self.c.text(
            rect(34, status.y + 4, status.w - 28, 28),
            &app.title,
            Bold,
            if app.good { INK } else { RED },
        );
        self.c.text(
            rect(34, status.y + 31, status.w - 28, 28),
            &app.details,
            Mono,
            SUB,
        );
        if app.failure.is_some() {
            self.hits.push((status, Action::Locate));
        }
        self.c.text(rect(20,w.h-30,w.w-300,28),"Ctrl S  Save      Ctrl B  Build      F5  Play      F6  Debug      F7  Test      F1  Guide",Small,SOFT);
        let note = if let Some(t) = &p.art {
            format!("Tile {} of {}", t.index + 1, t.len())
        } else if let Some(scene) = &p.scene {
            format!(
                "BG  ${:02X}   /   Palette {}",
                scene.tile,
                scene.palette + 1
            )
        } else {
            let (l, c) = w.caret();
            format!("Ln {l}   Col {c}    /    UTF-8")
        };
        self.c
            .right(rect(w.w - 260, w.h - 30, 239, 28), &note, Mono, SUB);
    }
    fn side(&mut self, w: &Window, app: &App) {
        let x = w.w - 311;
        let width = 290;
        self.c.text(rect(x, 72, 122, 36), "CARTRIDGE", Label, SUB);
        self.link(rect(x + 122, 72, 70, 35), "Reload", Action::Reload);
        self.link(rect(x + 210, 72, 39, 35), "A−", Action::Zoom(-1));
        self.link(rect(x + 251, 72, 39, 35), "A+", Action::Zoom(1));
        let height = w.h - 220;
        let top = 114;
        self.c.panel(rect(x, top, width, height), PANEL, EDGE);
        let size = ((height - 151) * 16 / 15).clamp(155, 256);
        let display = rect(x + (width - size) / 2, top + 16, size, size * 15 / 16);
        self.c.fill(display, PAPER);
        if let Some(img) = app.last.as_ref().and_then(|d| d.image.as_ref()) {
            self.c.image(display, img);
            self.hits.push((display, Action::Job(Job::Play)))
        } else {
            self.c.center(
                display,
                if app.job.is_some() {
                    "Starting…"
                } else {
                    "No preview"
                },
                Body,
                SUB,
            )
        }
        let y = display.y + display.h + 9;
        self.c.text(
            rect(x + 17, y, width - 34, 21),
            if app.dirty() || app.failure.is_some() {
                "LAST BUILD"
            } else {
                "FRAME 32"
            },
            Label,
            SOFT,
        );
        if let Some(data) = &app.last {
            let r = &data.report;
            let name = match r["target"]["mapper"].as_u64() {
                Some(0) => "NROM".into(),
                Some(4) => "MMC3".into(),
                Some(n) => format!("Mapper {n}"),
                None => String::new(),
            };
            let region = r["target"]["region"]
                .as_str()
                .unwrap_or("NES")
                .to_ascii_uppercase();
            self.c.right(
                rect(x + 16, y, width - 32, 21),
                &format!("{name}   /   {region}"),
                Label,
                MINT,
            );
            for (i, (kind, used, free)) in [
                ("PRG", "prg_used", "prg_free"),
                ("CHR", "chr_used", "chr_free"),
            ]
            .into_iter()
            .enumerate()
            {
                let yy = y + 32 + i as i32 * 35;
                let n = r[used].as_u64().unwrap_or(0);
                let all = n + r[free].as_u64().unwrap_or(0);
                self.c.text(rect(x + 17, yy, 45, 18), kind, Label, SUB);
                self.c.right(
                    rect(x + 56, yy, width - 74, 18),
                    &format!("{n} / {all} B"),
                    Mono,
                    INK,
                );
                self.c.fill(rect(x + 17, yy + 22, width - 34, 4), EDGE);
                if let Some(filled) = ((width - 34) as u64 * n).checked_div(all) {
                    self.c.fill(
                        rect(x + 17, yy + 22, filled as i32, 4),
                        if i == 0 { MINT } else { SKY },
                    )
                }
            }
            let end = top + height;
            if end - y >= 136 {
                self.c.text(
                    rect(x + 17, y + 103, width - 34, 26),
                    &format!("Free   {} B RAM   /   {} B ZP", r["ram_free"], r["zp_free"]),
                    Mono,
                    SUB,
                );
            }
            if end - y >= 204 {
                self.c.fill(rect(x + 18, y + 141, width - 36, 1), EDGE);
                self.c.text(
                    rect(x + 17, y + 150, width - 34, 23),
                    "Arrows   Move        X   A        Z   B",
                    Body,
                    INK,
                );
                self.c.text(
                    rect(x + 17, y + 174, width - 34, 22),
                    "Enter   Start     Tab   Probe     Esc   Exit",
                    Small,
                    SUB,
                );
            }
        }
    }

    fn scene(&mut self, b: Box2, s: &Scene, atlas: &Atlas, colors: &[[u32; 4]; 8]) {
        let scale = ((b.h - 93) / 30).min((b.w - 225) / 32).clamp(9, 19);
        let board = rect(b.x + 18, b.y + 52, scale * 32, scale * 30);
        self.button(
            rect(board.x, b.y + 10, 54, 30),
            "Tiles",
            Action::SceneTool(false),
            if !s.attributes { SKY } else { 0 },
        );
        self.button(
            rect(board.x + 58, b.y + 10, 62, 30),
            "Colors",
            Action::SceneTool(true),
            if s.attributes { SKY } else { 0 },
        );
        self.button(
            rect(board.x + 124, b.y + 10, 48, 30),
            "Grid",
            Action::Grid,
            if s.grid { MINT } else { 0 },
        );
        self.button(
            rect(board.x + board.w - 111, b.y + 10, 53, 30),
            "Undo",
            Action::Undo(false),
            0,
        );
        self.button(
            rect(board.x + board.w - 54, b.y + 10, 54, 30),
            "Redo",
            Action::Undo(true),
            0,
        );
        self.c.image(board, &s.image(atlas, colors));
        if s.grid {
            let step = if s.attributes { scale * 2 } else { scale };
            for x in (0..board.w).step_by(step as usize) {
                self.c.fill(rect(board.x + x, board.y, 1, board.h), EDGE)
            }
            for y in (0..board.h).step_by(step as usize) {
                self.c.fill(rect(board.x, board.y + y, board.w, 1), EDGE)
            }
        }
        self.hits.push((board, Action::EditPixels));
        self.c.text(
            rect(board.x, board.y + board.h + 6, board.w, 23),
            if s.attributes {
                "Paint a color group per 2 × 2 tiles."
            } else {
                "Left paints. Right picks a tile and color group."
            },
            Small,
            SUB,
        );
        let start = board.x + board.w + 18;
        let cell = ((b.x + b.w - start - 18) / 16)
            .min((b.h - 188) / 16)
            .clamp(8, 19);
        let width = cell * 16;
        let x = (start + b.x + b.w - width) / 2 - 6;
        let y = board.y;
        self.c.text(
            rect(x, b.y + 11, width, 26),
            &format!("BACKGROUND   /   ${:02X}", s.tile),
            Label,
            MINT,
        );
        let mut pixels = vec![0; 128 * 128];
        for i in 0..256 {
            for dy in 0..8 {
                for dx in 0..8 {
                    let offset = (i / 16 * 8 + dy) * 128 + i % 16 * 8 + dx;
                    pixels[offset] = colors[s.palette][atlas.pixel(i + 256, dx, dy)];
                }
            }
        }
        self.c.image(
            rect(x, y, width, width),
            &Image {
                w: 128,
                h: 128,
                pixels,
            },
        );
        for i in 0..256 {
            let tile = rect(
                x + (i % 16) as i32 * cell,
                y + (i / 16) as i32 * cell,
                cell,
                cell,
            );
            self.hits.push((tile, Action::Select(i)));
            if i == s.tile || self.over == Some(Action::Select(i)) {
                let color = if i == s.tile { FIRE } else { INK };
                self.c.fill(rect(tile.x, tile.y, cell, 1), color);
                self.c.fill(rect(tile.x, tile.y + cell - 1, cell, 1), color);
                self.c.fill(rect(tile.x, tile.y, 1, cell), color);
                self.c.fill(rect(tile.x + cell - 1, tile.y, 1, cell), color);
            }
        }
        let y = y + width + 7;
        self.c
            .text(rect(x, y, width, 24), "COLOR GROUPS", Label, SUB);
        for (i, pal) in colors.iter().take(4).enumerate() {
            let strip = rect(x, y + 25 + i as i32 * 24, width, 21);
            self.c.fill(strip, if s.palette == i { MINT } else { EDGE });
            self.c.center(
                rect(x, strip.y, 22, 21),
                &(i + 1).to_string(),
                Label,
                if s.palette == i { PAPER } else { INK },
            );
            let step = (width - 24) / 4;
            for (j, c) in pal.iter().enumerate() {
                self.c
                    .fill(rect(x + 22 + j as i32 * step, strip.y + 2, step, 17), *c);
            }
            self.hits.push((strip, Action::Color(i as u8)));
        }
    }

    fn atlas(&mut self, b: Box2, t: &Atlas, actual: Option<&[[u32; 4]; 8]>) {
        let ink = [
            [0x030303, 0x1455d9, 0x41cce0, 0xffffff],
            [0x0c1020, 0xa05220, 0xffad27, 0xffec91],
            [0x180a29, 0x972024, 0xe54d4b, 0xffad8a],
            [0x030303, 0x545454, 0xaeaeae, 0xffffff],
        ][t.palette];
        let ink = actual
            .map(|colors| {
                colors[if t.index < 256 {
                    4 + t.palette
                } else {
                    t.palette
                }]
            })
            .filter(|p| p.iter().any(|v| *v != p[0]))
            .unwrap_or(ink);
        let size = ((b.h - 161).min(b.w / 2 - 38) / 16).clamp(10, 20) * 16;
        let x = b.x + (b.w / 2 - size) / 2;
        let y = b.y + 51;
        let x2 = x + b.w / 2;
        let row = t.index / 256;
        let page = row * 256;
        let scale = size / 8;
        self.c.text(
            rect(x, b.y + 9, size, 31),
            &format!("TILE  {:03}    /    \u{24}{:02X}", t.index, t.index % 256),
            Label,
            MINT,
        );
        self.c.text(
            rect(x2, b.y + 9, size - 85, 31),
            &format!("PAGE  {} / {}", row + 1, t.len().div_ceil(256)),
            Label,
            SUB,
        );
        if page != 0 {
            self.button(
                rect(x2 + size - 72, b.y + 9, 32, 30),
                "‹",
                Action::Sheet(-1),
                0,
            )
        }
        if page + 256 < t.len() {
            self.button(
                rect(x2 + size - 34, b.y + 9, 32, 30),
                "›",
                Action::Sheet(1),
                0,
            )
        }
        let grid = rect(x, y, size, size);
        self.hits.push((grid, Action::EditPixels));
        self.c.fill(grid, EDGE);
        for yy in 0..8 {
            for xx in 0..8 {
                let v = t.pixel(t.index, xx, yy);
                self.c.fill(
                    rect(
                        x + xx as i32 * scale,
                        y + yy as i32 * scale,
                        scale - 1,
                        scale - 1,
                    ),
                    ink[v],
                );
            }
        }
        let mut pixels = vec![0x0B111D; 128 * 128];
        for i in page..(page + 256).min(t.len()) {
            let left = (i % 16) * 8;
            let top = ((i % 256) / 16) * 8;
            for yy in 0..8 {
                for xx in 0..8 {
                    pixels[128 * (top + yy) + left + xx] = ink[t.pixel(i, xx, yy)]
                }
            }
        }
        let sheet = rect(x2, y, size, size);
        self.c.image(
            sheet,
            &Image {
                w: 128,
                h: 128,
                pixels,
            },
        );
        let cell = size / 16;
        for i in page..(page + 256).min(t.len()) {
            let tile = rect(
                x2 + (i % 16) as i32 * cell,
                y + ((i % 256) / 16) as i32 * cell,
                cell,
                cell,
            );
            self.hits.push((tile, Action::Select(i)));
            if i == t.index || self.over == Some(Action::Select(i)) {
                let color = if i == t.index { FIRE } else { INK };
                self.c.fill(rect(tile.x, tile.y, cell, 2), color);
                self.c.fill(rect(tile.x, tile.y + cell - 2, cell, 2), color);
                self.c.fill(rect(tile.x, tile.y, 2, cell), color);
                self.c.fill(rect(tile.x + cell - 2, tile.y, 2, cell), color);
            }
        }
        let row = y + size + 12;
        for (i, color) in ink.into_iter().enumerate() {
            let spot = rect(x + i as i32 * (size / 4), row, size / 4 - 4, 34);
            self.c
                .fill(spot, if i == t.ink as usize { FIRE } else { EDGE });
            self.c.fill(spot.inset(3), color);
            self.c.center(
                spot,
                &(i + 1).to_string(),
                Label,
                if i < 2 { INK } else { PAPER },
            );
            self.hits.push((spot, Action::Color(i as u8)));
        }
        self.button(
            rect(x2, row, size, 34),
            "Cycle preview colors",
            Action::Palette,
            0,
        );
        let row = row + 44;
        self.button(
            rect(x, row, size / 2 - 4, 31),
            "Undo",
            Action::Undo(false),
            0,
        );
        self.button(
            rect(x + size / 2, row, size / 2 - 4, 31),
            "Redo",
            Action::Undo(true),
            0,
        );
        self.button(
            rect(x2, row, size / 2 - 4, 31),
            "Flip X",
            Action::Flip(false),
            0,
        );
        self.button(
            rect(x2 + size / 2, row, size / 2, 31),
            "Flip Y",
            Action::Flip(true),
            0,
        );
        if row + 61 < b.y + b.h {
            self.c.text(rect(x,row+37,b.w-32,24),"Paint with the left button. Right erases. 1 – 4 select ink. Arrow keys choose a tile.",Small,SUB);
        }
        if row + 94 < b.y + b.h {
            self.c.text(
                rect(x, row + 62, b.w - 38, 23),
                "CHR stores color indices. Change the in-game palette in your game source.",
                Small,
                SUB,
            );
        }
    }
}

impl App {
    pub(super) fn draw(&mut self, w: &Window, c: &Canvas<'_>) {
        let mut ui = Ui {
            c,
            over: self.hover,
            hits: Vec::new(),
        };
        c.fill(rect(0, 0, w.w + 2, w.h + 2), BG);
        ui.header(w, self);
        if self.home {
            ui.welcome(w, self)
        } else if let Some(b) = &self.book {
            ui.panel(w, self, b)
        }
        self.hits = ui.hits;
    }
}
