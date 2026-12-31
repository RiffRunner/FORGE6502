use forge_isa::{Bus, Cpu, MaskProfile, Mode, OPCODES, Policy, Stability, lookup, opcode};

#[test]
fn mnemonic_rows_match_the_preferred_byte_by_linear_scan() {
    use Mode::*;
    let modes = [
        Imp, Acc, Imm, Zp, ZpX, ZpY, Abs, AbsX, AbsY, Ind, IndX, IndY, Rel,
    ];
    let names = OPCODES
        .iter()
        .flat_map(|op| std::iter::once(op.mnemonic).chain(op.aliases().iter().copied()))
        .collect::<std::collections::BTreeSet<_>>();
    for spelling in names {
        let row = forge_isa::encodings(&spelling.to_ascii_lowercase()).unwrap();
        for mode in modes {
            let expected = OPCODES
                .iter()
                .filter(|op| op.mode == mode && op.matches(spelling))
                .min_by_key(|op| (!op.is_official(), op.byte))
                .map(|op| op.byte);
            assert_eq!(
                row.get(mode).map(|op| op.byte),
                expected,
                "{spelling} {mode:?}"
            );
        }
    }
    for bad in ["", "no", "LOAD", "LDÅ", "ADC ", "0xa9", "NOP\0", "sbc@"] {
        assert!(forge_isa::encodings(bad).is_none(), "{bad:?}");
    }
}

#[test]
fn opcode_matrix_invariants() {
    let mut counts = [0; 4];
    for (i, &op) in OPCODES.iter().enumerate() {
        assert_eq!(op.byte as usize, i);
        counts[op.stability as usize] += 1;
        let details = op.details();
        assert!(!details.semantics.is_empty());
        assert_eq!(
            details
                .bus
                .iter()
                .filter(|e| !e.contains('?') && !e.starts_with("halt"))
                .count(),
            op.cycles as usize,
            "{op:?}"
        );
        assert_eq!(
            details
                .bus
                .iter()
                .filter(|e| !e.starts_with("halt"))
                .count(),
            op.max_cycles() as usize,
            "{op:?}"
        );
        assert_eq!(
            details.bus.iter().filter(|e| e.starts_with("DW")).count(),
            usize::from(op.access() == forge_isa::Access::ReadModifyWrite)
        );
        let selected = lookup(op.mnemonic, op.mode).unwrap();
        if op.stability == Stability::Official {
            assert_eq!(selected.byte, op.byte)
        }
        for alias in op.aliases() {
            assert!(op.matches(alias))
        }
        let json = serde_json::to_value(details).unwrap();
        assert_eq!(json["byte"], op.byte);
    }
    assert_eq!(counts, [151, 85, 8, 12]);
    assert_eq!(lookup("nop", Mode::Imp).unwrap().byte, 0xea);
    assert_eq!(lookup("sbc", Mode::Imm).unwrap().byte, 0xe9);
}

#[test]
fn policy_is_encoding_specific() {
    for op in OPCODES {
        assert_eq!(
            Policy::Official.allows(op.byte, true, true, true),
            op.is_official()
        );
        assert_eq!(
            Policy::Manual.allows(op.byte, false, true, true),
            op.is_official()
        );
        assert_eq!(
            Policy::Stable.allows(op.byte, false, true, true),
            matches!(op.stability, Stability::Official | Stability::Stable)
        );
        assert!(Policy::Experimental.allows(op.byte, true, true, true));
        assert_eq!(
            Policy::Experimental.allows(op.byte, true, true, false),
            op.stability != Stability::Jam
        );
    }
    assert!(Policy::Stable.allows(0xa7, false, false, false));
    assert!(!Policy::Stable.allows(0xab, true, true, true));
    assert!(!Policy::Experimental.allows(0xab, false, true, true));
    assert_eq!(Policy::default().to_string(), "stable");
    for p in ["official", "stable", "manual", "experimental"] {
        assert_eq!(p.parse::<Policy>().unwrap().to_string(), p)
    }
    assert!("allow_all".parse::<Policy>().is_err());
}

#[test]
fn exhaustive_binary_adc_and_sbc_ignore_decimal_flag() {
    let mut ram = [0; 65536];
    for opcode in [0x69, 0xe9, 0xeb] {
        ram[0] = opcode;
        for a in 0..=255u8 {
            for b in 0..=255u8 {
                ram[1] = b;
                for flags in [0, 1, 8, 9] {
                    let mut cpu = Cpu {
                        a,
                        p: flags | 0xe6,
                        ..Cpu::default()
                    };
                    let cycles = cpu.step(&mut ram).cycles;
                    let c = (flags & 1) as i16;
                    let answer = if opcode == 0x69 {
                        a as i16 + b as i16 + c
                    } else {
                        a as i16 - b as i16 - 1 + c
                    };
                    let signed = if opcode == 0x69 {
                        a as i8 as i16 + b as i8 as i16 + c
                    } else {
                        a as i8 as i16 - b as i8 as i16 - 1 + c
                    };
                    let carry = if opcode == 0x69 {
                        answer > 255
                    } else {
                        answer >= 0
                    };
                    let result = answer as u8;
                    let mut p = 0x24 | flags & 8 | result & 0x80;
                    if carry {
                        p |= 1
                    }
                    if !(-128..=127).contains(&signed) {
                        p |= 64
                    }
                    if result == 0 {
                        p |= 2
                    }
                    assert_eq!((cpu.a, cpu.p, cpu.pc, cycles), (result, p, 2, 2));
                }
            }
        }
    }
}

#[test]
fn exhaustive_unofficial_rmw_families() {
    let mut ram = [0; 65536];
    for (fused, first, second) in [
        (0xc7, 0xc6, 0xc5),
        (0xe7, 0xe6, 0xe5),
        (0x07, 0x06, 0x05),
        (0x27, 0x26, 0x25),
        (0x47, 0x46, 0x45),
        (0x67, 0x66, 0x65),
    ] {
        ram[..6].copy_from_slice(&[fused, 0xf0, first, 0xf0, second, 0xf0]);
        for a in 0..=255u8 {
            for mem in 0..=255u8 {
                for p in [0x24, 0xed] {
                    let mut cpu = Cpu {
                        a,
                        p,
                        ..Cpu::default()
                    };
                    let mut split = Cpu { pc: 2, ..cpu };
                    ram[0xf0] = mem;
                    assert_eq!(cpu.step(&mut ram).cycles, 5);
                    let got = ram[0xf0];
                    ram[0xf0] = mem;
                    assert_eq!(split.step(&mut ram).cycles, 5);
                    assert_eq!(split.step(&mut ram).cycles, 3);
                    cpu.pc = split.pc;
                    assert_eq!(cpu, split);
                    assert_eq!(got, ram[0xf0]);
                }
            }
        }
    }
}

#[derive(Default)]
struct Log {
    events: Vec<(u16, u8, bool)>,
    data: std::collections::BTreeMap<u16, u8>,
}
impl Bus for Log {
    fn read(&mut self, addr: u16) -> u8 {
        let b = *self.data.get(&addr).unwrap_or(&0);
        self.events.push((addr, b, false));
        b
    }
    fn write(&mut self, addr: u16, value: u8) {
        self.data.insert(addr, value);
        self.events.push((addr, value, true));
    }
}

#[test]
fn indexed_bus_side_effects_and_unstable_masks() {
    let mut bus = Log::default();
    let mut cpu = Cpu {
        x: 2,
        ..Cpu::default()
    };
    bus.data
        .extend([(0, 0x1e), (1, 255), (2, 0x20), (0x2101, 3)]);
    assert_eq!(cpu.step(&mut bus).cycles, 7);
    assert_eq!(
        bus.events,
        [
            (0, 0x1e, false),
            (1, 255, false),
            (2, 0x20, false),
            (0x2001, 0, false),
            (0x2101, 3, false),
            (0x2101, 3, true),
            (0x2101, 6, true)
        ]
    );
    let mut ram = [0; 65536];
    ram[0] = 0xab;
    ram[1] = 255;
    for (mask, expected) in [
        (MaskProfile::ReferenceEE, 0xee),
        (MaskProfile::AllOnes, 0xff),
        (MaskProfile::Custom(0), 0),
    ] {
        let mut cpu = Cpu::default();
        cpu.step_with_profile(&mut ram, mask);
        assert_eq!((cpu.a, cpu.x), (expected, expected));
    }
}

#[test]
fn wrap_and_stack_semantics() {
    let mut ram = [0; 65536];
    ram[..3].copy_from_slice(&[0x6c, 0xff, 0x12]);
    ram[0x12ff] = 0x34;
    ram[0x1200] = 0x56;
    ram[0x1300] = 0xaa;
    let mut cpu = Cpu {
        s: 0,
        ..Cpu::default()
    };
    cpu.step(&mut ram);
    assert_eq!(cpu.pc, 0x5634);
    ram[0x5634..0x5637].copy_from_slice(&[0x20, 0x00, 0x70]);
    ram[0x7000] = 0x60;
    cpu.step(&mut ram);
    assert_eq!(
        (cpu.pc, cpu.s, ram[0x100], ram[0x1ff]),
        (0x7000, 254, 0x56, 0x36)
    );
    cpu.step(&mut ram);
    assert_eq!((cpu.pc, cpu.s), (0x5637, 0));
    cpu.pc = 0xfffe;
    ram[0xfffe] = 0xd0;
    ram[0xffff] = 0x80;
    assert_eq!(cpu.step(&mut ram).cycles, 4);
    assert_eq!(cpu.pc, 0xff80);
    ram[0xff80] = 2;
    cpu.step(&mut ram);
    assert!(cpu.halt.is_some());
    assert_eq!(cpu.step(&mut ram).cycles, 1);
    assert_eq!(opcode(0x02).stability, Stability::Jam);
}

#[test]
fn mnemonic_index_matches_exhaustive_selection() {
    for op in &OPCODES {
        for name in std::iter::once(op.mnemonic).chain(op.aliases().iter().copied()) {
            let direct = OPCODES
                .iter()
                .filter(|p| p.mode == op.mode && p.matches(name))
                .min_by_key(|p| (!p.is_official(), p.byte))
                .unwrap();
            assert_eq!(
                lookup(&name.to_ascii_lowercase(), op.mode).unwrap().byte,
                direct.byte
            );
        }
    }
    for bad in ["", "a", "xx", "ASL\0", "ÉÑ", "LDAAA", "ADC."] {
        assert!(lookup(bad, Mode::Imm).is_none())
    }
}
