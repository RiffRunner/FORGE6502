use super::Sandbox;
use std::fs;

const FILES: [&str; 6] = [
    "Forge.toml",
    "README.md",
    "main.ax",
    "scene.nam",
    "tests.json",
    "tiles.chr",
];

#[test]
fn creates_editable_mmc3_game_and_tests_both_windows() {
    let t = Sandbox::new("starter");
    let name = "My Game 01 - 星";
    let game = t.0.join(name);
    let new = t.run(&["new", name, "--example", "mmc3"], true);
    assert_eq!(new["mapper"], "mmc3");
    assert_eq!(new["rom_bytes"], 786448);
    assert_eq!(fs::read_dir(&game).unwrap().count(), FILES.len());
    for file in FILES {
        assert!(game.join(file).is_file(), "missing {file}");
    }
    let b = t.run(&["build", name, "--deny-assumptions"], true);
    let target = &b["target"];
    assert_eq!(target["mapper"], 4);
    assert_eq!(target["prg_kib"], 512);
    assert_eq!(target["chr_kib"], 256);
    assert_eq!(target["region"], "ntsc");
    assert_eq!(target["mirroring"], "vertical");
    assert_eq!(target["policy"], "stable");
    let rom = fs::read(game.join("build/main.nes")).unwrap();
    assert_eq!(&rom[..8], b"NES\x1a\x20\x20\x41\x00");
    assert_eq!(rom.len(), 786448);
    for (bank, value) in [(0, 2), (60, 4), (1, 0), (61, 1)] {
        assert_eq!(rom[16 + bank * 8192], value, "PRG bank {bank}");
    }
    assert_eq!(
        &rom[16 + 512 * 1024..16 + 520 * 1024],
        fs::read(game.join("tiles.chr")).unwrap()
    );
    let result = t.run(&["test", name, "--headless"], true);
    assert_eq!(result["passed"], true);
    let cases = result["tests"].as_array().unwrap();
    assert_eq!(cases.len(), 3);
    assert_eq!(
        cases
            .iter()
            .map(|c| c["checks"].as_u64().unwrap())
            .sum::<u64>(),
        49
    );
}

#[test]
fn initializes_only_empty_folders_and_preserves_existing_files() {
    let t = Sandbox::new("starter-init");
    let name = "Game";
    let game = t.0.join(name);
    fs::create_dir(&game).unwrap();
    t.run(&["new", name, "--example", "mmc3"], false);
    let init = [
        "init",
        name,
        "--example",
        "mmc3",
        "--mapper",
        "4",
        "--mirroring",
        "vertical",
    ];
    t.run(&init, true);
    t.put("Game/main.ax", "my own code");
    t.run(&init, false);
    assert_eq!(fs::read(game.join("main.ax")).unwrap(), b"my own code");
    assert_eq!(fs::read_dir(&game).unwrap().count(), FILES.len());
    // Even unrelated files should force Studio to ask for a child folder.
    t.put("other.txt", "keep");
    t.run(&["init", ".", "--example", "mmc3"], false);
    assert_eq!(fs::read(t.0.join("other.txt")).unwrap(), b"keep");
    assert_eq!(fs::read_dir(&t.0).unwrap().count(), 2);
}

#[test]
fn incompatible_mmc3_starter_settings_write_nothing() {
    let t = Sandbox::new("starter-board");
    for (arg, val) in [
        ("--mapper", "nrom"),
        ("--prg", "32"),
        ("--chr", "512"),
        ("--region", "pal"),
        ("--mirroring", "horizontal"),
    ] {
        t.run(&["new", "wrong", "--example", "mmc3", arg, val], false);
        assert!(!t.0.join("wrong").exists());
    }
}
