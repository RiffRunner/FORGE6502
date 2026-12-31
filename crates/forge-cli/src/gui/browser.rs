//! Browse the build's source text independently of the execution cursor.
//! Only an actual mapped instruction can become a run or breakpoint target.
use super::*;
use std::ops::Bound::{Excluded, Included};

pub(super) const SOURCE_PAGE: usize = STACK_PAGE + 1;
const ROWS: usize = 17;
const TOP: usize = 162;
const STEP: usize = 17;
const WIDTH_TEXT: usize = 63;
const LINE_LIMIT: usize = 100_000;
const BUTTONS: [(&str, Key); 8] = [
    ("F7 File-", Key::F7),
    ("F8 File+", Key::F8),
    ("[ Prev", Key::LeftBracket),
    ("] Next", Key::RightBracket),
    ("T Find", Key::T),
    ("B Stop", Key::B),
    ("G Run", Key::G),
    ("ASM", Key::Enter),
];

#[derive(Default, Clone, Copy)]
pub(super) struct Browser {
    pub(super) pos: Position,
    first: usize,
    column: usize,
    slot: usize,
}

impl Listing {
    fn nearby(&self, pos: Position, forward: bool) -> Option<Position> {
        if forward {
            self.by_line
                .range((Excluded(pos), Included((pos.0, usize::MAX))))
                .next()
                .map(|(&p, _)| p)
        } else {
            self.by_line
                .range((pos.0, 0)..pos)
                .next_back()
                .map(|(&p, _)| p)
        }
    }

    pub(super) fn no_code(&self, pos: Position) -> String {
        let prev = self.nearby(pos, false);
        let next = self.nearby(pos, true);
        let hint = match (prev, next) {
            (Some((_, a)), Some((_, b))) => format!("Linked lines nearby are {a} and {b}."),
            (Some((_, a)), None) => format!("The last linked line is {a}."),
            (None, Some((_, b))) => format!("The first linked line is {b}."),
            _ => "This file has no linked instructions.".into(),
        };
        format!("No linked code at {}. {hint}", self.line_name(pos))
    }

    fn extent(&self, file: usize) -> usize {
        let linked = self
            .by_line
            .range((file, 0)..=(file, usize::MAX))
            .next_back()
            .map_or(0, |(p, _)| p.1);
        self.source
            .get(&file)
            .map_or(0, Vec::len)
            .max(linked)
            .clamp(1, LINE_LIMIT)
    }
}

impl Probe {
    pub(super) fn open_index(
        &mut self,
        m: &Machine,
        pos: Position,
        prefer: Option<Site>,
    ) -> Result<(), String> {
        let (file, line) = pos;
        if file >= self.listing.files.len() {
            return Err(
                "No source files in this map. Keep the matching .debug.json with the ROM.".into(),
            );
        }
        self.listing.read_file(file);
        let count = self.listing.extent(file);
        if !(1..=count).contains(&line) {
            return Err(format!("Choose a line between 1 and {count}."));
        }
        let mut first = self.browser.first.max(1);
        if self.page != SOURCE_PAGE
            || self.browser.pos.0 != file
            || !(first..first + ROWS).contains(&line)
        {
            first = line
                .saturating_sub(ROWS / 2)
                .clamp(1, count.saturating_sub(ROWS - 1).max(1));
        }
        let slot = self
            .listing
            .by_line
            .get(&pos)
            .and_then(|sites| {
                sites
                    .iter()
                    .position(|&s| Some(s) == prefer)
                    .or_else(|| sites.iter().position(|&s| Listing::active(m, s)))
            })
            .unwrap_or(0);
        self.page = SOURCE_PAGE;
        self.browser = Browser {
            pos,
            first,
            column: 0,
            slot,
        };
        let notice = if self.listing.drift.contains_key(&file) {
            "Source changed since the build. Rebuild or use linked addresses.".into()
        } else if !self.listing.by_line.contains_key(&pos) {
            self.listing.no_code(pos)
        } else {
            "Arrows scroll. [ ] linked line. , . instruction. E condition. Enter assembly.".into()
        };
        self.pause(notice);
        Ok(())
    }

    pub(super) fn browse_line(&mut self, m: &Machine, pos: Position) -> Result<(), String> {
        self.open_index(m, pos, Some(Site::here(m)))
    }

    pub(super) fn browse(&mut self, m: &Machine, arg: &str) -> Result<(), String> {
        let pc = self.cursor(m);
        let here = self.listing.location(pc);
        let active = if self.page == SOURCE_PAGE {
            Some(self.browser.pos)
        } else {
            here
        };
        let pos = if arg.is_empty() {
            active.unwrap_or((0, 1))
        } else if let Some((name, n)) = arg.rsplit_once(':')
            && n.bytes().all(|v| v.is_ascii_digit())
        {
            let line = n.parse().map_err(|_| "Use a decimal line number")?;
            let file = if name.is_empty() {
                active.ok_or("Specify file.ax:line")?.0
            } else {
                self.listing.file_id(name)?
            };
            (file, line)
        } else {
            (self.listing.file_id(arg)?, 1)
        };
        self.open_index(m, pos, Some(pc))
    }

    /// A shorthand target in the browser belongs to the displayed file
    /// even if its current line was removed by optimization.
    pub(super) fn command_target(&mut self, m: &Machine, arg: &str) -> Result<Target, String> {
        if self.page == SOURCE_PAGE && arg.starts_with(':') {
            let qualified = format!("#{}{arg}", self.browser.pos.0 + 1);
            self.listing.target(&qualified, Site::here(m))
        } else {
            self.listing.target(arg, self.cursor(m))
        }
    }

    fn browser_target(&mut self) -> Result<Site, String> {
        let pos = self.browser.pos;
        self.listing.check_revision(pos)?;
        self.listing
            .by_line
            .get(&pos)
            .and_then(|v| v.get(self.browser.slot))
            .copied()
            .ok_or_else(|| self.listing.no_code(pos))
    }

    pub(super) fn source_find(&mut self, m: &Machine, arg: &str) -> Result<(), String> {
        if self.page != SOURCE_PAGE {
            self.browse(m, "")?;
        }
        let (file, line) = self.browser.pos;
        self.listing.check_revision((file, line))?;
        if !arg.is_empty() {
            if arg.len() > 192 {
                return Err("Search text exceeds 192 bytes".into());
            }
            self.find = arg.to_owned();
        }
        if self.find.is_empty() {
            self.command = Some("find ".into());
            self.caret = 5;
            return Ok(());
        }
        let needle = self.find.to_ascii_lowercase();
        let Some(lines) = self
            .listing
            .source
            .get(&file)
            .filter(|lines| !lines.is_empty())
        else {
            return Err("No matching source text is available for this file".into());
        };
        let (n, col) = (line..lines.len())
            .chain(0..line.min(lines.len()))
            .find_map(|i| {
                lines[i]
                    .to_ascii_lowercase()
                    .find(&needle)
                    .map(|at| (i + 1, lines[i][..at].chars().count()))
            })
            .ok_or("Text not found in the current source file")?;
        self.open_index(m, (file, n), Some(Site::here(m)))?;
        self.browser.column = if col < WIDTH_TEXT {
            0
        } else {
            col.saturating_sub(12)
        };
        self.notice = format!("Found on line {n}. T repeats, /find text changes the search.");
        Ok(())
    }

    pub(super) fn browser_key(&mut self, m: &Machine, key: Key) -> Result<bool, String> {
        let pos = self.browser.pos;
        let (file, line) = pos;
        let count = self.listing.extent(file);
        match key {
            Key::PageUp | Key::PageDown | Key::Up | Key::Down | Key::End => {
                let n = match key {
                    Key::Up => line.saturating_sub(1),
                    Key::Down => line + 1,
                    Key::PageUp => line.saturating_sub(ROWS),
                    Key::PageDown => line + ROWS,
                    _ => count,
                }
                .clamp(1, count);
                self.browse_line(m, (file, n))?;
            }
            Key::Home => {
                let site = Site::here(m);
                let pos = self
                    .listing
                    .location(site)
                    .ok_or("The current PC has no source mapping.")?;
                self.open_index(m, pos, Some(site))?;
            }
            Key::Right | Key::Left => {
                let width = self
                    .listing
                    .source
                    .get(&file)
                    .and_then(|s| s.get(line - 1))
                    .map_or(0, |s| s.chars().count());
                let col = self.browser.column;
                self.browser.column = if key == Key::Right {
                    (col + 20).min(width.saturating_sub(WIDTH_TEXT))
                } else {
                    col.saturating_sub(20)
                };
            }
            Key::RightBracket | Key::LeftBracket => {
                let next = self
                    .listing
                    .nearby(pos, key == Key::RightBracket)
                    .ok_or("No more linked instructions in this direction in the current file.")?;
                self.browse_line(m, next)?;
            }
            Key::F7 | Key::F8 => {
                let count = self.listing.files.len();
                let offset = if key == Key::F8 { 1 } else { count - 1 };
                self.browse_line(m, ((file + offset) % count, 1))?;
            }
            Key::Comma | Key::Period => {
                self.browser_target()?;
                let sites = &self.listing.by_line[&pos];
                let offset = if key == Key::Period {
                    1
                } else {
                    sites.len() - 1
                };
                self.browser.slot = (self.browser.slot + offset) % sites.len();
                self.notice =
                    "Enter opens this exact instruction. F9 toggles an instruction breakpoint."
                        .into();
            }
            Key::B | Key::G | Key::Enter | Key::F9 | Key::E => {
                let site = self.browser_target()?;
                let name = self.listing.line_name(pos);
                match key {
                    Key::B => self.add_break(Target::Line(pos), name, None, None)?,
                    Key::F9 => self.add_break(
                        Target::Linked(site),
                        format!("{:04X}", site.pc),
                        None,
                        None,
                    )?,
                    Key::E => {
                        let command = self
                            .breaks
                            .iter()
                            .enumerate()
                            .find(|(_, b)| b.target == Target::Line(pos))
                            .map(|(i, b)| {
                                format!(
                                    "edit B{} break {name} if {}",
                                    i + 1,
                                    b.raw.as_deref().unwrap_or("")
                                )
                            })
                            .unwrap_or_else(|| format!("break {name} if "));
                        self.caret = command.len();
                        self.command = Some(command);
                        self.notice = "Edit the source condition. Esc cancels.".into();
                    }
                    Key::G => self.begin(m, Goal::Until(Target::Line(pos))),
                    _ => {
                        self.select_pane(0);
                        self.cursor = Some(site);
                        self.notice = format!(
                            "{name} at {:04X}. G runs to this specific instruction.",
                            site.pc
                        );
                    }
                }
            }
            Key::T => self.source_find(m, "")?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub(super) fn browser_click(&mut self, m: &Machine, x: usize, y: usize) -> Result<(), String> {
        if (TOP..TOP + ROWS * STEP).contains(&y) {
            let file = self.browser.pos.0;
            let n = self.browser.first + (y - TOP) / STEP;
            if n <= self.listing.extent(file) {
                self.browse_line(m, (file, n))?;
                if x < X + 61 {
                    self.browser_key(m, Key::B)?;
                }
            }
        } else if (521..549).contains(&y)
            && let Some((_, key)) = BUTTONS.get((x - X) / 76)
        {
            self.browser_key(m, *key)?;
        } else if (458..480).contains(&y) {
            self.browser_key(m, if x < X + 95 { Key::Comma } else { Key::Period })?;
        }
        Ok(())
    }
}

impl Display {
    pub(super) fn file_view(&mut self, p: &Probe, m: &Machine) {
        let Browser {
            pos,
            first,
            column,
            slot,
        } = p.browser;
        let (file, line) = pos;
        let listing = &p.listing;
        let lines = listing.source.get(&file).map_or(&[][..], Vec::as_slice);
        let drift = listing.drift.get(&file);
        let quality = if drift.is_some() {
            "CHANGED"
        } else if lines.is_empty() {
            "NO TEXT"
        } else if listing.checksums.contains_key(&file) {
            "MATCH"
        } else {
            "UNCHECKED"
        };
        self.text(
            X,
            BODY + 4,
            CYAN,
            clip(
                &format!(
                    "#{} / {}   {}",
                    file + 1,
                    listing.files.len(),
                    listing.file_caption(file)
                ),
                59,
            ),
        );
        self.text(
            X + 522,
            BODY + 4,
            if quality == "MATCH" { MINT } else { GOLD },
            quality,
        );
        self.text(
            X,
            BODY + 23,
            MUTED,
            format!(
                "Line {line}/{}   Column {}    [ ] linked line    Home current PC",
                listing.extent(file),
                column + 1
            ),
        );
        let here = listing.location(Site::here(m));
        let show = listing.extent(file);
        for i in 0..ROWS {
            let n = first + i;
            if n > show {
                break;
            }
            let y = TOP + i * STEP;
            let location = (file, n);
            let linked = listing.by_line.contains_key(&location);
            let selected = n == line;
            if selected {
                self.rect(X - 4, y, 610, 16, SELECT);
            }
            self.text(
                X,
                y + 4,
                if selected { MINT } else { MUTED },
                format!("{n:>6}"),
            );
            if let Some(b) = p.breaks.iter().find(|b| b.target == Target::Line(location)) {
                self.rect(X + 50, y + 4, 8, 8, if b.enabled { RED } else { FAINT });
            } else if linked {
                self.rect(X + 52, y + 6, 4, 4, MINT);
            }
            if here == Some(location) {
                self.text(X + 63, y + 4, MINT, ">");
            }
            let text = lines.get(n - 1).map_or_else(String::new, |s| {
                s.chars().skip(column).take(WIDTH_TEXT).collect()
            });
            self.text(
                X + 78,
                y + 4,
                if selected || linked { INK } else { MUTED },
                text,
            );
        }
        self.rect(X - 4, 455, 610, 1, EDGE);
        if let Some(&actual) = drift {
            self.text(
                X,
                467,
                RED,
                format!(
                    "Source checksum {actual:08x} differs from {:08x}. Rebuild to view.",
                    listing.checksums[&file]
                ),
            );
        } else if let Some(sites) = listing.by_line.get(&pos)
            && let Some(&site) = sites.get(slot)
        {
            let instruction = &listing.code[&site];
            let stopped = p.breaks.iter().find(|b| b.target == Target::Linked(site));
            let state = if !Listing::active(m, site) {
                "inactive"
            } else {
                "active"
            };
            self.text(
                X,
                467,
                if stopped.is_some_and(|b| b.enabled) {
                    RED
                } else {
                    CYAN
                },
                clip(
                    &format!(
                        "< {}/{} >  {:04X} bank {} {}   {}   {} cyc",
                        slot + 1,
                        sites.len(),
                        site.pc,
                        instruction.bank,
                        state,
                        instruction.text,
                        instruction.cycles
                    ),
                    75,
                ),
            );
        } else {
            self.text(
                X,
                467,
                GOLD,
                "No instruction here. May be a declaration, comment or removed code.",
            );
        }
        self.text(
            X,
            487,
            MUTED,
            "B line stop    E condition    F9 instruction stop    , . cycle sites",
        );
        self.text(
            X,
            504,
            MUTED,
            "Left/Right scroll text    /find text    T repeat    F6 close",
        );
        for (i, (name, _)) in BUTTONS.iter().enumerate() {
            let x = X + i * 76;
            self.rect(x, 521, 71, 28, INSET);
            self.text(
                x + (71 - name.len() * 8) / 2,
                531,
                if i == 6 { MINT } else { INK },
                name,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mapped() -> (Machine, Probe) {
        let mut rom = vec![0xea; 16 + 0x4000];
        rom[..16].fill(0);
        rom[..5].copy_from_slice(b"NES\x1a\x01");
        rom[16 + 0x3ffc..16 + 0x3ffe].copy_from_slice(&[0, 0x80]);
        let m = Machine::new(&rom).unwrap();
        let embedded = "std/nes.ax";
        let crc = crc32fast::hash(crate::project::embedded(embedded).unwrap().as_bytes());
        let mut p = Probe::new(
            true,
            &json!({
                "source_crc32":{(embedded):crc},
                "instructions":[[16,0,32768,"game test.ax",2,"NOP",2],[17,0,32769,"game test.ax",2,"NOP",2],
                    [18,0,32770,"game test.ax",12,"NOP",2]]
            }),
        );
        let mut lines = (1..=56).map(|n| format!("Line {n}")).collect::<Vec<_>>();
        lines[2] = "// Mixed text é".into();
        lines[50] = format!("{}Mixed Text", "é".repeat(88));
        p.listing.source.insert(0, lines);
        (m, p)
    }

    #[test]
    fn file_ids_include_unlinked_sources_and_search_wraps_by_character() {
        let (mut m, mut p) = mapped();
        assert_eq!(p.listing.files, ["game test.ax", "std/nes.ax"]);
        p.execute(&mut m, "source game test.ax:4").unwrap();
        assert_eq!(p.browser.pos, (0, 4));
        assert!(p.notice.contains("2 and 12"));
        p.execute(&mut m, "find mixed text").unwrap();
        assert_eq!((p.browser.pos.1, p.browser.column), (51, 76));
        p.action(&mut m, Key::Left).unwrap();
        assert_eq!(p.browser.column, 56);
        p.action(&mut m, Key::T).unwrap();
        assert_eq!((p.browser.pos.1, p.browser.column), (3, 0));
        p.action(&mut m, Key::PageDown).unwrap();
        assert_eq!(p.browser.pos.1, 20);
        p.action(&mut m, Key::End).unwrap();
        assert_eq!(p.browser.pos.1, 56);
        p.navigate(&m, -1);
        assert_eq!(p.browser.pos.1, 55);
        p.action(&mut m, Key::F8).unwrap();
        assert_eq!(p.browser.pos, (1, 1));
        assert!(!p.listing.source[&1].is_empty());
        assert!(
            p.execute(&mut m, "until :2")
                .unwrap_err()
                .contains("no linked instructions")
        );
        p.execute(&mut m, "source #2:2").unwrap();
        assert_eq!(p.browser.pos, (1, 2));
        p.action(&mut m, Key::F7).unwrap();
        p.action(&mut m, Key::Home).unwrap();
        assert_eq!(p.browser.pos, (0, 2));
        assert!(p.execute(&mut m, "source :0").is_err());
        assert!(p.execute(&mut m, "source :18446744073709551615").is_err());
        assert!(p.execute(&mut m, "source #99").is_err());
        assert!(p.execute(&mut m, "find unknown").is_err());
        assert!(p.execute(&mut m, "source :57").is_err());
        assert_eq!(p.browser.pos, (0, 2));
        assert_eq!(m.instructions(), 0);
        Display::new().paint(&mut p, &mut m);
    }

    #[test]
    fn selecting_an_instruction_within_a_line_survives_switching_back_to_code() {
        let (mut m, mut p) = mapped();
        p.action(&mut m, Key::F6).unwrap();
        p.handle_click(&mut m, X + 52, TOP + STEP).unwrap();
        assert_eq!(p.breaks[0].target, Target::Line((0, 2)));
        p.action(&mut m, Key::Period).unwrap();
        let site = Site::at(&m, 0x8001);
        p.action(&mut m, Key::F9).unwrap();
        assert_eq!(p.breaks[1].target, Target::Linked(site));
        p.handle_click(&mut m, X + 548, 530).unwrap();
        assert_eq!(p.page, 0);
        assert_eq!(p.cursor(&m), site);
        p.action(&mut m, Key::F6).unwrap();
        assert_eq!(p.browser.slot, 1);
        p.action(&mut m, Key::Comma).unwrap();
        assert_eq!(p.browser.slot, 0);
        p.action(&mut m, Key::B).unwrap();
        p.action(&mut m, Key::Space).unwrap();
        p.advance(&mut m, [0; 2]).unwrap();
        assert!(p.goal == Goal::Paused);
        assert_eq!(Site::here(&m), site);
        assert_eq!(m.instructions(), 1);
        assert!(p.notice.starts_with("Breakpoint"));
    }
}
