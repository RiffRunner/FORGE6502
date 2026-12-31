//! Compare the optional fast convergence proof with a full retraversal.
use super::*;

fn compare(source: &str, eligible: bool) {
    let cfg = Config::default();
    let object = assemble("convergence.s", source, &cfg).unwrap();
    let mapper = cfg.validate().unwrap();
    let nodes = object.nodes.iter().collect::<Vec<_>>();
    assert_eq!(width_inputs(&nodes).is_some(), eligible);
    let compute = |prove| {
        let mut pack = Packing::new(&nodes, std::iter::once(&object), &cfg, mapper).unwrap();
        resolve_plan(&nodes, &cfg, mapper, &mut pack, prove)
    };
    match (compute(false), compute(true)) {
        (Ok(full), Ok(fast)) => {
            assert_eq!(full.places, fast.places, "{source}");
            assert_eq!(full.symbols, fast.symbols, "{source}");
            assert_eq!(full.banks, fast.banks, "{source}");
        }
        (Err(full), Err(fast)) => assert_eq!(full.to_string(), fast.to_string(), "{source}"),
        _ => panic!("inconsistent convergence for {source}"),
    }
}

#[test]
fn forward_width_and_branch_relaxation_match_full_iteration() {
    for pad in 115..=135 {
        for size in [1, 2, 4, 8, 16, 32, 64, 128, 256] {
            for zp in [0, 1, 125, 254, 255] {
                // Forward references can change instruction widths. Long
                // branches in either direction can move labels into or out
                // of range as alignment absorbs preceding expansions.
                compare(
                    &format!(
                        r#"
.org $8110
start:
    lda future
    sta base
    bne tail
    lda tail-start
    .res {pad}
    beq start
    .align {size}
middle:
    ldy future+1
    lda tail-middle,x
    bcc start
tail:
    bne middle
    rts
base = {zp}
.zeropage
.org {zp}
future:
    .res 1
"#
                    ),
                    true,
                );
            }
        }
    }
}

#[test]
fn symbolic_layout_controls_and_packs_use_full_iteration() {
    for source in [
        "lda future\nfuture = other + 3\nother = 241\nrts",
        "width = 8\n.res width\nrts",
        "base = $8000\n.org base\nrts",
        ".pack fixed,16,page\nleaf: rts\n.endpack\njsr leaf\nrts",
        ".bank 0,base\nbase = $8123\nrts",
        "missing = unknown\nrts",
        "value = 1 / 0\nrts",
    ] {
        compare(source, false)
    }
    for source in [
        "lda absent\nrts",
        "bne@208 far\n.res 128\nfar: rts",
        "lda 258-(after-start)\nstart: lda after-start\nafter: rts",
    ] {
        compare(source, true)
    }
}

#[test]
fn verification_checks_mixed_and_uniform_block_boundaries() {
    let cfg = Config::default();
    let obj = assemble(
        "fill.s",
        ".org $8100\nreset: jmp reset\n.vectors reset,reset,reset\n.chr 0\n.org 70\n.byte $01",
        &cfg,
    )
    .unwrap();
    let mut image = link_executable(&[obj], &cfg).unwrap();
    let chr = 16 + 32768;
    for at in [
        16,
        17,
        78,
        79,
        80,
        81,
        16 + 255,
        16 + 259,
        chr - 7,
        chr,
        chr + 1,
        chr + 63,
        chr + 64,
        chr + 69,
        chr + 71,
        image.rom.len() - 1,
    ] {
        image.rom[at] ^= 1;
        let e = image.verify(&cfg).unwrap_err();
        assert_eq!(e.code, "E3110");
        assert!(e.message.contains(&format!("offset {at}")), "{e}");
        image.rom[at] ^= 1;
    }
    image.verify(&cfg).unwrap();
}
