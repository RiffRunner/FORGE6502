//! In-memory mutation tests exercise the decoder-to-report path without
//! permitting malformed inputs to publish anything.
use super::*;

fn seeds() -> [(&'static str, Vec<u8>); 7] {
    let mut image = vec![];
    {
        let mut e = png::Encoder::new(&mut image, 8, 8);
        e.set_color(png::ColorType::Grayscale);
        let mut w = e.write_header().unwrap();
        w.write_image_data(&[0; 64]).unwrap();
    }
    let mut pcm = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    pcm.extend(8000u32.to_le_bytes());
    pcm.extend(8000u32.to_le_bytes());
    pcm.extend_from_slice(b"\x01\0\x08\0data\x04\0\0\0\x80\x80\x80\x80");
    [
        ("png", image),
        ("wav", pcm),
        ("csv", b"0,3,100\n2,55,249".to_vec()),
        (
            "tmj",
            br#"{"layers":[{"type":"tilelayer","width":2,"height":1,"data":[1,2]}]}"#.to_vec(),
        ),
        (
            "json",
            br#"{"width":2,"height":1,"tiles":[1,2],"palettes":[3]}"#.to_vec(),
        ),
        (
            "json",
            br#"{"kind":"metasprite","sprites":[{"x":0,"y":4,"tile":1}]}"#.to_vec(),
        ),
        (
            "json",
            br#"{"kind":"effect","frames":[{"duration":2,"writes":[[16405,0]]}]}"#.to_vec(),
        ),
    ]
}

fn audit(ext: &str, bytes: &[u8], options: &Value) -> bool {
    let result = convert(ext, bytes, options, "seed", "seed");
    assert_eq!(result, convert(ext, bytes, options, "seed", "seed"));
    let Ok((report, outputs)) = result else {
        return false;
    };
    assert_eq!(report["source_bytes"], bytes.len());
    assert_eq!(report["files"].as_array().unwrap().len() + 1, outputs.len());
    assert_eq!(
        serde_json::from_slice::<Value>(&outputs["report.json"]).unwrap(),
        report
    );
    for (ext, bytes) in &outputs {
        if ext != "report.json" {
            assert!(report["files"].as_array().unwrap().iter().any(|entry| {
                entry["file"] == format!("seed.{ext}") && entry["bytes"] == bytes.len()
            }));
        }
        match ext.as_str() {
            "chr" => assert!(bytes.len().is_multiple_of(16) && bytes.len() <= 8192),
            "nam" => {
                assert_eq!(bytes.len(), 1024);
                assert_eq!(bytes[960..], outputs["atr"]);
            }
            "oam" => assert_eq!(bytes.len(), 256),
            "meta" => assert_eq!(bytes.len(), bytes[0] as usize * 4 + 1),
            "dmc" => {
                assert_eq!(bytes.len() % 16, 1);
                assert!(bytes.len() <= 4081);
                assert_eq!(report["registers"]["$4013"], (bytes.len() - 1) / 16);
            }
            "sfx" => {
                assert!(bytes.len() <= 8192);
                assert_eq!(bytes.last(), Some(&0));
            }
            _ => (),
        }
    }
    true
}

#[test]
fn in_memory_file_mutations_and_option_types_are_deterministic() {
    let mut state = 0x8f00_ee8du32;
    let mut random = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as usize
    };
    let bad_values = [
        Value::Null,
        json!(-1),
        json!(u64::MAX),
        json!(0.2),
        json!([]),
        json!({}),
        json!("unknown"),
    ];
    for (ext, seed) in seeds() {
        assert!(audit(ext, &seed, &Value::Null), "{ext}");
        for i in 0..1024 {
            let mut data = seed.clone();
            let idx = random() % data.len();
            match i % 5 {
                0 => data.truncate(idx),
                1 => data[idx] ^= 1 << (random() % 8),
                2 => data.insert(idx, random() as u8),
                3 => data[idx..][..(seed.len() - idx).min(4)].fill(0xff),
                _ => {
                    data.remove(idx);
                }
            }
            audit(ext, &data, &Value::Null);
        }
        for key in [
            "compress",
            "destination",
            "zp",
            "prefix_missing",
            "decoder",
            "max_decoder_cycles",
        ] {
            for value in &bad_values {
                let options = json!({(key): value});
                assert!(!audit(ext, &seed, &options), "{ext}, {key}, {value}");
            }
        }
    }
}

#[test]
fn structure_budget_applies_to_tokens_outside_quoted_values() {
    let quoted = format!("\"{}\"", r#"[,""#.replace('"', "\\\"").repeat(150_000));
    assert!(json_document(quoted.as_bytes()).is_ok());
    let many = format!("[{}1]", "1,".repeat(262144));
    assert!(
        json_document(many.as_bytes())
            .unwrap_err()
            .contains("budget")
    );
    let nested = format!("{}{}", "[".repeat(65), "]".repeat(65));
    assert!(
        json_document(nested.as_bytes())
            .unwrap_err()
            .contains("budget")
    );
}
