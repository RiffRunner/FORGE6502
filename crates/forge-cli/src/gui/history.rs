//! Recent mapped statements and their exact observed physical entry points.
//! Selecting an entry is read-only. Rewind goes through the normal replay path.
use super::*;
use reverse::Visit;

pub(super) const HISTORY_PAGE: usize = SOURCE_PAGE + 1;
const TOP: usize = 164;
const ROWS: usize = 15;
const STEP: usize = 18;
const ACTIONS: [(&str, Key); 5] = [
    ("F6 Source", Key::F6),
    ("A Assembly", Key::A),
    ("B Break", Key::B),
    ("T Earlier", Key::T),
    ("Enter Rewind", Key::Enter),
];

impl Probe {
    pub(super) fn visit_site(&self) -> Option<Site> {
        self.timeline.visit(self.selected_visit).map(Visit::site)
    }

    fn visit_position(&self, index: usize) -> Option<Position> {
        self.listing.location(self.timeline.visit(index)?.site())
    }

    fn previous_visit(&self, pos: Position, start: usize) -> Result<usize, String> {
        (start..self.timeline.visits())
            .find(|&i| self.visit_position(i) == Some(pos))
            .ok_or_else(|| {
                format!(
                    "No earlier entry for {} in retained history.",
                    self.listing.line_name(pos)
                )
            })
    }

    fn axiom_visit(&self, start: usize, older: bool) -> Result<usize, String> {
        let matches = |&i: &usize| {
            self.visit_position(i)
                .is_some_and(|(file, _)| self.listing.linked_axiom[file])
        };
        if older {
            (start..self.timeline.visits()).find(matches)
        } else {
            (0..start.min(self.timeline.visits())).rev().find(matches)
        }
        .ok_or_else(|| "No AXIOM entry in that direction within retained history.".to_owned())
    }

    pub(super) fn back_axiom(&mut self, m: &mut Machine) -> Result<(), String> {
        self.rewind_visit(m, self.axiom_visit(0, true)?)
    }

    pub(super) fn history_command(
        &mut self,
        m: &mut Machine,
        rewind: bool,
        mut args: std::str::SplitAsciiWhitespace<'_>,
    ) -> Result<(), String> {
        let arg = args.next();
        if args.next().is_some() {
            return Err("Use history or back history with one optional index or file:line.".into());
        }
        let index = match arg {
            None => 0,
            Some("ax") => self.axiom_visit(0, true)?,
            Some(spec) if spec.contains(':') => {
                let Target::Line(pos) = self.command_target(m, spec)? else {
                    return Err("Use file:line".into());
                };
                self.previous_visit(pos, 0)?
            }
            Some(s) => s
                .parse::<usize>()
                .map_err(|_| "Use a decimal history index or file:line.")?,
        };
        if rewind {
            return self.rewind_visit(m, index);
        }
        if arg.is_some() && self.timeline.visit(index).is_none() {
            return Err("No source entry at that index in retained history.".into());
        }
        self.history_table(index);
        Ok(())
    }

    pub(super) fn history_table(&mut self, index: usize) {
        self.selected_visit = index.min(self.timeline.visits().saturating_sub(1));
        self.page = HISTORY_PAGE;
        self.pause("Index 0 newest. Left/Right select older/newer AXIOM. T earlier visit to this line. Enter rewinds.");
    }

    fn rewind_visit(&mut self, m: &mut Machine, index: usize) -> Result<(), String> {
        let visit = self
            .timeline
            .visit(index)
            .ok_or("No source entry at that index in retained history.")?;
        let delta = m
            .instructions()
            .checked_sub(visit.count)
            .filter(|&n| n > 0)
            .ok_or("Already at this entry")?;
        self.reverse(m, Rewind::Instructions(delta))?;
        self.select_pane(0);
        if let Some(top) = m.call_frames().first().copied()
            && top.kind == "Nmi"
            && top.entry_instruction == m.instructions()
        {
            self.timing
                .start(m, m.cpu().cycles.saturating_sub(7), top.hijacked);
        }
        Ok(())
    }

    pub(super) fn history_move(&mut self, amount: isize) {
        self.selected_visit = self
            .selected_visit
            .saturating_add_signed(amount)
            .min(self.timeline.visits().saturating_sub(1));
    }

    pub(super) fn history_key(&mut self, m: &mut Machine, key: Key) -> Result<bool, String> {
        let index = self.selected_visit;
        match key {
            Key::Up | Key::LeftBracket => self.history_move(-1),
            Key::Down | Key::RightBracket => self.history_move(1),
            Key::PageUp => self.history_move(-(ROWS as isize)),
            Key::PageDown => self.history_move(ROWS as isize),
            Key::Left => self.selected_visit = self.axiom_visit(index + 1, true)?,
            Key::Right => self.selected_visit = self.axiom_visit(index, false)?,
            Key::Home => self.selected_visit = 0,
            Key::End => self.selected_visit = self.timeline.visits().saturating_sub(1),
            Key::Enter => self.rewind_visit(m, index)?,
            Key::F6 | Key::A | Key::B | Key::F9 | Key::G | Key::T => {
                let site = self
                    .visit_site()
                    .ok_or("Step through mapped code to record history.")?;
                let pos = self
                    .listing
                    .location(site)
                    .ok_or("Source location unavailable.")?;
                match key {
                    Key::F6 => self.open_index(m, pos, Some(site))?,
                    Key::T => self.selected_visit = self.previous_visit(pos, index + 1)?,
                    Key::G => self.begin(m, Goal::Cursor(site)),
                    Key::B | Key::F9 => self.add_break(
                        Target::Linked(site),
                        format!("{:04X}", site.pc),
                        None,
                        None,
                    )?,
                    _ => {
                        self.select_pane(0);
                        self.cursor = Some(site);
                        self.notice = format!(
                            "Recorded PC {:04X}. G runs forward to this exact mapping.",
                            site.pc
                        );
                    }
                }
            }
            _ => return Ok(false),
        };
        Ok(true)
    }

    pub(super) fn history_click(
        &mut self,
        m: &mut Machine,
        x: usize,
        y: usize,
    ) -> Result<(), String> {
        if (TOP..TOP + ROWS * STEP).contains(&y) {
            let index = self.selected_visit / ROWS * ROWS + (y - TOP) / STEP;
            if index < self.timeline.visits() {
                self.selected_visit = index;
            }
        } else if (521..549).contains(&y)
            && let Some((_, key)) = ACTIONS.get((x - X) / 122)
        {
            self.history_key(m, *key)?;
        }
        Ok(())
    }

    fn elapsed_at(&self, m: &Machine, index: usize, row: Visit) -> u64 {
        let end = index
            .checked_sub(1)
            .and_then(|i| self.timeline.visit(i))
            .map_or_else(|| m.cpu().cycles, |next| next.cycles);
        end.saturating_sub(row.cycles)
    }
}

impl Display {
    pub(super) fn history_view(&mut self, p: &Probe, m: &Machine) {
        let entries = p.timeline.visits();
        let top = p.selected_visit / ROWS * ROWS;
        self.text(
            X,
            BODY + 4,
            CYAN,
            format!(
                "Source history    {entries} entries    Live cycle {}",
                m.cpu().cycles
            ),
        );
        if entries == 0 {
            self.text(
                X,
                TOP + 20,
                INK,
                "No mapped instructions in retained history.",
            );
            self.text(
                X,
                TOP + 39,
                MUTED,
                "Keep the matching .debug.json with the ROM and execute in Probe.",
            );
            self.text(
                X,
                TOP + 58,
                MUTED,
                "Rewind and reset discard future entries. F4 returns to Code.",
            );
            return;
        }
        for (dx, title) in [
            (0, "Index"),
            (55, "Frame"),
            (127, "PC"),
            (171, "Bank"),
            (215, "Dep"),
            (255, "Elapsed"),
            (338, "File and line"),
        ] {
            self.text(X + dx, BODY + 26, MUTED, title);
        }
        for i in 0..ROWS {
            let index = top + i;
            let Some(row) = p.timeline.visit(index) else {
                break;
            };
            let site = row.site();
            let y = TOP + i * STEP;
            let Some(line) = p.listing.code.get(&site) else {
                continue;
            };
            let marked = p
                .breaks
                .iter()
                .any(|b| b.enabled && b.target.matches(site, Some((line.file, line.number))));
            let color = if marked {
                RED
            } else if index == p.selected_visit {
                MINT
            } else {
                INK
            };
            if index == p.selected_visit {
                self.rect(X - 4, y, 610, STEP - 1, SELECT);
            }
            self.text(X, y + 4, color, format!("{index:>5}"));
            self.text(X + 55, y + 4, MUTED, clip(&row.frame.to_string(), 8));
            self.text(X + 127, y + 4, color, format!("{:04X}", site.pc));
            self.text(
                X + 171,
                y + 4,
                if Listing::active(m, site) { INK } else { GOLD },
                clip(&line.bank.to_string(), 4),
            );
            self.text(X + 215, y + 4, MUTED, row.depth.to_string());
            self.text(
                X + 255,
                y + 4,
                INK,
                clip(&p.elapsed_at(m, index, row).to_string(), 9),
            );
            let name = p.listing.file_caption(line.file);
            self.text(
                X + 338,
                y + 4,
                color,
                format!("{}:{}", clip(&name, 25), line.number),
            );
        }
        self.rect(X - 4, 443, 610, 1, EDGE);
        if let Some(v) = p.timeline.visit(p.selected_visit) {
            let site = v.site();
            let name = p
                .listing
                .code
                .get(&site)
                .map_or("", |line| line.text.as_str());
            self.text(
                X,
                455,
                CYAN,
                clip(
                    &format!(
                        "Cycle {}   Op {}   PRG +{:06X}   {}",
                        v.cycles,
                        v.count,
                        site.offset.unwrap_or_default(),
                        name
                    ),
                    74,
                ),
            );
        }
        self.text(
            X,
            476,
            MUTED,
            "Elapsed counts cycles to the next entry or current PC. Dep = call depth.",
        );
        self.text(
            X,
            495,
            MUTED,
            "Amber bank is inactive. G runs forward. Rewind discards later history.",
        );
        for (i, (title, _)) in ACTIONS.iter().enumerate() {
            let x = X + i * 122;
            self.rect(x, 521, 117, 28, INSET);
            self.text(
                x + (117 - title.len() * 8) / 2,
                531,
                if i == 4 { GOLD } else { INK },
                title,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn same_line() -> (Machine, Probe) {
        // Cold callee at a higher CPU address shares caller line 5. The
        // return continuation is a second opcode of that same statement.
        let mut rom = vec![0xea; 16 + 0x4000];
        rom[..16].fill(0);
        rom[..5].copy_from_slice(b"NES\x1a\x01");
        rom[16..24].copy_from_slice(&[0x20, 0x10, 0x80, 0xe6, 0x00, 0x4c, 0, 0x80]);
        rom[32..35].copy_from_slice(&[0xe6, 1, 0x60]);
        rom[16 + 0x3ffc..16 + 0x3ffe].copy_from_slice(&[0, 0x80]);
        let map = json!({"instructions":[
            [16,0,32768,"same.ax",5,"JSR $8010",6],
            [19,0,32771,"same.ax",5,"INC $00",5],
            [21,0,32773,"same.ax",7,"JMP $8000",3],
            [32,0,32784,"same.ax",5,"INC $01",5],
            [34,0,32786,"same.ax",5,"RTS",6]
        ]});
        (Machine::new(&rom).unwrap(), Probe::new(true, &map))
    }

    fn key(m: &mut Machine, p: &mut Probe, key: Key) {
        p.action(m, key).unwrap();
        if p.goal != Goal::Paused {
            p.advance(m, [0; 2]).unwrap();
        }
        assert!(p.goal == Goal::Paused);
    }

    #[test]
    fn step_into_and_history_agree_on_same_line_calls_and_returns() {
        let (mut m, mut p) = same_line();
        let zero = m.state().unwrap();
        key(&mut m, &mut p, Key::S);
        assert_eq!(m.cpu().pc, 0x8010);
        let called = m.state().unwrap();
        key(&mut m, &mut p, Key::S);
        assert_eq!(m.cpu().pc, 0x8005);
        let after = m.state().unwrap();
        assert_eq!(p.timeline.visits(), 2);
        let called_row = p.timeline.visit(0).unwrap();
        assert_eq!(
            (called_row.site().pc, called_row.count, called_row.depth),
            (0x8010, 1, 1)
        );
        assert_eq!(p.elapsed_at(&m, 0, called_row), 16);
        let first = p.timeline.visit(1).unwrap();
        assert_eq!((first.site().pc, first.count, first.depth), (0x8000, 0, 0));
        assert_eq!(p.elapsed_at(&m, 1, first), 6);
        p.execute(&mut m, "history same.ax:5").unwrap();
        key(&mut m, &mut p, Key::F6);
        assert_eq!(p.page, SOURCE_PAGE);
        key(&mut m, &mut p, Key::Enter);
        assert_eq!(p.cursor(&m).pc, 0x8010);
        p.handle_click(&mut m, X + 7, 589).unwrap();
        assert_eq!(p.page, HISTORY_PAGE);
        key(&mut m, &mut p, Key::T);
        assert_eq!(p.selected_visit, 1);
        Display::new().paint(&mut p, &mut m);
        p.handle_click(&mut m, X + 48, TOP + 1).unwrap();
        assert_eq!(p.selected_visit, 0);
        assert!(m.state().unwrap() == after);
        p.handle_click(&mut m, X + 512, 530).unwrap();
        assert_eq!(p.page, 0);
        assert!(m.state().unwrap() == called);
        assert_eq!(p.timeline.visits(), 1);
        assert_eq!(m.call_depth(), 1);
        p.execute(&mut m, "back history same.ax:5").unwrap();
        assert!(m.state().unwrap() == zero);
        assert_eq!(p.timeline.visits(), 0);
        key(&mut m, &mut p, Key::D);
        assert!(m.state().unwrap() == after);
        assert_eq!(p.timeline.visits(), 2);
    }

    #[test]
    fn history_rejects_missing_visits_and_clears_on_restore() {
        let (mut m, mut p) = same_line();
        key(&mut m, &mut p, Key::F2);
        p.execute(&mut m, "history").unwrap();
        Display::new().paint(&mut p, &mut m);
        for command in [
            "history 0",
            "history :5",
            "history 1 2",
            "back history",
            "back history q",
            "back history 18446744073709551615",
        ] {
            assert!(p.execute(&mut m, command).is_err(), "{command}");
        }
        assert_eq!(m.instructions(), 0);
        key(&mut m, &mut p, Key::F);
        key(&mut m, &mut p, Key::F4);
        let last = p.timeline.visits() - 1;
        assert!(last > ROWS);
        key(&mut m, &mut p, Key::PageDown);
        assert_eq!(p.selected_visit, ROWS);
        key(&mut m, &mut p, Key::End);
        assert_eq!(p.selected_visit, last);
        p.navigate(&m, -1);
        assert_eq!(p.selected_visit, last - 1);
        let target = p.timeline.visit(last - 1).unwrap();
        p.execute(&mut m, &format!("back history {}", last - 1))
            .unwrap();
        assert_eq!(m.cpu().cycles, target.cycles);
        assert_eq!(Site::here(&m), target.site());
        assert_eq!(m.instructions(), target.count);
        key(&mut m, &mut p, Key::F4);
        key(&mut m, &mut p, Key::F3);
        assert_eq!(p.page, 0);
        assert_eq!(m.instructions(), 0);
        assert_eq!(p.timeline.visits(), 0);
    }

    #[test]
    fn axiom_step_skips_assembly_without_suppressing_stops_or_history() {
        let (mut m, _) = same_line();
        let mut map = json!({"instructions":[
            [16,0,32768,"game.ax",7,"JSR $8010",6],
            [19,0,32771,"game.ax",8,"INC $00",5],
            [21,0,32773,"game.ax",9,"JMP $8000",3],
            [32,0,32784,"runtime.asm",2,"INC $01",5],
            [34,0,32786,"runtime.asm",3,"RTS",6]
        ]});
        let mut p = Probe::new(true, &map);
        let before = m.state().unwrap();
        key(&mut m, &mut p, Key::S);
        assert_eq!(m.cpu().pc, 0x8010);
        p.execute(&mut m, "back ax").unwrap();
        assert!(m.state().unwrap() == before);
        key(&mut m, &mut p, Key::F7);
        assert_eq!((m.cpu().pc, m.peek(1)), (0x8003, 1));
        let after = m.state().unwrap();
        assert_eq!(p.timeline.visits(), 3);
        assert_eq!(p.timeline.visit(0).unwrap().site().pc, 0x8012);
        p.execute(&mut m, "history ax").unwrap();
        assert_eq!(p.selected_visit, 2);
        assert!(p.action(&mut m, Key::Right).is_err());
        p.execute(&mut m, "back history ax").unwrap();
        assert!(m.state().unwrap() == before);
        p.execute(&mut m, "break runtime.asm:2").unwrap();
        key(&mut m, &mut p, Key::F8);
        assert_eq!(m.cpu().pc, 0x8010);
        assert!(p.notice.starts_with("Breakpoint"));
        p.execute(&mut m, "step ax").unwrap();
        p.advance(&mut m, [0; 2]).unwrap();
        assert!(m.state().unwrap() == after);
        p.execute(&mut m, "next ax").unwrap();
        p.advance(&mut m, [0; 2]).unwrap();
        assert_eq!(m.cpu().pc, 0x8005);
        key(&mut m, &mut p, Key::F4);
        key(&mut m, &mut p, Key::Left);
        assert_eq!(p.visit_site().unwrap().pc, 0x8000);
        key(&mut m, &mut p, Key::Right);
        assert_eq!(p.visit_site().unwrap().pc, 0x8003);
        for command in ["step asm", "next ax 123", "back ax 123"] {
            assert!(p.execute(&mut m, command).is_err());
        }
        let (mut m, _) = same_line();
        map["instructions"].as_array_mut().unwrap().remove(0);
        let mut p = Probe::new(true, &map);
        key(&mut m, &mut p, Key::F7);
        assert!(m.state().unwrap() == after);
        map["instructions"].as_array_mut().unwrap().drain(0..2);
        let mut p = Probe::new(true, &map);
        assert!(
            p.action(&mut m, Key::F7)
                .unwrap_err()
                .contains("No linked AXIOM")
        );
        assert!(m.state().unwrap() == after);
    }

    #[test]
    fn visit_ring_limits_retention_by_count_and_checkpoint_floor() {
        let (mut m, mut p) = same_line();
        assert_eq!(std::mem::size_of::<Visit>(), 32);
        let before = m.cpu();
        let site = Site::here(&m);
        for n in 0..66_000 {
            p.timeline.statement(n, before, site, 0);
        }
        assert_eq!(p.timeline.visits(), 65_536);
        assert_eq!(p.timeline.visit(0).unwrap().count, 65_999);
        assert_eq!(p.timeline.visit(65_535).unwrap().count, 464);
        assert!(p.timeline.visit(usize::MAX).is_none());
        for _ in 0..650 {
            m.step().unwrap();
        }
        p.timeline.remember(&m, &p.path).unwrap();
        assert_eq!(
            p.timeline.visit(p.timeline.visits() - 1).unwrap().count,
            650
        );
    }
}
