//! Integrated CPU vs. the independent FORGE-ISA reference interpreter.
//! Place code and operands in internal RAM so changing an operand cannot
//! access an I/O port, bank-switch, or encounter DMA. Interrupt entry,
//! OAM, DMC and PPU behavior have separate ROM-based tests.

use crate::{BusConfig, Machine};
use forge_isa::{Cpu, Mode, opcode};
use tetanes_core::cpu::{IrqFlags, Status};

struct TraceBus<'a> {
    memory: &'a mut [u8; 65536],
    events: Vec<(u16, u8, bool)>,
}
impl forge_isa::Bus for TraceBus<'_> {
    fn read(&mut self, addr: u16) -> u8 {
        let val = self.memory[usize::from(addr)];
        self.events.push((addr, val, false));
        val
    }
    fn write(&mut self, addr: u16, val: u8) {
        self.memory[usize::from(addr)] = val;
        self.events.push((addr, val, true));
    }
}

fn byte(seed: &mut u32) -> u8 {
    *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    (*seed >> 24) as u8
}

#[test]
fn unstable_lxa_mask_applies_to_interrupt_stack_too() {
    let mut rom = vec![0; 16 + 16384];
    rom[..6].copy_from_slice(b"NES\x1a\x01\x00");
    rom[16..19].copy_from_slice(&[0xab, 0x11, 0x40]); // LXA #$11, then RTI
    rom[16 + 16378..].copy_from_slice(&[2, 0x80, 0, 0x80, 0x80, 0x81]);
    for (a, want) in [(0, 0), (0x10, 0x10), (0x01, 0x01), (0xff, 0x11)] {
        let mut m = Machine::new(&rom).unwrap();
        m.deck.bus_mut().cpu.acc = a;
        m.deck.bus_mut().cpu.irq_flags.insert(IrqFlags::NMI);
        m.set_bus_trace(Some(BusConfig::default())).unwrap();
        let start = m.cpu();
        m.step().unwrap();
        assert_eq!(m.interrupt(), Some("nmi"));
        assert_eq!(m.cpu().cycles - start.cycles, 2 + 7);
        assert_eq!((m.cpu().a, m.cpu().x), (want, want));
        let flags = 0x100 + u16::from(start.sp) - 2;
        assert_eq!(m.peek(flags) & 2 != 0, want == 0);
        let entry = m.bus_tail(7).collect::<Vec<_>>();
        assert_eq!(
            entry.iter().map(|e| e.kind).collect::<Vec<_>>(),
            [
                "dummy_read",
                "dummy_read",
                "write",
                "write",
                "write",
                "vector",
                "vector"
            ]
        );
        assert_eq!((entry[4].addr, entry[4].value), (flags, m.peek(flags)));
        assert_eq!((entry[5].addr, entry[6].addr), (0xfffa, 0xfffb));
        m.step().unwrap();
        assert_eq!(m.cpu().p & 2 != 0, want == 0);
        assert_eq!(m.cpu().sp, start.sp);
    }
}

#[test]
fn all_encodings_match_reference_model_on_ram() {
    let mut rom = vec![0; 16 + 16384];
    rom[..6].copy_from_slice(b"NES\x1a\x01\x00");
    rom[16 + 16382..].copy_from_slice(&[0xfe, 0x81]);
    let mut ram = Box::new([0u8; 65536]);
    ram[0xfffe..].copy_from_slice(&[0xfe, 0x81]);
    let mut failures = Vec::new();
    let mut seed = 42;
    for region in ["ntsc", "pal"] {
        for code in 0..=255 {
            let mut machine = Machine::with_region(&rom, region).unwrap();
            machine
                .set_bus_trace(Some(BusConfig {
                    capacity: 16,
                    ..BusConfig::default()
                }))
                .unwrap();
            let op = opcode(code);
            for v in &mut ram[..2048] {
                *v = byte(&mut seed);
            }
            for i in 0..128 {
                let pc: usize = if i % 2 == 0 { 0x2fb } else { 0x302 };
                let mut c = Cpu {
                    a: byte(&mut seed),
                    x: byte(&mut seed),
                    y: byte(&mut seed),
                    s: byte(&mut seed),
                    p: 0x24 | (byte(&mut seed) & 0xcb),
                    pc: pc as u16,
                    halt: None,
                };
                let operand = byte(&mut seed);
                ram[pc..pc + 3].copy_from_slice(&[code, operand, byte(&mut seed) % 6]);
                if matches!(op.mode, Mode::IndX | Mode::IndY) {
                    let p = if op.mode == Mode::IndX {
                        operand.wrapping_add(c.x)
                    } else {
                        operand
                    };
                    ram[usize::from(p)] = byte(&mut seed);
                    ram[usize::from(p.wrapping_add(1))] = byte(&mut seed) % 6;
                }
                // Keep RTS's discarded final read inside internal memory.
                if code == 0x60 {
                    ram[0x100 + usize::from(c.s.wrapping_add(2))] &= 7;
                }
                let bus = machine.deck.bus_mut();
                bus.wram[0..2048].copy_from_slice(&ram[..2048]);
                bus.cpu.pc = c.pc;
                bus.cpu.acc = c.a;
                bus.cpu.x = c.x;
                bus.cpu.y = c.y;
                bus.cpu.sp = c.s;
                bus.cpu.status = Status::from_bits_retain(c.p);
                bus.cpu.corrupted = false;
                bus.cpu.irq_flags = IrqFlags::empty();
                let before = machine.cpu();
                machine.clear_bus_events();
                let mut reference = TraceBus {
                    memory: ram.as_mut(),
                    events: Vec::with_capacity(8),
                };
                let event = c.step(&mut reference);
                let stopped = machine.step().is_err();
                let result = machine.cpu();
                let trace: Vec<_> = machine
                    .bus_tail(16)
                    .enumerate()
                    .map(|(j, e)| {
                        assert_eq!(e.cycle, before.cycles + 1 + j as u64);
                        assert_eq!((e.pc, e.opcode), (before.pc, code));
                        (e.addr, e.value, e.access == "w")
                    })
                    .collect();
                if trace != reference.events {
                    failures.push(format!(
                        "{region} {code:02x} {} case {i}: actual={trace:?} expected={:?}",
                        op.mnemonic, reference.events
                    ));
                    break;
                }
                let pc_matches = if stopped {
                    result.pc == before.pc
                } else {
                    result.pc == c.pc
                };
                if stopped != c.halt.is_some()
                    || !pc_matches
                    || (result.a, result.x, result.y, result.p, result.sp)
                        != (c.a, c.x, c.y, c.p, c.s)
                    || u64::from(event.cycles) != result.cycles - before.cycles
                    || machine.wram() != &ram[..2048]
                {
                    failures.push(format!(
                        "{region} {code:02X} {} case {i}: start={before:?}, emulator={result:?}, reference={c:?}, cycles={}, RAM={:?}",
                        op.mnemonic,event.cycles,
                        machine.wram().iter().zip(&ram[..2048]).position(|(a,b)|a!=b)));
                    break;
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
