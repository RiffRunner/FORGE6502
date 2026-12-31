//! Bank-aware call records and the live stack page. Slots reflect page-one
//! RAM, even while an interrupt has switched the caller's PRG bank away.
use super::*;
use forge_emulator::CallInfo;

pub(super) const STACK_PAGE: usize = TABS.len();
const ROWS: usize = 10;
const FIRST: usize = 210;
const STEP: usize = 19;
const BUTTON_WIDTH: usize = 86;
const BUTTONS: [(&str, &str); 7] = [
    ("Caller", "caller"),
    ("Entry", "entry"),
    ("Saved", "return"),
    ("Live", "live-return"),
    ("Stack RAM", "ram"),
    ("Rewind", "back"),
    ("U Out", "out"),
];

pub(super) fn parse_index<'a>(mut fields: impl Iterator<Item = &'a str>) -> Result<usize, String> {
    let index = fields
        .next()
        .unwrap_or("0")
        .parse::<usize>()
        .map_err(|_| "Specify a decimal call index")?;
    if fields.next().is_some() {
        return Err("Specify one call index, zero for the innermost frame".into());
    }
    Ok(index)
}

fn frame_name(frame: &CallInfo) -> &'static str {
    if frame.irq_hijacked {
        "Nmi!"
    } else if frame.hijacked {
        "Nmi*"
    } else {
        frame.kind
    }
}

fn destination(frame: &CallInfo, action: &str) -> Site {
    let (pc, offset) = match action {
        "caller" => (frame.caller, frame.caller_offset),
        "entry" => (frame.entry, frame.entry_offset),
        "live-return" => (frame.current_return_pc, frame.current_return_offset),
        _ => (frame.return_pc, frame.return_offset),
    };
    Site { pc, offset }
}

impl Probe {
    pub(super) fn call_table(&mut self, m: &Machine, index: usize) -> Result<(), String> {
        if index > 0 && index >= m.call_depth() {
            return Err("No active call at that index".into());
        }
        self.selected_call = index;
        self.page = STACK_PAGE;
        self.pause(
            "Stack. [ ] select, U steps out. /back call 0 rewinds the innermost call. K opens RAM.",
        );
        Ok(())
    }

    pub(super) fn call_action(
        &mut self,
        m: &mut Machine,
        action: &str,
        index: usize,
    ) -> Result<(), String> {
        if action == "calls" {
            return self.call_table(m, index);
        }
        if action == "ram" {
            self.select_pane(1);
            self.memory = 0x100;
            self.pause("Stack page at 0100. K returns to the call list.");
            return Ok(());
        }
        let frame = *m
            .call_frames()
            .get(index)
            .ok_or("No active call at that index")?;
        match action {
            "caller" | "entry" | "return" | "live-return" => {
                let site = destination(&frame, action);
                self.select_pane(0);
                let state = if Site::at(m, site.pc) != site {
                    " (bank switched out)"
                } else {
                    ""
                };
                self.pause(format!(
                    "Frame {index} {action} {:04X}{state}. G runs to that mapping.",
                    site.pc
                ));
                self.cursor = Some(site);
            }
            "out" => {
                self.select_pane(0);
                self.begin(m, Goal::Out(frame.depth));
            }
            "back" => {
                let count = m
                    .instructions()
                    .checked_sub(frame.entry_instruction)
                    .filter(|&n| n > 0)
                    .ok_or("Already at that frame's entry boundary")?;
                self.reverse(m, Rewind::Instructions(count))?;
                self.select_pane(0);
                let intervening = m.call_frames().first().copied();
                if let Some(top) = intervening
                    && top.kind == "Nmi"
                    && top.entry_instruction == m.instructions()
                {
                    self.timing
                        .start(m, m.cpu().cycles.saturating_sub(7), top.hijacked);
                }
                let suffix = if intervening.is_some_and(|f| f.depth > frame.depth) {
                    " An interrupt was accepted on entry."
                } else {
                    ""
                };
                self.notice = format!(
                    "Rewound {count} instructions to {} {:04X}.{suffix}",
                    frame.kind, frame.entry
                );
            }
            _ => return Err("Unknown call action".into()),
        }
        Ok(())
    }

    pub(super) fn click_call(&mut self, m: &mut Machine, x: usize, y: usize) -> Result<(), String> {
        if (FIRST..FIRST + STEP * ROWS).contains(&y) {
            let index = self.selected_call / ROWS * ROWS + (y - FIRST) / STEP;
            if index < m.call_depth() {
                self.call_table(m, index)?;
            }
        } else if (532..558).contains(&y) {
            let button = (x - X) / BUTTON_WIDTH;
            if let Some((_, op)) = BUTTONS.get(button)
                && (m.call_depth() != 0 || *op == "ram")
            {
                self.call_action(m, op, self.selected_call)?;
            }
        } else if (149..170).contains(&y) {
            self.call_action(m, "ram", self.selected_call)?;
        }
        Ok(())
    }
}

fn origin(list: &Listing, site: Site) -> String {
    if let Some(pos) = list.location(site) {
        return list.line_name(pos);
    }
    let name = list.label(site);
    if !name.is_empty() {
        name.to_owned()
    } else if site.offset.is_some() {
        "unmapped source".to_owned()
    } else {
        "no PRG location".to_owned()
    }
}

fn bank(pc: u16, offset: Option<usize>) -> String {
    if let Some(off) = offset {
        format!("{pc:04X}@{:04X}", off / 8192)
    } else {
        format!("{pc:04X}@----")
    }
}

fn slot(sp: u8) -> usize {
    X + 44 + 2 * usize::from(sp)
}

impl Display {
    pub(super) fn call_view(&mut self, p: &mut Probe, m: &Machine) {
        let frames = m.call_frames();
        p.selected_call = p.selected_call.min(frames.len().saturating_sub(1));
        let selected = p.selected_call;
        let page = selected / ROWS * ROWS;
        let sp = m.cpu().sp;
        self.text(
            X,
            128,
            MINT,
            format!(
                "CALL STACK   {} live    SP {sp:02X}    bank unit 8 KiB    [ ] select",
                frames.len()
            ),
        );
        self.text(X, 154, MUTED, "0100");
        self.text(X + 569, 154, MUTED, "01FF");
        self.rect(slot(0), 150, 512, 16, INSET);
        for row in &frames {
            let tint = if selected == row.index { MINT } else { CYAN };
            self.rect(slot(row.stack_low as u8), 150, 2, 16, tint);
            self.rect(slot(row.stack_high as u8), 150, 2, 16, tint);
            if row.status.is_some() {
                self.rect(slot(row.sp.wrapping_add(1)), 150, 2, 16, GOLD);
            }
        }
        self.rect(slot(sp), 146, 2, 23, RED);
        self.text(
            X,
            177,
            MUTED,
            "Red SP   Cyan return   Gold status   Click the strip for page 01",
        );
        self.text(
            X,
            196,
            CYAN,
            "  # Kind  SP  Caller    Entry     Return    Source at entry",
        );
        for (i, f) in frames.iter().skip(page).take(ROWS).enumerate() {
            let y = FIRST + STEP * i;
            if selected == f.index {
                self.rect(X - 5, y, 614, STEP - 1, SELECT);
            }
            let changed = f.return_changed || f.status != f.current_status;
            let tint = if changed {
                RED
            } else if f.mapping_changed {
                GOLD
            } else {
                INK
            };
            let row = format!(
                "{:3} {:5} {:02X}  {} {} {} {}",
                f.index,
                frame_name(f),
                f.sp,
                bank(f.caller, f.caller_offset),
                bank(f.entry, f.entry_offset),
                bank(f.return_pc, f.return_offset),
                origin(&p.listing, destination(f, "entry"))
            );
            self.text(X, y + 5, tint, clip(&row, 74));
        }
        self.rect(X, 406, 604, 1, EDGE);
        if let Some(row) = frames.get(selected) {
            let caller = origin(&p.listing, destination(row, "caller"));
            let heading = format!(
                "#{} {} from {}   entry instruction {}",
                row.index,
                frame_name(row),
                clip(&caller, 34),
                row.entry_instruction
            );
            self.text(X, 418, MINT, clip(&heading, 74));
            let mut bytes = format!(
                "RAM {:04X}={:02X} {:04X}={:02X}",
                row.stack_low,
                m.peek(row.stack_low),
                row.stack_high,
                m.peek(row.stack_high)
            );
            if let (Some(pushed), Some(now)) = (row.status, row.current_status) {
                bytes += &format!(
                    "   P {:04X}={now:02X} (pushed {pushed:02X})",
                    0x100 | u16::from(row.sp.wrapping_add(1))
                );
            }
            self.text(X, 441, INK, bytes);
            let saved = bank(row.return_pc, row.return_offset);
            let current = bank(row.current_return_pc, row.current_return_offset);
            self.text(
                X,
                463,
                INK,
                format!("Saved return {saved}   Current {current}"),
            );
            let (tint, description) = if row.return_changed {
                (
                    RED,
                    "Saved return edited. A deliberate redirect is possible.",
                )
            } else if row.status != row.current_status {
                (
                    RED,
                    "Saved processor status changed after the interrupt push.",
                )
            } else if row.mapping_changed {
                (
                    GOLD,
                    "Bank switched. The return PC currently maps to a different page.",
                )
            } else if row.irq_hijacked {
                (
                    GOLD,
                    "NMI replaced the IRQ vector during entry. B was clear.",
                )
            } else if row.hijacked {
                (
                    GOLD,
                    "NMI took the BRK vector sequence. P was pushed with B set.",
                )
            } else {
                (
                    MUTED,
                    "Return bytes unchanged. Saved and live return locations agree.",
                )
            };
            self.text(X, 488, tint, description);
            self.text(
                X,
                507,
                MUTED,
                "U steps through the selected return. Rewind resumes at entry.",
            );
        } else {
            self.text(X, 249, INK, "No active calls recorded.");
            self.text(
                X,
                274,
                MUTED,
                "JSR, BRK, NMI and IRQ create frames. Index zero is the newest.",
            );
            self.text(
                X,
                298,
                MUTED,
                "A disk state begins a fresh history. F2 and F3 keep it.",
            );
        }
        for (i, (name, op)) in BUTTONS.iter().enumerate() {
            let x = X + BUTTON_WIDTH * i;
            let available = !frames.is_empty() || *op == "ram";
            self.rect(
                x,
                532,
                BUTTON_WIDTH - 3,
                26,
                if available { SELECT } else { INSET },
            );
            self.text(
                x + (BUTTON_WIDTH - 3 - name.len() * 8) / 2,
                541,
                if available { INK } else { FAINT },
                name,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(p: &mut Probe, m: &mut Machine) {
        for _ in 0..4 {
            p.advance(m, [0, 0]).unwrap();
            if p.goal == Goal::Paused {
                return;
            }
        }
        panic!("seek did not stop: {}", p.notice);
    }

    fn nested() -> (Probe, Machine) {
        // The same page-one wrap and redirect as the independent Mesen fixture.
        let mut rom = vec![0; 16 + 32768 + 8192];
        rom[..6].copy_from_slice(b"NES\x1a\x02\x01");
        let prg = &mut rom[16..16 + 32768];
        prg.fill(0xea);
        prg[..9].copy_from_slice(&[0xa2, 2, 0x9a, 0x20, 0, 0x81, 0x4c, 6, 0x80]);
        prg[0x100] = 0;
        prg[0x105] = 0x60;
        prg[0x200..0x208].copy_from_slice(&[0x48, 0xa9, 5, 0x8d, 0xff, 1, 0x68, 0x40]);
        prg[0x7ffa..].copy_from_slice(&[0, 0x82, 0, 0x80, 0, 0x82]);
        (Probe::new(true, &Value::Null), Machine::new(&rom).unwrap())
    }

    fn button(p: &mut Probe, m: &mut Machine, op: &str) {
        let n = BUTTONS.iter().position(|(_, key)| *key == op).unwrap();
        p.handle_click(m, X + BUTTON_WIDTH * n + 8, 541).unwrap();
    }

    #[test]
    fn nmi_labels_distinguish_both_hijacks_after_rewinding_to_entry() {
        // Three reference positions in the independent MMC3 edge sweep.
        for (action, label) in [("irq", "Nmi!"), ("brk", "Nmi*"), ("control", "Nmi")] {
            let mut rom = vec![0; 16 + 32768 + 8192];
            rom[..7].copy_from_slice(b"NES\x1a\x02\x01\x40");
            rom[16..16 + 32768].fill(0xea);
            let page = &mut rom[16 + 0x6000..16 + 0x8000];
            page[..72].copy_from_slice(&[
                0x78, 0xd8, 0xa2, 0xff, 0x9a, 0xe8, 0x8e, 0, 0x20, 0x8e, 1, 0x20, 0x8e, 0, 0xe0,
                0xa9, 0x40, 0x8d, 0x17, 0x40, 0x2c, 2, 0x20, 0x2c, 2, 0x20, 0x10, 0xfb, 0x2c, 2,
                0x20, 0x10, 0xfb, 0xa9, 0, 0x85, 0x10, 0x85, 0x11, 0x85, 0x12, 0x8d, 0, 0xc0, 0x8d,
                1, 0xc0, 0x8d, 1, 0xe0, 0xa9, 0x80, 0x8d, 0, 0x20, 0xa9, 0, 0x8d, 6, 0x20, 0x8d, 6,
                0x20, 0xa9, 16, 0x8d, 6, 0x20, 0xa9, 0, 0x58, 0xea,
            ]);
            for chunk in page[72..187].as_chunks_mut::<5>().0 {
                chunk.copy_from_slice(&[0xa2, 255, 0xca, 0xd0, 0xfd]);
            }
            if action == "brk" {
                page[187..194].copy_from_slice(&[0xa2, 0x45, 0xca, 0xd0, 0xfd, 0x24, 0x10]);
                page[207] = 0;
            } else {
                page[187..192].copy_from_slice(&[0xa2, 0x44, 0xca, 0xd0, 0xfd]);
                page[206..209].copy_from_slice(&[0x8d, if action == "irq" { 6 } else { 3 }, 0x20]);
            }
            page[0x180..0x185].copy_from_slice(&[0x48, 0xe6, 0x10, 0x68, 0x40]);
            page[0x200..0x20a]
                .copy_from_slice(&[0x48, 0xa9, 0, 0x8d, 0, 0xe0, 0xe6, 0x11, 0x68, 0x40]);
            page[0x1ffa..].copy_from_slice(&[0x80, 0xe1, 0, 0xe0, 0, 0xe2]);
            let mut m = Machine::with_timing(&rom, "ntsc", 0, "mesen").unwrap();
            m.set_nmi_polling("mesen").unwrap();
            let mut p = Probe::new(true, &Value::Null);
            p.execute(&mut m, "until e183").unwrap();
            run(&mut p, &mut m);
            assert_eq!(frame_name(&m.call_frames()[0]), label);
            p.execute(&mut m, "back call 0").unwrap();
            assert_eq!(m.cpu().pc, 0xe180);
            assert_eq!(frame_name(&m.call_frames()[0]), label);
            p.execute(&mut m, "calls 0").unwrap();
            assert_eq!(p.page, STACK_PAGE);
            let mut d = Display::new();
            d.paint(&mut p, &mut m);
            let text = &d.data[488 * WIDTH..497 * WIDTH];
            assert_eq!(text.contains(&GOLD), action != "control");
        }
    }

    #[test]
    fn selected_outer_step_out_rewinds_and_tracks_an_edited_brk_return() {
        let (mut p, mut m) = nested();
        p.execute(&mut m, "until 8206").unwrap();
        run(&mut p, &mut m);
        let point = m.state().unwrap();
        let active = m.call_frames();
        p.handle_click(&mut m, X + 15, 608).unwrap();
        assert_eq!(p.page, STACK_PAGE);
        assert_eq!(active[0].current_return_pc, 0x8105);
        assert_eq!(active[0].return_pc, 0x8102);
        let mut d = Display::new();
        d.paint(&mut p, &mut m);
        assert!(d.data[488 * WIDTH..497 * WIDTH].contains(&RED));
        assert_eq!(d.data[152 * WIDTH + slot(0)], MINT);
        assert_eq!(d.data[152 * WIDTH + slot(1)], CYAN);
        assert_eq!(d.data[152 * WIDTH + slot(0xfe)], GOLD);
        assert_eq!(d.data[152 * WIDTH + slot(m.cpu().sp)], RED);
        button(&mut p, &mut m, "return");
        assert_eq!(p.cursor(&m).pc, 0x8102);
        p.action(&mut m, Key::K).unwrap();
        button(&mut p, &mut m, "live-return");
        assert_eq!(p.cursor(&m).pc, 0x8105);
        p.action(&mut m, Key::K).unwrap();
        p.handle_click(&mut m, X + 4, FIRST + STEP + 4).unwrap();
        assert_eq!(p.selected_call, 1);
        assert!(m.state().unwrap() == point);
        p.action(&mut m, Key::F2).unwrap();
        p.action(&mut m, Key::U).unwrap();
        run(&mut p, &mut m);
        assert_eq!((m.cpu().pc, m.call_depth()), (0x8006, 0));
        let end = m.state().unwrap();
        p.action(&mut m, Key::F3).unwrap();
        assert_eq!(m.call_frames(), active);
        p.execute(&mut m, "out 0").unwrap();
        run(&mut p, &mut m);
        assert_eq!((m.cpu().pc, m.call_depth()), (0x8105, 1));
        p.action(&mut m, Key::U).unwrap();
        run(&mut p, &mut m);
        assert!(m.state().unwrap() == end);
        let (mut p, mut m) = nested();
        p.execute(&mut m, "until 8206").unwrap();
        run(&mut p, &mut m);
        p.execute(&mut m, "calls 0").unwrap();
        button(&mut p, &mut m, "back");
        assert_eq!((m.cpu().pc, m.call_depth()), (0x8200, 2));
        assert!(!m.call_frames()[0].return_changed);
        p.execute(&mut m, "back call 1").unwrap();
        assert_eq!((m.cpu().pc, m.call_depth()), (0x8100, 1));
        p.execute(&mut m, "out").unwrap();
        run(&mut p, &mut m);
        assert!(m.state().unwrap() == end);
    }

    #[test]
    fn switched_caller_and_live_return_open_different_source_mappings() {
        let mut rom = vec![0; 16 + 65536];
        rom[..7].copy_from_slice(b"NES\x1a\x04\x00\x20");
        let prg = &mut rom[16..];
        prg.fill(0xea);
        prg[0xc000..0xc009].copy_from_slice(&[0xa9, 0, 0x8d, 0, 0x80, 0x20, 0, 0x80, 0xea]);
        prg[..4].copy_from_slice(&[0x20, 0, 0xc1, 0x60]);
        prg[0x4003..0x4006].copy_from_slice(&[0xe6, 0x10, 0x60]);
        prg[0xc100..0xc106].copy_from_slice(&[0xa9, 1, 0x8d, 0, 0x80, 0x60]);
        prg[0xfffc..0xfffe].copy_from_slice(&[0, 0xc0]);
        let mut m = Machine::new(&rom).unwrap();
        let mut p = Probe::new(
            true,
            &json!({"instructions":[
                [16,0,32768,"original.ax",3,"JSR",6],
                [19,0,32771,"original.ax",4,"RTS",6],
                [16403,1,32771,"replacement.ax",7,"INC",5],
                [49424,3,49408,"fixed.asm",11,"LDA",2]
            ]}),
        );
        p.execute(&mut m, "until C105").unwrap();
        run(&mut p, &mut m);
        for (command, line) in [
            ("caller 0", "original.ax:3"),
            ("entry 1", "original.ax:3"),
            ("entry", "fixed.asm:11"),
            ("return", "original.ax:4"),
            ("live-return", "replacement.ax:7"),
        ] {
            p.execute(&mut m, command).unwrap();
            assert_eq!(origin(&p.listing, p.cursor(&m)), line);
        }
        p.execute(&mut m, "back call").unwrap();
        assert_eq!(m.cpu().pc, 0xc100);
        assert_eq!(m.prg_offset(0x8003), Some(3));
        p.execute(&mut m, "break 8003 if a == 1").unwrap();
        p.execute(&mut m, "out 1").unwrap();
        run(&mut p, &mut m);
        assert_eq!(m.cpu().pc, 0x8003);
        assert_eq!(m.prg_offset(0x8003), Some(0x4003));
        p.execute(&mut m, "out").unwrap();
        run(&mut p, &mut m);
        assert_eq!(m.peek(0x10), 1);
        assert_eq!(m.cpu().pc, 0xc008);
    }

    #[test]
    fn stack_index_rejections_and_expired_rewind_do_not_change_cpu() {
        let (mut p, mut m) = nested();
        p.execute(&mut m, "calls").unwrap();
        let mut canvas = Display::new();
        canvas.paint(&mut p, &mut m);
        assert!(p.execute(&mut m, "out").is_err());
        p.action(&mut m, Key::K).unwrap();
        assert_eq!((p.page, p.memory), (1, 0x100));
        assert!(m.run_to_pc(0x8206, 1000).unwrap());
        p.action(&mut m, Key::K).unwrap();
        let before = m.state().unwrap();
        for command in [
            "calls -1",
            "calls 99999",
            "caller 0 1",
            "back call 0",
            "back call a",
            "out 2",
            "return 2",
        ] {
            assert!(p.execute(&mut m, command).is_err(), "{command}");
            assert!(m.state().unwrap() == before);
            assert_eq!(p.page, STACK_PAGE);
        }
        p.action(&mut m, Key::RightBracket).unwrap();
        assert_eq!(p.selected_call, 1);
        p.action(&mut m, Key::Home).unwrap();
        assert_eq!(p.selected_call, 0);
        p.handle_click(&mut m, X + 58, 155).unwrap();
        assert_eq!((p.page, p.memory), (1, 0x100));
    }

    #[test]
    fn over_follows_a_modified_return_instead_of_waiting_for_pc_plus_three() {
        let mut rom = vec![0; 16 + 16384];
        rom[..5].copy_from_slice(b"NES\x1a\x01");
        rom[16..19].copy_from_slice(&[0x20, 0x10, 0x80]);
        rom[32..38].copy_from_slice(&[0xa9, 0x0a, 0x8d, 0xfc, 1, 0x60]);
        rom[16 + 16380..16 + 16382].copy_from_slice(&[0, 0x80]);
        let mut m = Machine::new(&rom).unwrap();
        let mut p = Probe::new(true, &Value::Null);
        p.action(&mut m, Key::O).unwrap();
        run(&mut p, &mut m);
        assert_eq!((m.cpu().pc, m.call_depth()), (0x800b, 0));
    }
}
