use forge_asm::*;

fn image(src: &str, cfg: &Config) -> Result<Image, Error> {
    let object = assemble("unit.s", src, cfg)?;
    link(&[object], cfg)
}
fn rom(src: &str) -> Image {
    image(src, &Config::default()).unwrap()
}
fn bytes(src: &str) -> Vec<u8> {
    let img = rom(src);
    img.listing
        .iter()
        .filter(|l| l.file == "unit.s")
        .flat_map(|l| l.bytes.iter().copied())
        .collect()
}

#[test]
fn every_encoding_reassembles_exactly() {
    let cfg = Config {
        policy: Policy::Experimental,
        allow_jam: true,
        ..Config::default()
    };
    for op in OPCODES {
        for arg in [0, 0x7f, 0x80, 0xff] {
            // A relative $FF would branch into the displacement byte.
            // Invalid overlapping code is covered by the adversarial suite.
            let arg = if op.mode == Mode::Rel && arg == 0xff {
                0xfe
            } else {
                arg
            };
            let raw = [op.byte, arg, if arg > 128 { 0xab } else { 0 }];
            let raw = &raw[..op.len as usize];
            let source = disassemble(raw, 0x8000);
            let linked = image(&source, &cfg).unwrap_or_else(|e| panic!("{source} {e}"));
            assert_eq!(&linked.rom[16..16 + raw.len()], raw, "{source}");
            assert_eq!(linked.listing[0].cycles, op.cycles);
        }
    }
}

#[test]
fn branch_edges_and_cascade() {
    assert_eq!(bytes("bne $8081\nbeq $7f84"), [0xd0, 127, 0xf0, 128]);
    let im = rom("bne done\nbcc far\nrts\n.res 124\ndone: rts\n.res 128\nfar: rti");
    assert_eq!(
        &im.rom[16..26],
        &[0xf0, 3, 0x4c, 0x87, 0x80, 0xb0, 3, 0x4c, 8, 0x81]
    );
    assert_eq!(im.listing[0].line, im.listing[1].line);
    assert_eq!(im.listing[0].cycles, 2);
    assert_eq!(im.listing[1].cycles, 3);
    assert_eq!(
        image(".exact on\nbcs $ff00", &Config::default())
            .unwrap_err()
            .code,
        "E3104"
    );
}

#[test]
fn all_policy_gates_and_relinking() {
    let official = Config {
        policy: Policy::Official,
        ..Config::default()
    };
    let manual = Config {
        policy: Policy::Manual,
        ..Config::default()
    };
    let sensitive = Config {
        allow_sensitive: true,
        ..manual.clone()
    };
    let jam = Config {
        allow_jam: true,
        ..manual.clone()
    };
    let experimental = Config {
        policy: Policy::Experimental,
        ..Config::default()
    };
    assert_eq!(Config::default().policy, Policy::Stable);
    for s in [
        "LAX $42",
        "ISB $01",
        "NOP@$1a",
        "USBC #1",
        "SBC@$eb #$10",
        ".opcode $a7,$ff",
    ] {
        assert!(image(s, &official).is_err(), "{s}");
        assert!(image(s, &manual).is_ok(), "{s}");
        assert!(assemble_generated("g.s", s, &manual).is_err(), "{s}");
        assert!(
            assemble_generated("g.s", &format!(".explicit\n{s}\n.endexplicit"), &manual).is_ok(),
            "{s}"
        );
        assert!(
            assemble_generated("g.s", s, &Config::default()).is_ok(),
            "{s}"
        );
        let obj = assemble("asm.s", s, &manual).unwrap();
        assert!(link(&[obj], &official).is_err());
    }
    for s in [
        "LAX #2",
        "XAA #1",
        "AHX ($ff),Y",
        "TAS $2345,Y",
        "LAS $1234,Y",
        "SHX $3000,Y",
        "SHY $4000,X",
    ] {
        assert!(image(s, &Config::default()).is_err());
        assert!(image(s, &manual).is_err());
        assert!(!image(s, &sensitive).unwrap().warnings.is_empty());
        assert!(!image(s, &experimental).unwrap().warnings.is_empty());
        assert!(assemble_generated("g.s", s, &experimental).is_err());
    }
    assert!(image("kil", &experimental).is_err());
    assert!(image("jam", &jam).is_ok());
    assert!(assemble_generated("g.s", "jam", &jam).is_err());
    assert!(image(".opcodes official\nSLO $22", &Config::default()).is_err());
    assert!(image(".opcodes experimental\nLAX $10", &official).is_err());
    assert!(image("rts\n.byte $ff,$02,$8b,$eb,$ab", &official).is_ok());
}

#[test]
fn forward_relocations_zero_page_and_resources() {
    let cfg = Config::default();
    let a = assemble(
        "main.asm",
        "reset: lda foo\nsta bar\njsr subr\njmp reset\n.vectors irq,reset,irq",
        &cfg,
    )
    .unwrap();
    let b = assemble(
        "lib.asm",
        ".zeropage\n.res $ff\nfoo: .res 1\n.bss\nbar: .res 1\n.code\nsubr: inc foo\nrts\nirq: rti",
        &cfg,
    )
    .unwrap();
    let serialized = serde_json::to_vec(&a).unwrap();
    let im = link(&[serde_json::from_slice(&serialized).unwrap(), b], &cfg).unwrap();
    assert_eq!(
        &im.rom[16..31],
        &[
            0xa5, 0xff, 0x8d, 0, 2, 0x20, 0x0b, 0x80, 0x4c, 0, 0x80, 0xe6, 0xff, 0x60, 0x40
        ]
    );
    assert_eq!(
        &im.rom[16 + 0x7ffa..16 + 0x8000],
        &[14, 128, 0, 128, 14, 128]
    );
    assert_eq!(im.prg_used, 21);
    assert_eq!(im.listing[0].file, "main.asm");
    assert_eq!(im.listing[5].file, "lib.asm");
}

#[test]
fn native_address_modes_and_exact_encoding() {
    assert_eq!(
        bytes(
            "lda $10\nlda $0010\nlda.b 16\nlda.w 16\nasl\nasl a\nldx $42,y\nldy $42,x\nsta ($ff),y\nlda ($fe,x)\njmp ($01ff)"
        ),
        [
            0xa5, 16, 0xad, 16, 0, 0xa5, 16, 0xad, 16, 0, 10, 10, 0xb6, 66, 0xb4, 66, 0x91, 255,
            0xa1, 254, 0x6c, 255, 1
        ]
    );
    assert_eq!(
        bytes("NOP\nSBC #2\nANC@$2b #1\nDOP #$ff\nTOP $1234,X\nSBX #$10\nASR #$40"),
        [
            0xea, 0xe9, 2, 0x2b, 1, 0x80, 0xff, 0x1c, 0x34, 0x12, 0xcb, 0x10, 0x4b, 0x40
        ]
    );
    assert_eq!(decode(&[], 0x1000), None);
    assert_eq!(decode(&[0x4c, 0], 0x1000), Some((".byte $4C".into(), 1)));
    assert_eq!(decode(&[0xd0, 0xff], 65535), Some(("BNE $0000".into(), 2)));
}

#[test]
fn expressions_constants_macro_and_local_scope() {
    let src = r#"
        .define active 1
        k = 4+2*3
        .if active
        .macro count n
            ldx #\n
            %%more: dex
            bne %%more
        .endmacro
        count 5
        count k
        .else
        definitely_invalid
        .endif
        foo: lda #<bar
        ldx #>bar
        @retry: bcc @retry
        rts
        bar: .byte -1, 'X', %01010101, (2 << 3) | 1
        .word foo + 1, $fffe, -1
        @retry: bne @retry
        rts
        .assert k == 10 && bar > foo, "ordering"
        .byte "a; b // c"
    "#;
    let img = rom(src);
    assert_eq!(
        &img.rom[16..33],
        &[
            162, 5, 202, 208, 253, 162, 10, 202, 208, 253, 169, 17, 162, 128, 144, 254, 96
        ]
    );
    assert_eq!(
        &img.rom[33..46],
        &[255, b'X', 85, 17, 11, 128, 254, 255, 255, 255, 208, 254, 96]
    );
    assert_eq!(&img.rom[46..55], b"a; b // c");
}

#[test]
fn bounded_include_and_binary_are_relocatable() {
    let dir = std::env::temp_dir().join(format!("forge-asm-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("game.s");
    let head = dir.join("head.inc");
    let data = dir.join("pixels.chr");
    std::fs::write(&head, "hi = 0x23\nlda #hi").unwrap();
    std::fs::write(&data, [0x42, 0x10, 0x00, 0x50]).unwrap();
    let cfg = Config::default();
    let obj = assemble(
        src.to_str().unwrap(),
        ".include \"head.inc\"\n.chr 0\n.incbin \"pixels.chr\",1,2",
        &cfg,
    )
    .unwrap();
    assert_eq!(obj.dependencies.len(), 2);
    assert!(assemble(src.to_str().unwrap(), ".incbin \"pixels.chr\",3,2", &cfg).is_err());
    std::fs::write(&head, ".include \"head.inc\"").unwrap();
    assert!(assemble(src.to_str().unwrap(), ".include \"head.inc\"", &cfg).is_err());
    std::fs::remove_file(head).unwrap();
    std::fs::remove_file(data).unwrap();
    std::fs::remove_dir(dir).unwrap();
    let im = link(&[obj], &cfg).unwrap();
    assert_eq!(&im.rom[16..18], &[0xa9, 0x23]);
    assert_eq!(im.chr_used, 2);
    assert_eq!(&im.rom[16 + 32768..18 + 32768], &[0x10, 0]);
}

#[test]
fn diagnostics_and_rejection_paths() {
    let cfg = Config::default();
    for s in [
        "rts\n.byte 256",
        "rts\n.word 65536",
        "rts\n.align 3",
        "rts\n.assert 0,\"bad\"",
        "bne missing",
        "lda #2/0",
        "lda #1<<64",
        "lda #",
        "lda #(-1%0)",
        ".define k m\nm=k\nrts",
        "rts\n.zeropage\n.res 257",
        "rts\n.bss\n.res 1537",
        "rts\n.chr 1",
        "rts\n.bank 1",
        "rts\n.org $8000\n.byte 0",
        "rts\n.org $fffe\n.byte 1,2,3",
        "rts\n.org $fffa\n.word 0",
        ".if 1\nrts",
        ".else",
        ".macro nope\nnope\n.endmacro\nnope",
        "LDA@$a2 #42",
        ".budget 5\nrts\n.endbudget",
        ".budget 600\nbne *\n.endbudget",
        "lda #256",
    ] {
        assert!(image(s, &cfg).is_err(), "{s}");
    }
    let err = image("rts\n    bad_instruction $02", &cfg).unwrap_err();
    assert_eq!((err.file.as_str(), err.line, err.column), ("unit.s", 2, 5));
    assert!(image(".budget 6\nlda #2\nsta $2000\n.endbudget\nrts", &cfg).is_ok());
}

#[test]
fn six_mapper_geometry_and_nes2() {
    for (mapper, prg_kib, chr_kib, first) in [
        (0, 16, 8, 0xc000),
        (0, 32, 0, 0x8000),
        (1, 256, 128, 0xc000),
        (2, 128, 0, 0xc000),
        (3, 32, 32, 0x8000),
        (4, 512, 256, 0xe000),
        (7, 32, 0, 0x8000),
    ] {
        let cfg = Config {
            mapper,
            prg_kib,
            chr_kib,
            battery: true,
            nes2: true,
            region: "dendy".into(),
            ..Config::default()
        };
        let img = image("reset: jmp reset\nnmi: rti\n.vectors nmi,reset,nmi", &cfg).unwrap();
        assert_eq!(img.rom.len(), 16 + (prg_kib + chr_kib) * 1024);
        assert_eq!(img.symbols["reset"], first);
        assert_eq!(&img.rom[..4], b"NES\x1a");
        assert_eq!(img.rom[6], (mapper as u8) << 4 | 2);
        assert_eq!(img.rom[7], 8);
        assert_eq!(img.rom[10], 0x70);
        assert_eq!(img.rom[11], if chr_kib == 0 { 7 } else { 0 });
        assert_eq!(img.rom[12], 3);
    }
    for (mapper, prg_kib, chr_kib) in [
        (0, 48, 8),
        (0, 16, 16),
        (2, 32, 8),
        (3, 64, 0),
        (4, 1024, 8),
        (4, 512, 512),
        (7, 16, 0),
        (5, 32, 8),
    ] {
        assert!(
            Config {
                mapper,
                prg_kib,
                chr_kib,
                ..Config::default()
            }
            .validate()
            .is_err()
        );
    }
}

#[test]
fn mmc3_noncontiguous_banks_and_chr() {
    let cfg = Config {
        mapper: 4,
        prg_kib: 512,
        chr_kib: 256,
        ..Config::default()
    };
    let img=image(".bank 12,$a030\nsound: .byte 1,2\n.bank 62\nrts\n.bank 63,$e200\nreset: lda #bank(sound)\njsr $c000\njmp reset\n.org $f000\nnmi: rti\n.vectors nmi,reset,nmi\n.chr 100,2\n.res 2048,$ab",&cfg).unwrap();
    assert_eq!(img.symbols["sound"], 0xa030);
    assert_eq!(img.symbol_banks["sound"], 12);
    assert_eq!(&img.rom[16 + 12 * 8192 + 48..18 + 12 * 8192 + 48], &[1, 2]);
    assert_eq!(
        &img.rom[16 + 63 * 8192 + 512..18 + 63 * 8192 + 512],
        &[0xa9, 12]
    );
    assert_eq!(img.chr_used, 2048);
    let i = 16 + 512 * 1024 + 100 * 1024 + 2;
    assert!(img.rom[i..i + 2048].iter().all(|&v| v == 0xab));
}

#[test]
fn archive_dependency_closure_and_dead_members() {
    let cfg = Config::default();
    let main = assemble("main", "reset: jsr a\njmp reset\n.vectors a,reset,a", &cfg).unwrap();
    let first = assemble("a", "a: jsr b\nrts", &cfg).unwrap();
    let second = assemble("b", "b: rts", &cfg).unwrap();
    let unused = assemble("other", "other: jsr never_defined\n.res 32768", &cfg).unwrap();
    assert_eq!(main.imports().into_iter().collect::<Vec<_>>(), ["a"]);
    assert_eq!(first.relocations()[0].symbol, "b");
    let archive = Library::new(vec![second, unused, first]);
    let serial = serde_json::to_vec(&archive).unwrap();
    let image =
        link_with_libraries(&[main], &[serde_json::from_slice(&serial).unwrap()], &cfg).unwrap();
    assert_eq!(image.symbols["a"], 0x8006);
    assert_eq!(image.symbols["b"], 0x800a);
    assert!(!image.symbols.contains_key("other"));
    assert_eq!(image.prg_used, 17);
}
#[test]
fn verification_rejects_tampering_and_potential_io_nops() {
    let mut cfg = Config::default();
    let obj = assemble_generated(
        "gen",
        "lda #2\nlax $00\n.explicit\nisb $20\n.endexplicit\nrts\n.byte $02\n.vectors $8000,$8000,$8000",
        &cfg,
    )
    .unwrap();
    let mut image = link(&[obj], &cfg).unwrap();
    let report = image.verify(&cfg).unwrap();
    assert_eq!(
        (
            report.instructions,
            report.code_bytes,
            report.data_bytes,
            report.automatic_undocumented,
            report.explicit_undocumented
        ),
        (4, 7, 7, 1, 1)
    );
    let compat = image.compatibility_report(&cfg);
    assert_eq!(compat.encodings.len(), 4);
    cfg.policy = Policy::Manual;
    assert!(image.verify(&cfg).is_err());
    cfg.policy = Policy::Stable;
    image.rom[17] ^= 1;
    assert!(image.verify(&cfg).is_err());
    image.rom[17] ^= 1;
    image.listing[0].offset = usize::MAX;
    assert!(image.verify(&cfg).is_err());
    for s in ["nop $2002", "nop $1f01,x", "nop $ffff,x"] {
        let obj = assemble_generated("gen", s, &cfg).unwrap();
        assert!(link(&[obj], &cfg).is_err());
        assert!(link(&[assemble("user", s, &cfg).unwrap()], &cfg).is_ok());
    }
}

#[test]
fn far_calls_switch_return_and_restore_using_real_instructions() {
    use forge_isa::{Bus, Cpu};
    struct MapperBus {
        memory: Vec<u8>,
        writes: Vec<(u16, u8)>,
        mapper: u16,
        bank: u8,
        shift: u8,
        written: u8,
        selector: u8,
    }
    impl Bus for MapperBus {
        fn read(&mut self, addr: u16) -> u8 {
            if (0x8000..0xc000).contains(&addr) {
                assert_eq!(self.bank, 1);
                if self.mapper == 4 {
                    assert_eq!(self.selector, 0x87)
                }
            }
            self.memory[addr as usize]
        }
        fn write(&mut self, addr: u16, value: u8) {
            if addr < 0x8000 {
                self.memory[addr as usize] = value;
                return;
            }
            self.writes.push((addr, value));
            match self.mapper {
                1 => {
                    assert_eq!(addr, 0xe000);
                    self.shift |= (value & 1) << self.written;
                    self.written += 1;
                    if self.written == 5 {
                        self.bank = self.shift;
                        self.shift = 0;
                        self.written = 0
                    }
                }
                2 => {
                    assert_eq!(self.memory[addr as usize], 255);
                    self.bank = value
                }
                4 => match addr {
                    0x8000 => self.selector = value,
                    0x8001 => self.bank = value,
                    _ => panic!("unknown mapper write"),
                },
                _ => unreachable!(),
            }
        }
    }
    for mapper in [1, 2, 4] {
        let cfg = Config {
            mapper,
            prg_kib: 64,
            chr_kib: 0,
            policy: Policy::Official,
            ..Config::default()
        };
        let (last, origin, slot, mode) = if mapper == 4 {
            (7, 0xe000, 0xa000, 128)
        } else {
            (3, 0xc000, 0x8000, 0)
        };
        let src = format!(
            ".bank 1, ${slot:04x}\nwork: inc $01\nrts\n.bank {last}\nreset: .farcall work, $00,{mode}\nafter: jmp after\n.vectors reset,reset,reset"
        );
        let img = image(&src, &cfg).unwrap();
        let mut bus = MapperBus {
            memory: vec![0; 65536],
            writes: vec![],
            mapper,
            bank: 2,
            shift: 0,
            written: 0,
            selector: 0,
        };
        bus.memory[0] = 2;
        for l in img.listing {
            let i = l.addr as usize;
            bus.memory[i..i + l.bytes.len()].copy_from_slice(&l.bytes)
        }
        let mut cpu = Cpu {
            pc: origin,
            ..Cpu::default()
        };
        for _ in 0..80 {
            if cpu.pc == img.symbols["after"] {
                break;
            }
            cpu.step(&mut bus);
        }
        assert_eq!(cpu.pc, img.symbols["after"]);
        assert_eq!(
            (bus.bank, bus.memory[0], bus.memory[1], cpu.s),
            (2, 2, 1, 0xfd)
        );
        assert_eq!(
            bus.writes.len(),
            match mapper {
                1 => 10,
                2 => 2,
                _ => 3,
            }
        );
        assert!(image(".bank 0\nwork: .farcall work,$00", &cfg).is_err());
    }
}

#[test]
fn axrom_reset_is_defined_in_each_bank() {
    let cfg = Config {
        mapper: 7,
        prg_kib: 128,
        chr_kib: 0,
        policy: Policy::Official,
        ..Config::default()
    };
    let img = image("reset: jmp reset\nrti\n.vectors $8003,reset,$8003", &cfg).unwrap();
    for b in 0..3 {
        let at = 16 + b * 32768 + 0x7ff0;
        assert_eq!(
            &img.rom[at..at + 7],
            &[0xa9, 3, 0x8d, 0xf5, 0xff, 0xff, 0x40]
        );
        assert_eq!(&img.rom[at + 12..at + 14], &[0xf0, 0xff]);
    }
    let at = 16 + 3 * 32768 + 0x7ff5;
    assert_eq!(&img.rom[at..at + 3], &[0x4c, 0, 0x80]);
    assert_eq!(img.verify(&cfg).unwrap().automatic_undocumented, 0);
    assert!(image("reset: nop\n.org $fff5\n.byte 0", &cfg).is_err());
}

#[test]
fn mapper_call_specialization_requires_a_proven_leaf() {
    let mmc3 = Config {
        mapper: 4,
        prg_kib: 64,
        chr_kib: 0,
        ..Config::default()
    };
    for (body, size) in [
        ("lda #3\ninc $01\nrts", 24),
        ("sta $8000\nrts", 29),
        ("sta ($00),y\nrts", 29),
        ("lda #1\ntxs\nrts", 29),
        ("bne *\nrts", 29),
        ("jmp exit\n.byte $60\nexit: rts", 29),
    ] {
        let src =
            format!(".bank 1\nworker: {body}\n.bank 7\nstart: .farcall worker,$00\nfinish: rts");
        let im = image(&src, &mmc3).unwrap();
        assert_eq!(im.symbols["finish"] - im.symbols["start"], size, "{body}");
    }
    let ux = Config { mapper: 2, ..mmc3 };
    let im=image(".bank 1\nworker: rts\n.bank 3\nstart: .farcall worker,$00\n.farcall worker,$00\nfinish: rts\n.org $fff9\n.byte $00",&ux).unwrap();
    assert_eq!(im.symbols["finish"] - im.symbols["start"], 38);
    let conflict = im
        .listing
        .iter()
        .filter(|l| l.file == "<uxrom-conflict>")
        .collect::<Vec<_>>();
    assert_eq!(conflict.len(), 1);
    assert_eq!(
        (conflict[0].addr, conflict[0].bytes.as_slice()),
        (0xfff8, &[0xff][..])
    );
    assert_eq!(
        im.listing
            .iter()
            .filter(|l| l.bytes == [0x8d, 0xf8, 0xff])
            .count(),
        4
    );
}

#[test]
fn malformed_source_never_uses_a_speculative_prelink_pc() {
    for source in [
        ".if *\nnop\n.endif",
        "flag=*\n.if flag\nnop\n.endif",
        ".opcode *",
    ] {
        assert!(assemble("test.s", source, &Config::default()).is_err());
    }
    assert_eq!(bytes("at = *\nlda #>at\nlda #<*"), [0xa9, 0x80, 0xa9, 2]);
}

#[test]
fn parser_seeded_mutations() {
    let atoms = [
        "lda ", ".assert ", ".word ", ".byte ", ".align ", ".res ", ".if ", "reset: ", "=\n", "@",
        ".", "~", "'", ";", ",", "\\", "(", "#", ")", "+", "$", "1", "0x", "_", "255", "%",
        "$ffff", "*", "<<", "/", "-", "é", "⛏", "😀", "0", "\n", "\r", "\0",
    ];
    let mut seed = 0x6502_u32;
    for _ in 0..5000 {
        let mut src = String::new();
        for _ in 0..1 + (seed % 28) {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            src.push_str(atoms[seed as usize % atoms.len()]);
        }
        let _ = image(&src, &Config::default());
    }
}
