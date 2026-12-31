use forge_asm::{Image, Policy};
use forge_axiom::*;
use forge_isa::Cpu;
fn build(src: &str, opt: Opt, policy: Policy) -> (Image, Output) {
    let o = compile(
        src,
        &Options {
            opt,
            policy: Some(policy),
            ..Default::default()
        },
    )
    .unwrap();
    let obj = forge_asm::assemble_generated("test.ax", &o.assembly, &o.ir.config).unwrap();
    let image = forge_asm::link(&[obj], &o.ir.config).unwrap();
    (image, o)
}
struct Harness {
    mem: Box<[u8; 65536]>,
    entry: u16,
    done: u16,
}
impl Harness {
    fn new(src: &str, opt: Opt) -> Self {
        let (i, _) = build(src, opt, Policy::Stable);
        let mut mem = Box::new([0; 65536]);
        mem[0x8000..].copy_from_slice(&i.rom[16..16 + 32768]);
        Self {
            mem,
            entry: i.symbols["run"],
            done: i.symbols["finished"],
        }
    }
    fn run(&mut self) {
        let mut c = Cpu {
            pc: self.entry,
            ..Cpu::default()
        };
        for _ in 0..3000 {
            if c.pc == self.done {
                assert_eq!(c.s, 255);
                return;
            }
            c.step(&mut *self.mem);
        }
        panic!("runaway {c:?}")
    }
}
#[test]
fn all_u8_pairs() {
    let mut h=Harness::new("zp l:u8 zp r:u8 zp sum:u8 zp diff:u8 zp add_sat:u8 zp sub_sat:u8 zp low:u8 zp lt:bool zp eq:bool zp gt:bool zp div:u8 zp rem:u8
 @reset fn run(){sum=l +% r diff=l -% r add_sat=l +| r sub_sat=l -| r low=l *% r lt=l<r eq=l==r gt=l>r if r!=0 { div=l/r rem=l%r } asm { finished: } }",Opt::O3);
    for x in 0..=255u8 {
        for y in 0..=255u8 {
            h.mem[0] = x;
            h.mem[1] = y;
            h.run();
            assert_eq!(
                &h.mem[2..10],
                &[
                    x.wrapping_add(y),
                    x.wrapping_sub(y),
                    x.saturating_add(y),
                    x.saturating_sub(y),
                    x.wrapping_mul(y),
                    (x < y) as u8,
                    (x == y) as u8,
                    (x > y) as u8
                ],
                "{x} {y}"
            );
            if let Some(div) = x.checked_div(y) {
                assert_eq!(&h.mem[10..12], &[div, x % y])
            }
        }
    }
}
#[test]
fn all_i8_pairs() {
    let mut h = Harness::new(
        "zp l:i8 zp r:i8 zp sat:i8 zp sub:i8 zp lt:bool zp ge:bool zp neg:i8 zp word:i16
 @reset fn run(){sat=l +| r sub=l -| r lt=l<r ge=l>=r neg=l>>3 word=i16(l) asm { finished: } }",
        Opt::O2,
    );
    for x in -128..=127i8 {
        for y in -128..=127i8 {
            h.mem[0] = x as u8;
            h.mem[1] = y as u8;
            h.run();
            assert_eq!(
                &h.mem[2..9],
                &[
                    x.saturating_add(y) as u8,
                    x.saturating_sub(y) as u8,
                    (x < y) as u8,
                    (x >= y) as u8,
                    (x >> 3) as u8,
                    x as u8,
                    (x >> 7) as u8
                ]
            )
        }
    }
}
#[test]
fn wide_pairs() {
    let mut h=Harness::new("zp l:i16 zp r:i16 zp sat:i16 zp sub:i16 zp le:bool zp ge:bool zp neg:i16 zp mix:i16
 @reset fn run(){sat=l +| r sub=l -| r le=l<=r ge=l>=r neg=l>>3 mix=(l +% r) ^ (r -% l) asm {finished:} }",Opt::O2);
    let set = [
        -32768i16, -32767, -256, -255, -2, -1, 0, 1, 2, 255, 256, 257, 32766, 32767,
    ];
    for x in set {
        for y in set {
            h.mem[..2].copy_from_slice(&x.to_le_bytes());
            h.mem[2..4].copy_from_slice(&y.to_le_bytes());
            h.run();
            let read = |i: usize| i16::from_le_bytes([h.mem[i], h.mem[i + 1]]);
            assert_eq!(
                (
                    read(4),
                    read(6),
                    h.mem[8] != 0,
                    h.mem[9] != 0,
                    read(10),
                    read(12)
                ),
                (
                    x.saturating_add(y),
                    x.saturating_sub(y),
                    x <= y,
                    x >= y,
                    x >> 3,
                    x.wrapping_add(y) ^ y.wrapping_sub(x)
                ),
                "{x} {y}"
            )
        }
    }
}
#[test]
fn calls_arrays_short_circuit() {
    let src="zp d:u8 = 1 zp result:u16 zp flag:bool ram data:[u16;8]
 fn touch()->bool{ d +%= 1 return true }
 fn add(a:u16,b:u16)->u16{return a +% b}
 @reset fn run(){data[d]=add(509,add(1,2)) result=data[d] flag=false && touch() if true || touch(){d +%= 1} asm {finished:} }";
    for opt in [
        Opt::O0,
        Opt::O1,
        Opt::O2,
        Opt::O3,
        Opt::Os,
        Opt::Oz,
        Opt::Omax,
    ] {
        let mut h = Harness::new(src, opt);
        h.run();
        assert_eq!(&h.mem[..4], &[2, 0, 2, 0])
    }
}
#[test]
fn automatic_lax_policy() {
    for p in [
        Policy::Official,
        Policy::Stable,
        Policy::Manual,
        Policy::Experimental,
    ] {
        let (i, _) = build(
            "zp n:u8 ram table:[u8;256] @reset fn run(){table[n]=n}",
            Opt::O3,
            p,
        );
        assert_eq!(
            i.listing.iter().any(|l| l.code && l.bytes[0] == 0xa7),
            matches!(p, Policy::Stable | Policy::Experimental)
        )
    }
}
#[test]
fn constraints_rejected() {
    for (src, code) in [
        ("zp a:u8=256", "E0111"),
        ("zp x:u8 zp x:u16", "E0133"),
        ("@at(1) zp a:u8 @at(1) zp b:u8", "E0105"),
        ("zp r:[u8;257]", "E0104"),
        ("fn rec(){rec()}", "E0145"),
        ("fn f(){} @nmi fn n(){f()} @reset fn r(){f()}", "E0146"),
        ("assert 3==4", "E0141"),
        ("zp a:u8 fn r(){a=a+1}", "E0118"),
        ("reg io:u8=$2007 zp a:u16 fn r(){a=io}", "E0120"),
    ] {
        assert_eq!(
            compile(src, &Options::default()).unwrap_err().code,
            code,
            "{src}"
        )
    }
}
#[test]
fn crucible_compiles_fewer_cycles() {
    let src =
        "zp seed:u8 zp out:u8 @reset fn run(){out=((seed & 63) & 15) ^ 12 ^ 12 asm{finished:}}";
    let (i, o) = build(src, Opt::Omax, Policy::Stable);
    let (j, _) = build(src, Opt::O0, Policy::Stable);
    assert!(o.changes.iter().any(|x| x.rule.contains("Crucible")));
    assert!(i.prg_used < j.prg_used);
    let mut h = Harness::new(src, Opt::Omax);
    for n in 0..=255 {
        h.mem[0] = n;
        h.run();
        assert_eq!(h.mem[1], n & 15)
    }
}

#[test]
fn layouts_and_values() {
    let src = "enum State { quiet, ready, running }
 bits Buttons { fire, boost, stop=7 }
 packed Ship { state:State, x:q8, pad:u8 }
 @at($200) ram ship:Ship
 @at($300) ram bytes:[u8;8]
 zp p:ptr8
 zp idx:u8=2
 @reset fn run(){
 p=addr(bytes)
 p[idx]=27
 ship.pad = p[2] | Buttons.stop
 ship.state=State.ready
 ship.x=q8(1,240)
 match ship.state {
 case State.ready {ship.x +%= q8(0,32)}
 case State.quiet {ship.x = q8(0,0)}
 else {ship.state=State.running}
 }
 asm { finished: }
 }";
    let mut h = Harness::new(src, Opt::O2);
    h.run();
    assert_eq!(&h.mem[0x200..0x204], &[1, 16, 2, 155]);
    assert_eq!(h.mem[0x302], 27)
}
#[test]
fn reject_overwide_runtime_index() {
    let err = compile(
        "ram array:[u16;129] zp ix:u8 fn test(){array[ix]=1}",
        &Options::default(),
    )
    .unwrap_err();
    assert_eq!(err.code, "E0171")
}

#[test]
fn native_call_abi_and_unaligned_rom() {
    let src = r#"
        @link(emit_bytes) native fn send(u:u16,y:u8)->u16;
        native fn twice(b:u8)->u8;
        zp result:u16
        zp base:ptr8
        zp first:u8 zp second:u8 zp third:u8
        asm {
            .bank 0,$C000
            emit_bytes:
                sta $0400
                stx $0401
                sty $0402
                rts
            twice:
                asl a
                rts
        }
        rom table:[u8;3] = [7,8,9]
        assert len(table)==3
        assert bankof(table)==0
        @at($CF00) rom fixed:[u8;2]=[1,2]
        assert addr(fixed) +% 1 == ptr8($CF01)
        @reset fn run(){
            base=addr(table)
            unpack(base,0,first,second,third)
            result=send($1234,twice(first))
            label finished
        }
    "#;
    let mut h = Harness::new(src, Opt::O3);
    h.run();
    assert_eq!(&h.mem[4..7], &[7, 8, 9]);
    assert_eq!(&h.mem[0..2], &[0x34, 0x12]);
    assert_eq!(&h.mem[0x400..0x403], &[0x34, 0x12, 14]);
}
#[test]
fn packed_aos_and_soa() {
    for columns in ["", "@columns"] {
        let src = format!(
            r#"
            packed Enemy {{ x:u8, timer:u16, kind:u8, dir:u8 }}
            {columns} @at($300) ram units:[Enemy;12]
            zp i:u8 zp result:u16
            assert len(units)==12
            @reset fn run(){{
                units.x[i]=32
                units.timer[i]=$FAC0
                units.kind[i]=i
                units.dir[i]=2
                result=units.timer[i]
                label finished
            }}
        "#
        );
        let mut h = Harness::new(&src, Opt::O3);
        for i in 0..12usize {
            h.mem[0] = i as u8;
            h.run();
            assert_eq!(&h.mem[1..3], &[0xC0, 0xFA]);
            if columns.is_empty() {
                let addr = 0x300 + i * 5;
                assert_eq!(&h.mem[addr..addr + 5], &[32, 0xC0, 0xFA, i as u8, 2]);
            } else {
                assert_eq!(h.mem[0x300 + i], 32);
                assert_eq!(h.mem[0x30c + i * 2], 0xc0);
                assert_eq!(h.mem[0x30d + i * 2], 0xfa);
                assert_eq!(h.mem[0x324 + i], i as u8);
                assert_eq!(h.mem[0x330 + i], 2);
            }
        }
    }
}
#[test]
fn ssa_reaches_fixed_results() {
    let src = "zp a:u8 zp result:u8 zp t:u8 zp flag:bool
        fn scale(k:u8)->u8 {return k *% 3}
        @reset fn run(){
            t=99 t=5
            if a < 40 {t=7} else {t=7}
            result=scale(t) +% a
            if t==7 {flag=true} else {flag=false}
            label finished
        }";
    let (_, o) = build(src, Opt::O3, Policy::Official);
    assert!(
        o.ir.flow
            .defs
            .iter()
            .any(|v| v.phi && v.constant == Some(7))
    );
    assert_eq!(o.ir.flow.specializations, 1);
    assert_eq!(o.ir.flow.dead_stores, 1);
    assert!(o.ir.flow.dead_actions > 0);
    for opt in [
        Opt::O0,
        Opt::O1,
        Opt::O2,
        Opt::O3,
        Opt::Os,
        Opt::Oz,
        Opt::Omax,
    ] {
        let mut h = Harness::new(src, opt);
        for input in 0..=255u8 {
            h.mem[0] = input;
            h.run();
            assert_eq!(&h.mem[1..4], &[21u8.wrapping_add(input), 7, 1]);
        }
    }
}
#[test]
fn invalid_storage_and_abi() {
    for (src, code) in [
        ("native fn invalid(x:u16,y:u16);", "E0190"),
        ("zp n:u8 @reset fn r(){unpack(n,0,n)}", "E0192"),
        ("zp n:u8 @reset fn r(){label n}", "E0191"),
        ("packed T {t:u16} zp q:[T;0]", "E0136"),
        ("packed T {t:u16} ram q:[T;65535]", "E0029"),
        ("@at($8001) @align(2) rom d:[u8;1]=[0]", "E0184"),
        ("@page @at($80ff) rom d:[u8;2]=[0,0]", "E0151"),
        ("zp x:u8 fn helper(k:u8){} fn other(){x=helper_k}", "E0106"),
        ("enum Mode {walk,run} zp m:Mode fn f(){m=~m}", "E0115"),
        (
            "@range(0,15) zp m:u8=0 zp other:u8 @reset fn r(){m=other}",
            "E0180",
        ),
        ("@range(0,15) zp m:u8=0 @reset fn r(){asm{nop}}", "E0181"),
    ] {
        assert_eq!(
            compile(src, &Options::default()).unwrap_err().code,
            code,
            "{src}"
        );
    }
    compile("const n:u16 = 65535 *% 65535 assert n==1 @range(0,15) zp m:u8=0 zp other:u8 @reset fn r(){m=other & 15}",&Options::default()).unwrap();
}
#[test]
fn malformed_source_is_bounded() {
    for s in [
        "(".repeat(160) + "1" + &")".repeat(160),
        "1 +% ".repeat(400) + "0",
        format!(
            "({}) +% {}",
            "1 +% ".repeat(56) + "1",
            "1 +% ".repeat(48) + "1"
        ),
    ] {
        assert_eq!(parse(&format!("zp x:u8={s}")).unwrap_err().code, "E0021");
    }
    let mut seed = 83616613u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 16) as usize
    };
    let tokens = [
        "0", "1", "65535", "u8", "u16", "ptr8", "while", "zp", "ram", "asm", "reg", "true", "x",
        "fn", "n", "packed", "assert", "(", ")", "]", "[", "!", "=", "+%", "/", "*", ",", "~", "{",
        "}", "#", "@", "\"", "$ff", "🦀", "//", "\n",
    ];
    let base = "@reset fn boot(){x = 0 while x < 20 { x +%= 1 } }";
    for _ in 0..1200 {
        let mut s = format!("zp x:u8 {base}");
        for _ in 0..(random() % 8 + 1) {
            let at = random() % s.len();
            if s.is_char_boundary(at) {
                s.insert_str(at, tokens[random() % tokens.len()]);
            }
        }
        let _ = compile(&s, &Options::default());
    }
}

#[test]
fn exhaustive_composite_zero_page_rules() {
    // Compare against the independent reference CPU, including all 256^2
    // inputs and both carry-in states. Ignore only PC and the two non-storage
    // status bits. Both RMW bus writes hit ordinary private RAM.
    use forge_isa::Cpu;
    for (base, combine, fused) in [
        (0xc6, 0xc5, 0xc7), // DEC CMP
        (0xe6, 0xe5, 0xe7), // INC SBC
        (0x06, 0x05, 0x07), // ASL ORA
        (0x46, 0x45, 0x47), // LSR EOR
        (0x26, 0x25, 0x27), // ROL AND
        (0x66, 0x65, 0x67), // ROR ADC
    ] {
        let mut mem = Box::new([0u8; 65536]);
        mem[0x8000..0x8006].copy_from_slice(&[base, 5, combine, 5, fused, 5]);
        for n in 0..=255u8 {
            for a in 0..=255u8 {
                for carry in [0, 1] {
                    let mut left = Cpu {
                        pc: 0x8000,
                        a,
                        x: 182,
                        y: 66,
                        s: 245,
                        p: 0xec | carry,
                        ..Cpu::default()
                    };
                    let mut right = Cpu { pc: 0x8004, ..left };
                    mem[5] = n;
                    let old = left.step(&mut *mem).cycles + left.step(&mut *mem).cycles;
                    let result = mem[5];
                    mem[5] = n;
                    let new = right.step(&mut *mem).cycles;
                    left.pc = right.pc;
                    assert_eq!(
                        (left, result),
                        (right, mem[5]),
                        "{fused:02x} {n} {a} {carry}"
                    );
                    assert_eq!(old - new, 3);
                }
            }
        }
    }
}
#[test]
fn automatic_composites_and_policy() {
    for (body, instruction) in [
        ("v -%= 1 if x >= v {z=1} else {z=2}", "dcp"),
        ("v +%= 1 z=x -% v", "isc"),
        ("v <<= 1 z=x | v", "slo"),
        ("v >>= 1 z=x ^ v", "sre"),
        ("v = (v<<1)|1 z=x & v", "rla"),
        ("v <<= 1 z=x & v", "rla"),
    ] {
        let src = format!("zp v:u8 zp x:u8 zp z:u8 @reset fn run(){{ {body} label finished }}");
        for policy in [
            Policy::Official,
            Policy::Manual,
            Policy::Stable,
            Policy::Experimental,
        ] {
            let (_, o) = build(&src, Opt::O3, policy);
            assert_eq!(
                o.assembly.contains(&format!("    {instruction} ")),
                matches!(policy, Policy::Stable | Policy::Experimental),
                "{}",
                o.assembly
            );
        }
        let mut old = Harness::new(&src, Opt::O0);
        let mut new = Harness::new(&src, Opt::O3);
        for n in 0..=255u8 {
            for a in 0..=255u8 {
                for h in [&mut old, &mut new] {
                    h.mem[0] = n;
                    h.mem[1] = a;
                    h.run();
                }
                assert_eq!(&old.mem[..3], &new.mem[..3], "{instruction} n={n} a={a}");
            }
        }
        for extra in [
            "reg data:u8=$2007",
            "@nmi fn vblank(){}",
            "reg dma:u8=$4014 @nmi fn vblank(){dma=2}",
        ] {
            let (_, o) = build(&format!("{extra} {src}"), Opt::O3, Policy::Stable);
            assert!(
                o.assembly.contains(&format!("    {instruction} ")),
                "{extra} {}",
                o.assembly
            );
        }
        for extra in [
            "@nmi fn vblank(){z=v}",
            "@irq fn irq(){x=3}",
            "zp pointer:ptr8",
            "reg dma:u8=$4014 @nmi fn vblank(){dma=$18}",
        ] {
            let (_, o) = build(&format!("{extra} {src}"), Opt::O3, Policy::Stable);
            assert!(!o.assembly.contains(&format!("    {instruction} ")));
        }
    }
}

#[test]
fn propagated_subscripts_still_trap_before_access() {
    for opt in [
        Opt::O0,
        Opt::O1,
        Opt::O2,
        Opt::O3,
        Opt::Os,
        Opt::Oz,
        Opt::Omax,
    ] {
        for (ty, body) in [
            ("u8", "table[i]=1"),
            ("u8", "output=table[i]"),
            ("u8", "output +%= table[i]"),
            ("u16", "table[i]=513"),
            ("u16", "output=table[i]"),
            ("u16", "output +%= table[i]"),
        ] {
            let src = format!(
                "zp i:u8 zp output:{ty}=9 ram table:[{ty};2] @reset fn run(){{i=5 {body} output=34}}"
            );
            let out = compile(
                &src,
                &Options {
                    opt,
                    checks: true,
                    ..Default::default()
                },
            )
            .unwrap();
            let obj =
                forge_asm::assemble_generated("index.ax", &out.assembly, &out.ir.config).unwrap();
            let image = forge_asm::link_executable(&[obj], &out.ir.config).unwrap();
            let mut mem = Box::new([0xa5u8; 65536]);
            mem[0x8000..].copy_from_slice(&image.rom[16..16 + 32768]);
            let mut cpu = Cpu {
                pc: image.symbols["run"],
                ..Default::default()
            };
            let fault = image.symbols["__ax_fault"];
            for _ in 0..60 {
                if cpu.pc == fault {
                    break;
                }
                cpu.step(&mut *mem);
            }
            assert_eq!(cpu.pc, fault, "{opt:?} {src}");
            assert_eq!(mem[1], 9);
            assert!(mem[0x200..0x210].iter().all(|&n| n == 0xa5));
        }
    }
}

#[test]
fn alias_range_checks_the_whole_register() {
    let src = "target nes { mapper=mmc3 prg=64KiB } @range(0,15) @at($6000) sram counter:u8=4 reg spill:u16=$5fff @reset fn run(){spill=$ff00}";
    assert_eq!(compile(src, &Options::default()).unwrap_err().code, "E0181");
}
