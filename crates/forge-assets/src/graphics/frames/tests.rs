//! Derive every visible pixel independently from CHR and OAM. The expected
//! images are procedural, with both asymmetric and mirrored multi-tile poses.
use super::*;

fn sheet(w: u32, h: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let mut buf = vec![];
    let mut png = vec![];
    for y in 0..h {
        for x in 0..w {
            buf.extend(pixel(x, y));
        }
    }
    {
        let mut encoder = png::Encoder::new(&mut png, w, h);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&buf).unwrap();
    }
    png
}

fn import(data: &[u8], opts: Value) -> Result<(Value, Outputs)> {
    convert("png", data, &opts, "worker", "worker")
}

fn picture(x: u32, y: u32) -> u8 {
    // Eight columns of two-sprite-wide frames. The first row is empty
    // except for the first four poses, including one one-cell silhouette.
    let frame = x / 16 + (y / 16) * 8;
    let mut col = x % 16;
    let mut row = y % 16;
    if (4..8).contains(&frame) || (frame == 3 && (col >= 8 || row >= 8)) {
        return 0;
    }
    if frame & 1 != 0 {
        col = 15 - col;
    }
    if frame & 2 != 0 {
        row = 15 - row;
    }
    ((col + 3 * row + col * row + frame / 8) & 3) as u8
}

#[test]
fn strip_reconstructs_each_pixel_from_per_frame_oam_and_shared_chr() {
    let colors = [[0; 4], [255; 4], [255, 128, 80, 255], [73, 194, 211, 255]];
    let data = sheet(128, 64, |x, y| colors[picture(x, y) as usize]);
    for unit in [8usize, 16] {
        let opts = json!({"mode":"sprite","sprite_height":unit,"frame_width":16,"frame_height":16,
            "max_frames":32,"tile_base":8,"table":1,"anchor_x":8,"anchor_y":8,
            "x":40,"y":72,"palette":[15,32,38,44],"strict":true,"max_sprites_per_scanline":2,
            "streams":{"idx":{"destination":"ram"}}});
        let (result, files) = import(&data, opts).unwrap();
        assert!(result["flipped_reuses"].as_u64().unwrap() > 0);
        assert_eq!(result["sprites"]["frame_count"], 32);
        assert_eq!(result["sprites"]["max_sprites_per_scanline"], 2);
        let chr = &files["chr"];
        let meta = &files["meta"];
        let idx = &files["idx"];
        assert_eq!(files["oam"].len(), 32 * 256);
        assert_eq!(idx.len(), 33 * 2);
        assert_eq!(rle::unpack(&files["idx.rle"], idx.len()).unwrap(), *idx);
        assert_eq!(result["rom_bytes"], chr.len() + 16 + meta.len() + idx.len());
        let offsets: Vec<_> = idx
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b) as usize)
            .collect();
        assert_eq!(offsets[0], 0);
        assert_eq!(offsets[32], meta.len());
        assert_eq!(offsets[5] - offsets[4], 1);
        assert_eq!(meta[offsets[4]], 0);
        for frame in 0..32 {
            let parts = &meta[offsets[frame]..offsets[frame + 1]];
            let count = usize::from(parts[0]);
            assert_eq!(parts.len(), 1 + count * 4);
            let mut pixels = [0; 256];
            let page = &files["oam"][frame * 256..(frame + 1) * 256];
            for (n, s) in page.as_chunks::<4>().0.iter().enumerate() {
                if n >= count {
                    assert_eq!(s, &[255, 0, 0, 0]);
                    continue;
                }
                let x = usize::from(s[3]) - 32;
                let y = usize::from(s[0]) + 1 - 64;
                assert_eq!(
                    &parts[1 + n * 4..5 + n * 4],
                    &[(x as i8 - 8) as u8, (y as i8 - 8) as u8, s[1], s[2]]
                );
                let tile = if unit == 16 {
                    assert_eq!(s[1] & 1, 1);
                    s[1] & 254
                } else {
                    s[1]
                };
                for v in 0..unit {
                    for u in 0..8 {
                        let col = if s[2] & 64 != 0 { u } else { 7 - u };
                        let row = if s[2] & 128 != 0 { unit - 1 - v } else { v };
                        let at = (usize::from(tile) - 8 + row / 8) * 16 + row % 8;
                        pixels[(y + v) * 16 + x + u] =
                            ((chr[at] >> col) & 1) | (((chr[at + 8] >> col) & 1) << 1);
                    }
                }
            }
            for (i, pixel) in pixels.into_iter().enumerate() {
                assert_eq!(
                    pixel,
                    picture(
                        ((frame % 8) * 16 + i % 16) as u32,
                        ((frame / 8) * 16 + i / 16) as u32
                    ),
                    "height {unit}, frame {frame}, pixel {i}"
                );
            }
        }
    }
}

#[test]
fn frame_limits_include_hidden_and_final_poses() {
    let blank = sheet(128, 128, |_, _| [0; 4]);
    let opts = json!({"mode":"sprite","frame_width":8,"frame_height":8,"max_frames":256});
    let (_, files) = import(&blank, opts.clone()).unwrap();
    assert_eq!(files["meta"], vec![0; 256]);
    assert_eq!(&files["idx"][512..], &[0, 1]);
    assert_eq!(files["oam"].len(), 65536);
    assert!(
        import(&sheet(136, 128, |_, _| [0; 4]), opts.clone())
            .unwrap_err()
            .contains("256-frame")
    );
    for (field, v) in [
        ("max_frames", json!(255)),
        ("mode", json!("tiles")),
        ("mode", json!("background")),
        ("frame_width", json!(0)),
        ("frame_width", json!(4)),
        ("frame_height", json!(24)),
        ("frame_height", json!(false)),
        ("frame_width", json!(-8)),
        ("sprite_height", json!(16)),
    ] {
        let mut bad = opts.clone();
        bad[field] = v;
        assert!(import(&blank, bad).is_err(), "{field}");
    }
    assert!(import(&blank, json!({"mode":"sprite","frame_height":8})).is_err());
    let data = sheet(144, 8, |x, _| if x < 72 { [0; 4] } else { [255; 4] });
    let setup = json!({"mode":"sprite","frame_width":72,"frame_height":8});
    for (field, v) in [
        ("strict", json!(true)),
        ("max_sprites", json!(8)),
        ("max_sprites_per_scanline", json!(8)),
        ("x", json!(240)),
    ] {
        let mut bad = setup.clone();
        bad[field] = v;
        assert!(
            import(&data, bad).unwrap_err().contains("sprite frame 1"),
            "{field}"
        );
    }
    let (report, _) = import(&data, setup).unwrap();
    assert_eq!(report["sprites"]["frames"][1]["first_overflow_scanline"], 1);
    let crowded = sheet(144, 64, |x, _| if x < 72 { [0; 4] } else { [255; 4] });
    assert!(
        import(
            &crowded,
            json!({"mode":"sprite","frame_width":72,"frame_height":64})
        )
        .unwrap_err()
        .contains("64 OAM slots")
    );
}
