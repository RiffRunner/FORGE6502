//! Per-instruction cost and NMI history for the interactive debugger.
//! Run without bus capture, using only observations from the retired step.
use super::*;

pub(super) use crate::retired::Timing;
use crate::retired::{HISTORY, Service};
const ROWS: usize = 12;
const PLOT: usize = HISTORY * 4;

impl Timing {
    pub(super) fn navigate(&mut self, delta: i16) {
        if let Some(index) = &mut self.offset {
            let max = self.services.len().saturating_sub(1) / ROWS * ROWS;
            *index = index
                .saturating_add_signed(-isize::from(delta) * ROWS as isize)
                .min(max);
        }
    }

    fn row(&self, index: usize) -> Result<Service, String> {
        self.services
            .len()
            .checked_sub(1)
            .and_then(|end| end.checked_sub(index))
            .and_then(|pos| self.services.get(pos))
            .copied()
            .ok_or_else(|| "No completed NMI at that index. Open J to see retained entries.".into())
    }
}

impl Probe {
    pub(super) fn back_nmi(&mut self, m: &mut Machine, index: usize) -> Result<(), String> {
        let retained = self.timing.row(index)?;
        let count = m
            .instructions()
            .checked_sub(retained.entry_at)
            .ok_or("NMI entry lies outside the current execution history")?;
        self.reverse(m, Rewind::Instructions(count))?;
        // The selected handler starts a fresh timing context. Any outer
        // handler cannot be timed after rewinding into the middle of it.
        self.timing.start(m, retained.start, retained.hijack);
        self.select_pane(0);
        self.notice = format!(
            "Rewound to NMI at {:04X}. Previous duration {} cycles. U steps through RTI.",
            m.cpu().pc,
            retained.cycles
        );
        Ok(())
    }
    pub(super) fn nmi_table(&mut self, index: usize) -> Result<(), String> {
        if index > 0 {
            self.timing.row(index)?;
        }
        self.page = 5;
        self.timing.offset = Some(index / ROWS * ROWS);
        self.pause("NMI history. [ older, ] newer. Click a row to view code. /back nmi 0 rewinds to the latest entry.");
        Ok(())
    }

    pub(super) fn timing_click(&mut self, x: usize, y: usize) -> Result<(), String> {
        if (151..253).contains(&y) && (X + 4..X + 4 + PLOT).contains(&x) {
            let len = self.timing.services.len();
            let i = ((x - X - 4 + 1) * len.max(ROWS) - 1) / PLOT;
            if i < len {
                self.nmi_table(len - 1 - i)?;
            }
            return Ok(());
        }
        if let Some(page) = self.timing.offset
            && (287..287 + 19 * ROWS).contains(&y)
            && let Ok(event) = self.timing.row(page + (y - 287) / 19)
        {
            self.pause(format!(
                "NMI at CPU cycle {}. Historical handler PC. /back nmi {} rewinds to its entry.",
                event.start,
                page + (y - 287) / 19
            ));
            self.select_pane(0);
            self.cursor = Some(event.site);
        }
        Ok(())
    }
}

impl Display {
    fn nmis(&mut self, t: &Timing, page: usize) {
        self.text(
            X,
            268,
            FAINT,
            format!(
                "{:>3} {:>6} {:>11} {:>4} {:>6} {:>6} {:>4} {:>3} {:>2} {:>7}  STATUS",
                "#", "FRAME", "START", "PC", "TOTAL", "OWN", "DMA", "DMC", "D", "RTI END"
            ),
        );
        if t.services.is_empty() {
            self.text(
                X,
                315,
                MUTED,
                "Run with Space or F to observe an NMI through RTI.",
            );
        }
        for (i, row) in t.services.iter().rev().skip(page).take(ROWS).enumerate() {
            let y = 292 + i * 19;
            if i % 2 == 0 {
                self.rect(X - 3, y - 5, 608, 18, INSET);
            }
            let flag = match (row.late, row.hijack) {
                (false, false) => "ok",
                (false, true) => "BRK",
                (true, false) => "late",
                (true, true) => "late*",
            };
            let color = if row.late {
                RED
            } else if row.depth > 0 || row.hijack {
                GOLD
            } else {
                INK
            };
            let line = format!(
                "{:>3} {:>6} {:>11} {:04X} {:>6} {:>6} {:>4} {:>3} {:>2} {:03}:{:03}  {flag}",
                page + i,
                row.frame,
                row.start,
                row.site.pc,
                row.cycles,
                row.exclusive,
                row.dma,
                row.reads,
                row.depth,
                row.line,
                row.dot,
            );
            self.text(X, y, color, clip(&line, 74));
        }
        self.text(
            X,
            540,
            FAINT,
            "#0 newest RTI   OWN excludes nested NMIs   DMA cycles   D depth   J CPU",
        );
    }
    pub(super) fn profile(&mut self, p: &Probe, info: &Value) {
        let t = &p.timing;
        let budget = if info["region"] == "pal" { 7459 } else { 2273 };
        self.text(
            X,
            BODY + 4,
            CYAN,
            format!(
                "NMI peak {} / {}   min SP {:02X}    J History / CPU    /profile Reset",
                t.max_nmi,
                budget,
                t.min_sp.unwrap_or(0xff)
            ),
        );
        self.rect(X, 151, 602, 102, INSET);
        let peak = t.max_nmi.max(budget);
        let line = 247 - ((budget * 89) / peak) as usize;
        self.rect(X, line, 602, 1, RED);
        let count = t.services.len().max(ROWS);
        for (i, row) in t.services.iter().enumerate() {
            let cycles = row.cycles;
            let height = ((cycles.saturating_mul(89) / peak) as usize).max(1);
            let x = i * PLOT / count;
            let width = (i + 1) * PLOT / count - x;
            self.rect(
                X + 4 + x,
                247 - height,
                width - 1,
                height,
                if row.late {
                    RED
                } else if row.depth > 0 {
                    GOLD
                } else {
                    MINT
                },
            );
            if width >= 40 {
                let value = cycles.to_string();
                if value.len() * 8 + 4 <= width {
                    let (y, color) = if height >= 14 {
                        (251 - height, INSET)
                    } else {
                        (236 - height, INK)
                    };
                    self.text(X + 4 + x + (width - value.len() * 8) / 2, y, color, value);
                }
            }
        }
        if let Some(index) = t.offset {
            self.nmis(t, index);
            return;
        }
        self.text(
            X,
            268,
            FAINT,
            "   PC     PRG BYTE    CPU CYCLES       HITS       SYMBOL",
        );
        let mut top: Vec<_> = t.costs.iter().collect();
        top.sort_unstable_by_key(|(site, (cycles, _))| (std::cmp::Reverse(*cycles), **site));
        for (i, (site, (cycles, hits))) in top.iter().take(12).enumerate() {
            let y = 292 + i * 19;
            let width = (cycles.saturating_mul(600) / top[0].1.0.max(1)) as usize;
            self.rect(X - 2, y - 4, width, 16, SELECT);
            self.text(
                X + 24,
                y,
                INK,
                format!(
                    "{:04X}   {:>8}   {cycles:>11} {hits:>10}",
                    site.pc,
                    site.offset.map_or("RAM".to_owned(), |o| format!("{o:06X}"))
                ),
            );
            self.text(X + 400, y, CYAN, clip(&p.listing.nearest_label(**site), 24));
        }
        if top.is_empty() {
            self.text(X, 315, MUTED, "Use Space to run and collect counts.");
        }
        self.text(
            X,
            540,
            FAINT,
            "Per-PC counts include DMA stalls. Vector entry is accounted separately.",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rom(handler: &[u8]) -> Vec<u8> {
        let mut rom = vec![0; 16 + 16384 + 8192];
        rom[..6].copy_from_slice(b"NES\x1a\x01\x01");
        let prg = &mut rom[16..16 + 16384];
        prg[..8].copy_from_slice(&[0xa9, 0x80, 0x8d, 0, 0x20, 0x4c, 5, 0x80]);
        prg[0x1000..0x1000 + handler.len()].copy_from_slice(handler);
        prg[0x3ffa..].copy_from_slice(&[0, 0x90, 0, 0x80, 0, 0x90]);
        rom
    }

    fn match_headless(m: &mut Machine, p: &Probe, frames: u32) {
        let reference = m.profile(frames, &[]).unwrap();
        let events = reference["nmis"].as_array().unwrap();
        let mut gui = p.timing.services.iter().collect::<Vec<_>>();
        gui.sort_by_key(|row| row.start);
        assert_eq!(gui.len(), events.len());
        for (row, e) in gui.into_iter().zip(events) {
            assert_eq!(e["frame"], row.frame);
            assert_eq!(e["start"], row.start);
            assert_eq!(e["pc"], row.site.pc);
            assert_eq!(e["cycles"], row.cycles);
            assert_eq!(e["exclusive_cycles"], row.exclusive);
            assert_eq!(e["depth"], row.depth);
            assert_eq!(e["oam_dma_cycles"], row.dma);
            assert_eq!(e["oam_dmc_reads"], row.reads);
            assert_eq!(e["end_scanline"], row.line);
            assert_eq!(e["end_dot"], row.dot);
            assert_eq!(e["overrun"], row.late);
            assert_eq!(e["brk_hijacked"], row.hijack);
        }
    }

    fn frames(m: &mut Machine, p: &mut Probe, count: u32) {
        p.execute(m, &format!("frame {count}")).unwrap();
        for _ in 0..=count {
            p.advance(m, [0, 0]).unwrap();
            if p.goal == Goal::Paused {
                return;
            }
        }
        panic!("frame seek failed");
    }

    #[test]
    fn nested_and_back_to_back_handlers_agree_with_headless_and_rewind() {
        for (origin, nested) in [("native", true), ("mesen", true), ("mesen", false)] {
            // Trigger once more during VBlank. With the two NOPs the
            // second service is nested. Otherwise the vectors abut.
            let mut handler = vec![
                0xe6, 0, 0xa5, 0, 0xc9, 1, 0xd0, 10, 0xa9, 0, 0x8d, 0, 0x20, 0xa9, 0x80, 0x8d, 0,
                0x20,
            ];
            if nested {
                handler.extend([0xea, 0xea]);
            }
            handler.push(0x40);
            let make = || Machine::with_timing(&rom(&handler), "ntsc", 0, origin).unwrap();
            let mut p = Probe::new(true, &Value::Null);
            let mut m = make();
            frames(&mut m, &mut p, 2);
            match_headless(&mut make(), &p, 2);
            assert_eq!(p.timing.services.len(), 2);
            assert!(!p.timing.in_nmi());
            let first = p.timing.row(1).unwrap();
            let second = p.timing.row(0).unwrap();
            assert!(!first.late && !second.late);
            assert_eq!(first.depth, usize::from(nested));
            assert_eq!(second.depth, 0);
            if nested {
                assert_eq!(second.cycles, second.exclusive + first.cycles);
            } else {
                assert_eq!(first.start + first.cycles, second.start);
            }
            let old = p.timing.services.clone();
            let before = m.state().unwrap();
            let index = usize::from(!nested);
            p.execute(&mut m, &format!("back nmi {index}")).unwrap();
            assert_eq!(m.cpu().pc, 0x9000);
            assert_eq!(m.cpu().cycles, old[1 - index].start + 7);
            assert!(p.timing.in_nmi());
            frames(&mut m, &mut p, 1);
            assert_eq!(p.timing.services, old);
            assert!(m.state().unwrap() == before);
        }
    }

    #[test]
    fn nmi_table_draws_selects_pages_and_rewinds_dma_without_bus_capture() {
        let bytes = rom(&[0xa9, 2, 0x8d, 0x14, 0x40, 0x40]);
        let mut p = Probe::new(true, &Value::Null);
        let mut m = Machine::new(&bytes).unwrap();
        frames(&mut m, &mut p, 15);
        assert_eq!(p.timing.services.len(), 14);
        for event in &p.timing.services {
            assert!(matches!(event.dma, 513 | 514));
            assert_eq!(event.cycles, 19 + event.dma);
        }
        assert!(m.bus_config().is_none());
        match_headless(&mut Machine::new(&bytes).unwrap(), &p, 15);
        let before = m.state().unwrap();
        let samples = p.timing.services.clone();
        let mut display = Display::new();
        p.action(&mut m, Key::J).unwrap();
        assert_eq!(p.page, 5);
        assert_eq!(p.timing.offset, Some(0));
        display.paint(&mut p, &mut m);
        let image = display.data.clone();
        p.action(&mut m, Key::LeftBracket).unwrap();
        assert_eq!(p.timing.offset, Some(12));
        display.paint(&mut p, &mut m);
        assert!(image != display.data);
        p.action(&mut m, Key::RightBracket).unwrap();
        assert_eq!(p.timing.offset, Some(0));
        p.action(&mut m, Key::J).unwrap();
        assert_eq!(p.timing.offset, None);
        p.handle_click(&mut m, X + 4, 220).unwrap();
        assert_eq!(p.timing.offset, Some(12));
        p.handle_click(&mut m, X + 100, 292).unwrap();
        assert_eq!(p.page, 0);
        assert_eq!(p.cursor(&m).pc, 0x9000);
        for bad in [
            "nmis 14",
            "nmis x",
            "back nmi 14",
            "back nmi 1 2",
            "nmis 1 2",
        ] {
            assert!(p.execute(&mut m, bad).is_err(), "{bad}");
        }
        assert!(m.state().unwrap() == before);
        assert_eq!(p.timing.services, samples);
        p.execute(&mut m, "back nmi").unwrap();
        assert_eq!(m.cpu().pc, 0x9000);
        p.action(&mut m, Key::U).unwrap();
        p.advance(&mut m, [0, 0]).unwrap();
        assert!(p.goal == Goal::Paused);
        assert_eq!(p.timing.services.len(), 1);
        assert_eq!(p.timing.services.back(), samples.back());

        // The measurement ring outlives some rewind checkpoints.
        let service = p.timing.row(0).unwrap();
        p.timeline.clear();
        let after = m.state().unwrap();
        assert!(p.execute(&mut m, "back nmi 0").is_err());
        assert!(m.state().unwrap() == after);
        assert_eq!(p.timing.row(0).unwrap(), service);
    }

    #[test]
    fn timing_ring_evicts_history_and_reports_deadline_separately_from_duration() {
        // Repeatedly toggle NMI while VBlank is high. A last service
        // may finish outside VBlank even though each takes only 25 cycles.
        let mut m = Machine::new(&rom(&[
            0xa9, 0, 0x8d, 0, 0x20, 0xa9, 0x80, 0x8d, 0, 0x20, 0x40,
        ]))
        .unwrap();
        let mut p = Probe::new(true, &Value::Null);
        frames(&mut m, &mut p, 5);
        assert_eq!(p.timing.max_nmi, 25);
        assert_eq!(p.timing.services.len(), HISTORY);
        assert!(p.timing.row(HISTORY).is_err());
        assert!(p.timing.services.iter().any(|r| r.late));
        p.execute(&mut m, "nmis 147").unwrap();
        assert_eq!(p.timing.offset, Some(144));
        p.action(&mut m, Key::Home).unwrap();
        assert_eq!(p.timing.offset, Some(0));
        let mut display = Display::new();
        display.paint(&mut p, &mut m);
        assert!(display.data[292 * WIDTH..520 * WIDTH].contains(&RED));
        p.execute(&mut m, "profile").unwrap();
        assert!(p.timing.services.is_empty());
        assert_eq!(p.timing.offset, None);
    }
}
