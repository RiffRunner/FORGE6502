use super::*;

fn pages(ids: &[u16]) -> Vec<u8> {
    ids.iter()
        .flat_map(|i| {
            // Make zero-filled pages with distinct final pixels, including page 256.
            let mut buf = [0u8; PAGE];
            buf[PAGE - 2..].copy_from_slice(&i.to_le_bytes());
            buf
        })
        .collect()
}
fn pack(source: &[u8], args: Value) -> Result<(Value, Outputs)> {
    convert("chr", source, &args, "isles", "isles")
}
#[test]
fn paired_pages_precede_all_singles_and_preserve_duplicate_halves() {
    let data = pages(&[1, 2, 2, 1, 3, 4, 1, 2, 3, 4, 1, 2, 2, 3, 4, 9]);
    let options = json!({"mmc3_rom":{"path":"tiles/two","prg_kib":64}});
    let (report, files) = pack(&data, options.clone()).unwrap();
    assert_eq!(
        pack(&data, options).unwrap(),
        (report.clone(), files.clone())
    );
    assert_eq!(report["physical_pages"], 7);
    assert_eq!(report["unique_pages"], 5);
    assert_eq!(report["pair_duplicate_pages"], 2);
    assert_eq!(report["additional_pages"], 1);
    assert_eq!(
        report["registers"],
        json!([[0, 2, 4, 5, 0, 1], [4, 0, 1, 4, 5, 6]])
    );
    assert_eq!(report["readback_bytes"], 16384);
    assert_eq!(report["chr_rom_bytes"], 8192);
    assert_eq!(report["padding_bytes"], 1024);
    assert_eq!(files["direct.chr"], pages(&[1, 2, 2, 1, 3, 4, 9, 0]));
    let ax = std::str::from_utf8(&files["direct.ax"]).unwrap();
    assert!(ax.contains("@bank(6) @align(2) const isles_r0"));
    assert!(ax.contains("incbin(\"tiles/two/isles.direct.chr\")"));
    let mut bad = Packed::pack(&data).unwrap();
    bad.rows[1][0] = 5;
    // The low bit on a pair has no effect in the chip model.
    bad.verify(&data).unwrap();
    bad.rows[1][0] = 6;
    assert!(bad.verify(&data).is_err());
    bad.rows[1][0] = 4;
    bad.chr[32] ^= 2;
    assert!(bad.verify(&data).is_err());
}

#[test]
fn repeated_columns_share_one_table_and_constants_cost_no_directory_space() {
    let data = pages(&[
        1, 2, 1, 2, 1, 1, 1, 1, 3, 4, 3, 4, 3, 3, 3, 3, 1, 2, 1, 2, 1, 1, 1, 1,
    ]);
    let (r, f) = pack(
        &data,
        json!({"mmc3_rom":{"chr_kib":256},"max_packed_bytes":4099}),
    )
    .unwrap();
    assert_eq!(r["directory_bytes"], 3);
    assert_eq!(r["packed_bytes"], 4099);
    assert_eq!(r["padding_bytes"], 252 * 1024);
    assert_eq!(r["selector_writes"], 13);
    let ax = std::str::from_utf8(&f["direct.ax"]).unwrap();
    assert_eq!(ax.matches("@align(4)").count(), 1);
    assert_eq!(
        ax.matches("mmc3_data_port = isles_r0[isles_view]").count(),
        6
    );
    assert!(pack(&data, json!({"mmc3_rom":{},"max_packed_bytes":4098})).is_err());
    let (r, f) = pack(&data[..VIEW], json!({"mmc3_rom":{}})).unwrap();
    assert_eq!(r["directory_bytes"], 0);
    assert!(
        !std::str::from_utf8(&f["direct.ax"])
            .unwrap()
            .contains("@bank(")
    );
}

#[test]
fn direct_limits_measure_the_actual_disjoint_pair_obligation() {
    let mut ids = (0..256u16).collect::<Vec<_>>();
    let (r, _) = pack(&pages(&ids), json!({"mmc3_rom":{}})).unwrap();
    assert_eq!(r["physical_pages"], 256);
    ids.extend([0, 1, 2, 3, 4, 5, 6, 256]);
    let message = pack(&pages(&ids), json!({"mmc3_rom":{}})).unwrap_err();
    assert!(
        message.contains("needs 257 KiB") && message.contains("over by 1 KiB"),
        "{message}"
    );
    // 2 unique pages can still require 8 KiB when all pairs differ.
    let data = pages(&[0, 0, 1, 0, 0, 1, 1, 0, 0, 1, 1, 1, 1, 0, 0, 1]);
    let (r, _) = pack(&data, json!({"mmc3_rom":{}})).unwrap();
    assert_eq!(r["physical_pages"], 8);
    assert_eq!(r["unique_pages"], 2);
    let mut spill = data.clone();
    spill.extend_from_slice(&pages(&[0, 1, 1, 0, 1, 1, 1, 8]));
    let (r, _) = pack(&spill, json!({"mmc3_rom":{}})).unwrap();
    assert_eq!(r["chr_kib"], 16);
    assert!(pack(&spill, json!({"mmc3_rom":{"chr_kib":8}})).is_err());
}

#[test]
fn staged_windows_only_touch_varying_registers_after_initialization() {
    let primary = [0, 1, 2, 3, 4, 5, 6, 7];
    let options = json!({"mmc3_rom":{"context":"staged","chr_kib":256}});
    // Every possible subset of R0..R5. Pairs never split across columns.
    for mask in 0..64 {
        let mut ids = primary.to_vec();
        for (i, &id) in primary.iter().enumerate() {
            let slot = if i < 4 { i / 2 } else { i - 2 };
            ids.push(if mask & (1 << slot) == 0 { id } else { id + 8 });
        }
        let data = pages(&ids);
        let (report, files) = pack(&data, options.clone()).unwrap();
        let (normal, direct) = pack(&data, json!({"mmc3_rom":{"chr_kib":256}})).unwrap();
        let slots: Vec<_> = (0..6).filter(|&i| mask & (1 << i) != 0).collect();
        assert_eq!(report["registers"], normal["registers"]);
        assert_eq!(files["direct.chr"], direct["direct.chr"]);
        assert_eq!(report["variable_slots"], json!(slots));
        assert_eq!(report["initialization_writes"], 13);
        assert_eq!(
            report["selector_writes"],
            if slots.is_empty() {
                0
            } else {
                1 + 2 * slots.len()
            }
        );
        assert_eq!(report["staged_zp_bytes"], slots.len() + 1);
        assert_eq!(report["entry"], "isles_stage");
        assert_eq!(report["commit"], "isles_commit");
        let ax = std::str::from_utf8(&files["direct.ax"]).unwrap();
        let commit = ax.split_once("fn isles_commit(").unwrap().1;
        assert_eq!(commit.matches("mmc3_data_port =").count(), slots.len());
    }
    let data = pages(&[1, 2, 1, 2, 1, 1, 1, 1, 3, 4, 3, 4, 3, 3, 3, 3]);
    let (layout, files) = pack(&data, options).unwrap();
    assert_eq!(layout["variable_slots"], json!([0, 1, 2, 3, 4, 5]));
    assert_eq!(layout["directory_bytes"], 2);
    assert_eq!(layout["staged_zp_bytes"], 2);
    let ax = std::str::from_utf8(&files["direct.ax"]).unwrap();
    assert_eq!(ax.matches("mmc3_data_port = isles_next0").count(), 6);
    assert_eq!(ax.matches("isles_next0 = isles_r0[").count(), 1);
}

#[test]
fn direct_rejects_malformed_geometry_conflicting_modes_and_unsafe_paths() {
    let bytes = vec![0; VIEW];
    let good = json!({"mmc3_rom":{}});
    for len in [0, 1024, VIEW - 1, VIEW + 1, 257 * VIEW] {
        assert!(pack(&vec![0; len], good.clone()).is_err());
    }
    for opt in [
        json!({"mmc3_rom":true}),
        json!({"mmc3_rom":null}),
        json!({"mmc3_rom":{},"streams":[]}),
        json!({"mmc3_rom":{},"mmc3_pages":{}}),
        json!({"mmc3_rom":{},"compress":false}),
        json!({"mmc3_rom":{"chr_kib":512}}),
        json!({"mmc3_rom":{"chr_kib":24}}),
        json!({"mmc3_rom":{"chr_kib":0}}),
        json!({"mmc3_rom":{"prg_kib":256.5}}),
        json!({"mmc3_rom":{"bank":3}}),
        json!({"mmc3_rom":{"path":"../art"}}),
        json!({"mmc3_rom":{"path":"C:/art"}}),
        json!({"mmc3_rom":{"context":"irq"}}),
        json!({"mmc3_rom":{},"max_output_bytes":10}),
    ] {
        assert!(pack(&bytes, opt.clone()).is_err(), "{opt}");
    }
    assert!(convert("png", &bytes, &good, "isles", "demo").is_err());
}
