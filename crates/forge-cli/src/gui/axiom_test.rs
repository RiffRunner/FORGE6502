//! A real AXIOM build and a register-accurate bank switching fixture.
//! The tests run Probe's actual command, key, click and replay handlers.
use super::*;
use serde_json::json;

pub(super) const PROGRAM: &str = "target nes {
    mapper = nrom
}
zp score: u8 = 0
zp shown: u8 = 0
zp mirror: u8 = 0

@noinline
fn increment() {
    score +%= 1
    local shadow: u8 = score
    shown = shadow
}
@reset
fn main() {
    loop {
        increment()
        mirror = shown
    }
}
";

pub(super) fn cartridge() -> (Machine, Value) {
    let build =
        crate::project::build(Path::new("probe.ax"), &crate::Args::default(), PROGRAM).unwrap();
    let map = build.debug_info();
    (
        Machine::with_timing(&build.image.rom, "ntsc", 5, "mesen").unwrap(),
        map,
    )
}

fn compiled() -> (Machine, Probe) {
    let (m, map) = cartridge();
    let mut p = Probe::new(true, &map);
    let file = p
        .listing
        .files
        .iter()
        .position(|f| f.ends_with("probe.ax"))
        .unwrap();
    p.listing.source.insert(file, source_lines(PROGRAM));
    (m, p)
}

fn run(m: &mut Machine, p: &mut Probe) {
    for _ in 0..3 {
        p.advance(m, [0, 0]).unwrap();
        if p.goal == Goal::Paused {
            return;
        }
    }
    panic!(
        "Still running after three frames. PC {:04X}   {}",
        m.cpu().pc,
        p.notice
    );
}
fn location(m: &Machine, p: &Probe) -> usize {
    p.listing.location(Site::here(m)).unwrap().1
}
fn act(m: &mut Machine, p: &mut Probe, k: Key) {
    p.action(m, k).unwrap();
    run(m, p);
}

#[test]
fn compile_then_step_into_over_and_back_at_source_boundaries() {
    let (mut m, mut p) = compiled();
    p.execute(&mut m, "until probe.ax:17").unwrap();
    run(&mut m, &mut p);
    assert_eq!(location(&m, &p), 17);
    let call = m.state().unwrap();
    act(&mut m, &mut p, Key::S);
    assert_eq!(location(&m, &p), 10);
    act(&mut m, &mut p, Key::S);
    assert_eq!(location(&m, &p), 11);
    let score = p.listing.symbols["score"];
    assert_eq!(m.peek(score), 1);
    act(&mut m, &mut p, Key::Q);
    assert_eq!(location(&m, &p), 10);
    assert_eq!(m.peek(score), 0);
    p.execute(&mut m, "back source").unwrap();
    assert!(m.state().unwrap() == call);
    act(&mut m, &mut p, Key::D);
    assert_eq!(location(&m, &p), 18);
    assert_eq!(m.peek(score), 1);
    assert_eq!(m.peek(p.listing.symbols["shown"]), 1);
    assert_eq!(m.peek(p.listing.symbols["mirror"]), 0);
}

#[test]
fn line_gutter_and_conditional_breaks_stop_before_the_statement_once() {
    let (mut m, mut p) = compiled();
    p.execute(&mut m, "goto probe.ax:10").unwrap();
    let mut canvas = Display::new();
    canvas.paint(&mut p, &mut m);
    let y = BODY + 26 + 2 * 17;
    p.handle_click(&mut m, X + 8, y).unwrap();
    assert_eq!(p.breaks.len(), 1);
    assert!(p.stop_record(&m, 0).unwrap().2.ends_with("probe.ax:10"));
    p.handle_click(&mut m, X + 8, y).unwrap();
    assert!(p.breaks.is_empty());
    p.handle_click(&mut m, X + 90, y + 17).unwrap();
    assert_eq!(p.listing.location(p.cursor(&m)).unwrap().1, 11);
    p.execute(&mut m, "break :10 if @score == 2").unwrap();
    p.execute(&mut m, "eval @score").unwrap();
    assert!(p.notice.contains("= 0 "));
    act(&mut m, &mut p, Key::Space);
    assert_eq!(location(&m, &p), 10);
    assert_eq!(m.peek(p.listing.symbols["score"]), 2);
    assert!(p.notice.starts_with("Breakpoint"));
    assert!(
        p.execute(&mut m, "edit B1 break :10 if @absent > 0")
            .is_err()
    );
    assert_eq!(
        p.stop_record(&m, 0).unwrap().2,
        "break probe.ax:10 if @score == 2"
    );
    p.execute(&mut m, "edit B1 break :11 if @score > 2")
        .unwrap();
    act(&mut m, &mut p, Key::Space);
    assert_eq!(location(&m, &p), 11);
    assert_eq!(m.peek(p.listing.symbols["score"]), 3);
    act(&mut m, &mut p, Key::Space);
    assert_eq!(location(&m, &p), 11);
    assert_eq!(m.peek(p.listing.symbols["score"]), 4);
    p.execute(&mut m, "delete B1").unwrap();
    p.execute(&mut m, "watch w shown if @score == 5").unwrap();
    act(&mut m, &mut p, Key::Space);
    assert_eq!(m.peek(p.listing.symbols["shown"]), 5);
    assert!(p.notice.starts_with("Watch"));
    assert!(
        p.execute(&mut m, "until :7")
            .unwrap_err()
            .contains("No linked code")
    );
    assert!(p.execute(&mut m, "goto :0").is_err());
}

#[test]
fn inactive_bank_source_selection_never_uses_the_other_banks_bytes_or_stop() {
    let mut rom = vec![0xff; 16 + 4 * 0x4000];
    rom[..16].fill(0);
    rom[..7].copy_from_slice(b"NES\x1a\x04\x00\x20");
    let bank0 = 16;
    let bank1 = 16 + 0x4000;
    let fixed = 16 + 3 * 0x4000;
    rom[bank0..bank0 + 5].copy_from_slice(&[0xa9, 0x11, 0x4c, 0, 0xc0]);
    rom[bank1..bank1 + 6].copy_from_slice(&[0xa2, 0x2a, 0xe8, 0x4c, 0x00, 0x80]);
    rom[fixed..fixed + 8].copy_from_slice(&[0xa9, 1, 0x8d, 0x20, 0xc0, 0x4c, 0, 0x80]);
    rom[fixed + 0x3ffc..fixed + 0x3ffe].copy_from_slice(&[0, 0x80]);
    let mut m = Machine::new(&rom).unwrap();
    let map = json!({
        "instructions":[
            [bank0,0,32768,"town/actors.ax",7,"LDA #$11",2],
            [bank0+2,0,32770,"town/actors.ax",8,"JMP $C000",3],
            [bank1,1,32768,"bay/actors.ax",7,"LDX #$2A",2],
            [bank1+2,1,32770,"bay/actors.ax",8,"INX",2],
            [bank1+3,1,32771,"bay/actors.ax",9,"JMP $8000",3]
        ],
        "symbols":{"bay_entry":32768,"town_entry":32768},
        "banks":{"bay_entry":1,"town_entry":0}
    });
    let mut p = Probe::new(true, &map);
    assert_eq!(m.prg_offset(0x8000), Some(0));
    assert!(
        p.execute(&mut m, "goto actors.ax:7")
            .unwrap_err()
            .contains("Ambiguous")
    );
    p.execute(&mut m, r"goto bay\actors.ax:7").unwrap();
    let site = p.cursor(&m);
    assert_eq!(site.offset, Some(0x4000));
    let (bytes, text, _) = instruction(&m, site, &p.listing);
    assert_eq!((bytes.as_str(), text.as_str()), ("A2 2A", "LDX #$2A"));
    p.navigate(&m, 1);
    assert_eq!(p.cursor(&m).offset, Some(0x4002));
    p.navigate(&m, -1);
    assert_eq!(p.cursor(&m), site);
    p.action(&mut m, Key::F6).unwrap();
    assert_eq!(p.browser.pos, (1, 7));
    p.action(&mut m, Key::F9).unwrap();
    assert_eq!(p.breaks[0].target, Target::Linked(site));
    p.action(&mut m, Key::F9).unwrap();
    assert!(p.breaks.is_empty());
    p.execute(&mut m, "break :7").unwrap();
    assert_eq!(p.breaks[0].target, Target::Line((1, 7)));
    p.action(&mut m, Key::B).unwrap();
    p.action(&mut m, Key::Enter).unwrap();
    assert_eq!(p.cursor(&m), site);
    p.execute(&mut m, "break bay_entry").unwrap();
    assert!(p.breaks[0].target == Target::Linked(site));
    p.execute(&mut m, "edit B1 break bay_entry if a == 1")
        .unwrap();
    assert_eq!(m.prg_offset(0x8000), Some(0));
    act(&mut m, &mut p, Key::Space);
    assert_eq!(Site::here(&m), site);
    assert_eq!(m.cpu().a, 1);
    assert_eq!(m.cpu().x, 0);
    act(&mut m, &mut p, Key::I);
    assert_eq!(m.cpu().x, 0x2a);
    p.execute(&mut m, "back 5").unwrap();
    assert_eq!(m.prg_offset(0x8000), Some(0));
    assert_eq!(m.cpu().pc, 0x8002);
    assert_eq!(m.cpu().a, 0x11);
}

#[test]
fn reverse_mid_replay_reapplies_controller_changes_within_one_frame() {
    let (mut m, mut p) = compiled();
    p.action(&mut m, Key::R).unwrap();
    let mut expected = Vec::new();
    for n in 0..15 {
        let pad = [n, n ^ 0x0a];
        m.pad(0, pad[0]);
        m.pad(1, pad[1]);
        expected.push(m.state().unwrap());
        p.action(&mut m, Key::I).unwrap();
        p.advance(&mut m, pad).unwrap();
    }
    p.action(&mut m, Key::R).unwrap();
    assert_eq!(p.movie.as_ref().unwrap().frames.len(), 0);
    act(&mut m, &mut p, Key::P);
    assert!(p.notice.starts_with("Replay matched 0 frames"));
    assert_eq!(p.timeline.past.len(), 1);
    p.execute(&mut m, "back 5").unwrap();
    assert!(m.state().unwrap() == expected[10]);
    assert!(p.movie.is_none());
    p.execute(&mut m, "back 7").unwrap();
    assert!(m.state().unwrap() == expected[3]);
    p.action(&mut m, Key::Backspace).unwrap();
    assert!(m.state().unwrap() == expected[2]);
    for cmd in [
        "back 0",
        "back 3",
        "back 99999999999999999999999",
        "back frame",
        "back source 2",
    ] {
        assert!(p.execute(&mut m, cmd).is_err(), "{cmd}");
        assert!(m.state().unwrap() == expected[2]);
    }
}

#[test]
fn reverse_frames_retain_the_earliest_checkpoint_and_truncate_the_new_future() {
    let (mut m, mut p) = compiled();
    let mut states = Vec::new();
    for _ in 0..3 {
        states.push(m.state().unwrap());
        act(&mut m, &mut p, Key::F);
    }
    act(&mut m, &mut p, Key::H);
    assert!(m.state().unwrap() == states[2]);
    p.execute(&mut m, "back frame").unwrap();
    assert!(m.state().unwrap() == states[1]);
    act(&mut m, &mut p, Key::F);
    assert!(m.state().unwrap() == states[2]);
    p.execute(&mut m, "back frame").unwrap();
    p.execute(&mut m, "back frame").unwrap();
    assert!(m.state().unwrap() == states[0]);
}

#[test]
fn generated_gaps_and_repeated_line_copies_are_distinct_from_unmapped_source() {
    let mut rom = vec![0xea; 16 + 0x4000];
    rom[..16].fill(0);
    rom[..5].copy_from_slice(b"NES\x1a\x01");
    rom[16..16 + 11].copy_from_slice(&[0xa9, 0, 0xea, 0xe8, 0xe8, 0xea, 0xe8, 0xe8, 0x4c, 0, 0x80]);
    rom[16 + 0x3ffc..16 + 0x3ffe].copy_from_slice(&[0, 0x80]);
    let map = json!({"instructions":[
        [16,0,32768,"data.ax",1,"LDA #0",2],
        [19,0,32771,"helper.ax",6,"INX",2],[20,0,32772,"helper.ax",6,"INX",2],
        [22,0,32774,"helper.ax",6,"INX",2],[23,0,32775,"helper.ax",6,"INX",2],
        [24,0,32776,"data.ax",2,"JMP $8000",3]
    ], "locals":[
        {"function":"update","name":"player","address":5},
        {"function":"nested","name":"temp","address":2},
        {"function":"nested","name":"temp","address":3}
    ]});
    let mut m = Machine::new(&rom).unwrap();
    let mut p = Probe::new(true, &map);
    p.execute(&mut m, "eval @update.player").unwrap();
    assert!(p.execute(&mut m, "eval @nested.temp").is_err());
    act(&mut m, &mut p, Key::S);
    assert_eq!(m.cpu().pc, 0x8003); // skips unmapped $8002
    p.execute(&mut m, "break helper.ax:6").unwrap();
    act(&mut m, &mut p, Key::Space);
    assert_eq!(m.cpu().pc, 0x8003);
    act(&mut m, &mut p, Key::Space);
    assert_eq!(m.cpu().pc, 0x8006);
    assert_eq!(m.cpu().x, 2);
    act(&mut m, &mut p, Key::Space);
    assert_eq!(m.cpu().pc, 0x8003);
    assert_eq!(m.cpu().x, 4);
}

#[test]
fn rewind_and_f2_restore_preserve_callers_for_step_out() {
    let (mut m, mut p) = compiled();
    p.execute(&mut m, "until probe.ax:10").unwrap();
    run(&mut m, &mut p);
    assert_eq!(m.call_depth(), 1);
    let calls = m.calls();
    let history = m.history();
    p.action(&mut m, Key::F2).unwrap();
    act(&mut m, &mut p, Key::S);
    assert_eq!(location(&m, &p), 11);
    act(&mut m, &mut p, Key::Q);
    assert_eq!(m.calls(), calls);
    assert_eq!(m.history(), history);
    act(&mut m, &mut p, Key::U);
    assert_eq!(location(&m, &p), 18);
    let returned = m.state().unwrap();
    p.action(&mut m, Key::F3).unwrap();
    assert_eq!(m.calls(), calls);
    assert_eq!(m.history(), history);
    act(&mut m, &mut p, Key::F12);
    assert!(m.state().unwrap() == returned);
}

#[test]
fn source_next_steps_over_a_real_nmi_and_step_into_exposes_it() {
    let mut rom = vec![0xea; 16 + 0x4000];
    rom[..16].fill(0);
    rom[..5].copy_from_slice(b"NES\x1a\x01");
    rom[16..25].copy_from_slice(&[0xa9, 0x80, 0x8d, 0, 0x20, 0xea, 0x4c, 0x05, 0x80]);
    rom[32..35].copy_from_slice(&[0xe6, 0, 0x40]);
    rom[16 + 0x3ffa..16 + 0x4000].copy_from_slice(&[0x10, 0x80, 0, 0x80, 0x10, 0x80]);
    let map = json!({"instructions":[
        [21,0,32773,"main.ax",5,"NOP",2],[22,0,32774,"main.ax",6,"JMP $8005",3],
        [32,0,32784,"main.ax",10,"INC $00",5],[34,0,32786,"main.ax",11,"RTI",6]
    ]});
    let mut m = Machine::with_timing(&rom, "ntsc", 3, "mesen").unwrap();
    assert!(m.run_to_pc(0x8010, 70_000).unwrap());
    let count = m.instructions() - 1;
    m.reset();
    for _ in 0..count {
        m.step().unwrap();
    }
    assert_eq!(m.call_depth(), 0);
    let before = m.state().unwrap();
    let mut p = Probe::new(true, &map);
    act(&mut m, &mut p, Key::S);
    assert_eq!(location(&m, &p), 10);
    assert_eq!(m.call_depth(), 1);
    act(&mut m, &mut p, Key::Q);
    assert!(m.state().unwrap() == before);
    p.execute(&mut m, "next").unwrap();
    run(&mut m, &mut p);
    assert_eq!(m.call_depth(), 0);
    assert!(matches!(location(&m, &p), 5 | 6));
    assert_eq!(m.peek(0), 1);
}

#[test]
fn changed_source_with_same_rom_crc_never_shows_the_wrong_source_text() {
    let (mut m, _) = cartridge();
    let name = "std/nes.ax";
    let actual = crate::project::embedded(name).unwrap();
    let crc = crc32fast::hash(actual.as_bytes());
    let mut map = json!({
        "instructions":[[16,0,32768,name,12,"INC $00",5]],
        "source_crc32":{(name):format!("{:08x}",crc^1)}
    });
    let mut p = Probe::new(true, &map);
    let err = p.execute(&mut m, "break nes.ax:12 if x == 1").unwrap_err();
    assert!(err.contains("Source changed"));
    assert!(p.breaks.is_empty());
    p.execute(&mut m, "goto 8000").unwrap();
    let mut display = Display::new();
    display.paint(&mut p, &mut m);
    assert_eq!(p.listing.drift[&0], crc);
    assert!(p.listing.source[&0].is_empty());
    p.action(&mut m, Key::F6).unwrap();
    display.paint(&mut p, &mut m);
    assert!(p.notice.contains("Source changed"));
    for key in [Key::B, Key::G, Key::F9, Key::E, Key::Enter] {
        assert!(
            p.action(&mut m, key)
                .unwrap_err()
                .contains("Source changed")
        );
        assert!(p.breaks.is_empty());
    }
    p.action(&mut m, Key::F6).unwrap();
    assert!(p.execute(&mut m, "until :12").is_err());
    p.execute(&mut m, "break 8000").unwrap();
    assert_eq!(p.breaks.len(), 1);
    map["source_crc32"][name] = json!(format!("{crc:08x}"));
    let mut restored = Probe::new(true, &map);
    restored.execute(&mut m, "goto nes.ax:12").unwrap();
    assert_eq!(restored.listing.source[&0], source_lines(actual));
    assert!(restored.listing.drift.is_empty());
}

#[test]
fn returning_to_the_middle_of_a_line_does_not_retrigger_its_breakpoint() {
    let mut rom = vec![0xea; 16 + 0x4000];
    rom[..16].fill(0);
    rom[..5].copy_from_slice(b"NES\x1a\x01");
    rom[16..24].copy_from_slice(&[0x20, 0x10, 0x80, 0xe6, 0, 0x4c, 0, 0x80]);
    rom[32..35].copy_from_slice(&[0xe6, 1, 0x60]);
    rom[16 + 0x3ffc..16 + 0x3ffe].copy_from_slice(&[0, 0x80]);
    let map = json!({"instructions":[
        [16,0,32768,"call.ax",5,"JSR $8010",6],[19,0,32771,"call.ax",5,"INC $00",5],
        [21,0,32773,"call.ax",7,"JMP $8000",3],
        [32,0,32784,"call.ax",12,"INC $01",5],[34,0,32786,"call.ax",13,"RTS",6]
    ]});
    let mut m = Machine::new(&rom).unwrap();
    let mut p = Probe::new(true, &map);
    p.execute(&mut m, "break call.ax:5").unwrap();
    act(&mut m, &mut p, Key::Space);
    assert_eq!(m.cpu().pc, 0x8000);
    act(&mut m, &mut p, Key::I);
    assert_eq!(m.cpu().pc, 0x8010);
    p.action(&mut m, Key::F2).unwrap();
    act(&mut m, &mut p, Key::Space);
    assert_eq!(m.cpu().pc, 0x8000);
    assert_eq!((m.peek(0), m.peek(1)), (1, 1));
    let state = m.state().unwrap();
    act(&mut m, &mut p, Key::Q);
    assert_eq!(m.cpu().pc, 0x8005);
    act(&mut m, &mut p, Key::Q);
    assert_eq!(m.cpu().pc, 0x8012);
    act(&mut m, &mut p, Key::Space);
    assert!(m.state().unwrap() == state);
    p.action(&mut m, Key::F3).unwrap();
    act(&mut m, &mut p, Key::Space);
    assert!(m.state().unwrap() == state);
}

#[test]
fn returning_from_nmi_continues_a_partly_executed_source_statement() {
    let mut rom = vec![0xea; 16 + 0x4000];
    rom[..16].fill(0);
    rom[..5].copy_from_slice(b"NES\x1a\x01");
    rom[16..21].copy_from_slice(&[0xa9, 0x80, 0x8d, 0, 0x20]);
    rom[16 + 0x3fe0] = 0x40;
    rom[16 + 0x3ffa..16 + 0x4000].copy_from_slice(&[0xe0, 0xbf, 0, 0x80, 0xe0, 0xbf]);
    let mut m = Machine::new(&rom).unwrap();
    assert!(m.run_to_pc(0xbfe0, 70_000).unwrap());
    let pc = m.calls()[0]["caller"].as_u64().unwrap() as u16;
    assert!((0x8006..0xbfde).contains(&pc));
    let off = pc - 0x8000 + 16;
    let map = json!({"instructions":[
        [off-1,0,pc-1,"line.ax",7,"NOP",2],[off,0,pc,"line.ax",7,"NOP",2],
        [off+1,0,pc+1,"line.ax",8,"NOP",2],
        [16+0x3fe0,0,0xbfe0,"line.ax",11,"RTI",6]
    ]});
    m.reset();
    assert!(m.run_to_pc(pc - 1, 70_000).unwrap());
    let mut p = Probe::new(true, &map);
    p.execute(&mut m, "break line.ax:7").unwrap();
    p.execute(&mut m, "break line.ax:8").unwrap();
    act(&mut m, &mut p, Key::S);
    assert_eq!(m.cpu().pc, 0xbfe0);
    act(&mut m, &mut p, Key::Space);
    assert_eq!(m.cpu().pc, pc + 1);
    act(&mut m, &mut p, Key::Q);
    assert_eq!(m.cpu().pc, 0xbfe0);
    act(&mut m, &mut p, Key::Space);
    assert_eq!(m.cpu().pc, pc + 1);
}

#[test]
fn source_titles_preserve_filenames_and_edits_roundtrip_names_with_spaces() {
    let mut listing = Listing::new(&json!({"instructions":[
        [16,0,32768,r"C:\Users\local\example\project tree\src\main file.ax",5,"NOP",2],
        [17,0,32769,"a/b/long_filename_repeated_long_filename_and_suffix.ax",6,"NOP",2],
        [18,0,32770,"wat.ax",7,"NOP",2],
        [19,0,32771,"gâme.ax",8,"NOP",2]
    ]}));
    assert_eq!(listing.file_caption(0), "src/main file.ax");
    assert!(listing.file_caption(1).ends_with("_and_suffix.ax"));
    assert_eq!(listing.file_caption(1).len(), 38);
    assert_eq!(listing.file_caption(2), "wat.ax");
    let site = Site {
        pc: 32768,
        offset: Some(0),
    };
    let arg = listing.line_name((0, 5));
    assert_eq!(arg, "#1:5");
    assert_eq!(listing.target(&arg, site).unwrap(), Target::Line((0, 5)));
    assert!(listing.target("#0:5", site).is_err());
    assert_eq!(listing.line_name((3, 8)), "#4:8");
    assert_eq!(listing.target("#4:8", site).unwrap(), Target::Line((3, 8)));
    assert!(listing.target("#5:8", site).is_err());
}

#[test]
fn replay_continues_with_recorded_inputs_across_source_stops_steps_and_frames() {
    let (mut m, mut p) = compiled();
    p.action(&mut m, Key::R).unwrap();
    // Record many changes within the first video frame.
    let mut after_step = Vec::new();
    for i in 0..48 {
        p.action(&mut m, Key::I).unwrap();
        p.advance(&mut m, [i ^ 0x21, i ^ 0x40]).unwrap();
        after_step.push(m.state().unwrap());
    }
    p.action(&mut m, Key::F).unwrap();
    p.advance(&mut m, [0x10, 0x80]).unwrap();
    let frame = m.state().unwrap();
    p.action(&mut m, Key::F).unwrap();
    p.advance(&mut m, [1, 2]).unwrap();
    p.action(&mut m, Key::R).unwrap();
    let end = m.state().unwrap();
    assert!(p.execute(&mut m, "resume").is_err());
    p.execute(&mut m, "break probe.ax:10 if @score == 2")
        .unwrap();
    p.execute(&mut m, "replay").unwrap();
    run(&mut m, &mut p);
    assert!(p.notice.starts_with("Breakpoint"));
    assert!(p.replaying());
    let count = m.instructions() as usize;
    assert!(count < after_step.len());
    p.action(&mut m, Key::I).unwrap();
    p.advance(&mut m, [0xff, 0xff]).unwrap();
    assert!(m.state().unwrap() == after_step[count]);
    p.execute(&mut m, "disable B1").unwrap();
    act(&mut m, &mut p, Key::F);
    assert!(m.state().unwrap() == frame);
    p.execute(&mut m, "resume").unwrap();
    run(&mut m, &mut p);
    assert!(
        p.notice.starts_with("Replay matched 2 frames"),
        "{}",
        p.notice
    );
    assert!(m.state().unwrap() == end);
    assert!(!p.replaying());
    assert!(p.action(&mut m, Key::Y).is_err());
    p.action(&mut m, Key::P).unwrap();
    p.action(&mut m, Key::Space).unwrap();
    assert!(p.replaying());
    p.action(&mut m, Key::Space).unwrap();
    assert!(!p.replaying());
    p.advance(&mut m, [1, 4]).unwrap();
    assert_eq!(m.pads(), [1, 4]);
}

#[test]
fn a_terminal_watchpoint_does_not_advance_one_extra_opcode_on_resume() {
    let (mut m, mut p) = compiled();
    p.execute(&mut m, "until probe.ax:10").unwrap();
    run(&mut m, &mut p);
    p.action(&mut m, Key::R).unwrap();
    p.action(&mut m, Key::I).unwrap();
    p.advance(&mut m, [1, 0x80]).unwrap();
    p.action(&mut m, Key::R).unwrap();
    let end = m.state().unwrap();
    p.execute(&mut m, "watch w score").unwrap();
    act(&mut m, &mut p, Key::P);
    assert!(p.notice.starts_with("Watch"));
    assert!(p.replaying());
    assert!(m.state().unwrap() == end);
    act(&mut m, &mut p, Key::Y);
    assert!(p.notice.starts_with("Replay matched 0 frames"));
    assert!(!p.replaying());
    assert!(m.state().unwrap() == end);
}

#[test]
fn call_table_links_a_real_axiom_statement_and_its_continuation() {
    let (mut m, mut p) = compiled();
    p.execute(&mut m, "until probe.ax:11").unwrap();
    run(&mut m, &mut p);
    let before = m.state().unwrap();
    for (command, line) in [("caller", 17), ("return", 18), ("entry", 10)] {
        p.execute(&mut m, command).unwrap();
        let site = p.cursor(&m);
        assert_eq!(p.listing.location(site).unwrap().1, line);
        assert!(m.state().unwrap() == before);
    }
    p.execute(&mut m, "back call").unwrap();
    assert_eq!(location(&m, &p), 10);
    let entry = m.call_frames()[0];
    assert_eq!(entry.entry_instruction, m.instructions());
    p.action(&mut m, Key::K).unwrap();
    act(&mut m, &mut p, Key::U);
    assert_eq!(location(&m, &p), 18);
    assert_eq!(m.cpu().pc, entry.return_pc);
    assert_eq!(m.peek(p.listing.symbols["score"]), 1);
}

#[test]
fn browser_never_moves_a_breakpoint_off_an_unmapped_line() {
    let (mut m, mut p) = compiled();
    let zero = m.state().unwrap();
    p.execute(&mut m, "goto probe.ax:10").unwrap();
    let mut display = Display::new();
    display.paint(&mut p, &mut m);
    assert!(
        p.handle_click(&mut m, X + 4, BODY + 26)
            .unwrap_err()
            .contains("No linked code")
    );
    p.handle_click(&mut m, X + 88, BODY + 26).unwrap();
    let file = p.listing.file_id("probe.ax").unwrap();
    assert_eq!((p.page, p.browser.pos), (SOURCE_PAGE, (file, 8)));
    assert!(p.notice.contains("linked"));
    for key in [Key::B, Key::E, Key::F9, Key::G, Key::Enter] {
        assert!(
            p.action(&mut m, key)
                .unwrap_err()
                .contains("No linked code")
        );
        assert!(p.breaks.is_empty());
        assert!(p.goal == Goal::Paused);
    }
    p.action(&mut m, Key::RightBracket).unwrap();
    assert_eq!(p.browser.pos.1, 10);
    p.action(&mut m, Key::E).unwrap();
    let mut command = p.command.take().unwrap();
    assert_eq!(command, "break probe.ax:10 if ");
    command.push_str("@score == 1");
    p.execute(&mut m, &command).unwrap();
    p.action(&mut m, Key::E).unwrap();
    let edit = p.command.take().unwrap();
    assert_eq!(edit, format!("edit B1 {command}"));
    p.execute(&mut m, &edit.replace("== 1", "== 2")).unwrap();
    assert!(m.state().unwrap() == zero);
    act(&mut m, &mut p, Key::Space);
    assert_eq!(p.page, 0);
    assert_eq!(location(&m, &p), 10);
    assert_eq!(m.peek(p.listing.symbols["score"]), 2);
    assert!(p.notice.starts_with("Breakpoint"));
    p.handle_click(&mut m, X + 544, BODY + 4).unwrap();
    p.execute(&mut m, "find mirror = shown").unwrap();
    assert_eq!(p.browser.pos.1, 18);
    act(&mut m, &mut p, Key::G);
    assert_eq!(location(&m, &p), 18);
    assert_eq!(m.peek(p.listing.symbols["score"]), 3);
}
