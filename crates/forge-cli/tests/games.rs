//! End-to-end tests for the public executable. All projects go into fresh temporary directories.
#[path = "cases/mmc3_starter.rs"]
mod mmc3_starter;

use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("forge-{}-{now}-{name}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn put(&self, file: &str, body: &str) {
        fs::write(self.0.join(file), body).unwrap();
    }

    fn run(&self, args: &[&str], ok: bool) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_forge"))
            .current_dir(&self.0)
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(
            out.status.success(),
            ok,
            "{args:?}\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn license_guide_includes_full_texts_without_a_checkout() {
    let sandbox = Sandbox::new("license");
    let output = sandbox.run(&["doc", "license"], true);
    let guide = output.as_str().unwrap();
    for text in [
        include_str!("../../../LICENSING.md"),
        include_str!("../../../LICENSE"),
        include_str!("../../../LICENSES/0BSD.txt"),
        include_str!("../../../LICENSES/CC0-1.0.txt"),
    ] {
        assert_eq!(guide.matches(text).count(), 1);
    }
    let notices = sandbox.run(&["doc", "notices"], true);
    assert_eq!(notices, include_str!("../../../docs/third-party.txt"));
}

#[test]
fn blank_game_runs_from_an_empty_working_directory() {
    let game = Sandbox::new("canvas");
    game.run(&["new", "First game", "--example", "canvas"], true);
    let build = game.run(&["build", "First game"], true);
    assert_eq!(build["target"]["mapper"], 0);
    let rom = build["output"].as_str().unwrap();
    let frame = game.run(&["run", rom, "--frames", "32", "--headless"], true);
    assert_eq!(frame["frame_crc32"], "64e4bac4");
    assert_eq!(frame["cpu"]["halted"], false);
    let suite = game.run(&["test", "First game", "--headless"], true);
    assert_eq!(suite["passed"], true);
    assert_eq!(suite["tests"][0]["checks"], 7);
}
