//! The warm compiler must admit exactly the same input graph as a cold one.
//! All targets below belong to a unique, test-owned temporary directory.
use super::*;
use std::sync::atomic::{AtomicU32, Ordering};

struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "forge-check-inputs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[cfg(any(windows, unix))]
struct DirectoryLink(PathBuf);
#[cfg(any(windows, unix))]
impl DirectoryLink {
    fn new(path: PathBuf, target: &Path) -> Self {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, &path).unwrap();
        #[cfg(windows)]
        {
            // Directory junctions do not require the symlink privilege.
            let output = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command",
                    "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:FORGE_JUNCTION -Target $env:FORGE_DEST | Out-Null"])
                .env("FORGE_JUNCTION", &path).env("FORGE_DEST",target)
                .output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Self(path)
    }
}
#[cfg(any(windows, unix))]
impl Drop for DirectoryLink {
    fn drop(&mut self) {
        #[cfg(windows)]
        fs::remove_dir(&self.0).unwrap();
        #[cfg(unix)]
        fs::remove_file(&self.0).unwrap();
    }
}

fn check(session: &mut Session, entry: &Path) -> R<Value> {
    session.request(&json!({"method":"check","version":1,"path":entry}))
}

#[test]
fn chr_changes_invalidate_the_cached_image_without_a_source_edit() {
    let temp = Root::new();
    let path = temp.0.join("game.ax");
    let tile = temp.0.join("sprite.chr");
    fs::write(
        &path,
        r#"@reset fn boot(){loop{}} chr(0, 128)=incbin("sprite.chr")"#,
    )
    .unwrap();
    fs::write(&tile, [0x31; 16]).unwrap();
    let mut s = Session::default();
    assert_eq!(check(&mut s, &path).unwrap()["cache_hit"], false);
    assert_eq!(check(&mut s, &path).unwrap()["cache_hit"], true);
    fs::write(&tile, [0x49; 16]).unwrap();
    assert_eq!(check(&mut s, &path).unwrap()["cache_hit"], false);
    let addr = 16 + 32768 + 128;
    assert_eq!(s.cache.as_ref().unwrap().build.image.rom[addr], 0x49);
    fs::remove_file(tile).unwrap();
    assert!(check(&mut s, &path).is_err());
}

#[test]
fn incbin_changes_and_manifest_precedence_invalidate_the_cache() {
    let temp = Root::new();
    let src = temp.0.join("src");
    fs::create_dir(&src).unwrap();
    let entry = src.join("main.s");
    fs::write(
        &entry,
        "reset: jmp reset\n.incbin \"tile.chr\"\n.vectors reset,reset,reset",
    )
    .unwrap();
    fs::write(src.join("tile.chr"), [42]).unwrap();
    let mut s = Session::default();
    assert_eq!(check(&mut s, &entry).unwrap()["cache_hit"], false);
    assert_eq!(check(&mut s, &entry).unwrap()["cache_hit"], true);
    fs::write(src.join("tile.chr"), [43]).unwrap();
    assert_eq!(check(&mut s, &entry).unwrap()["cache_hit"], false);
    assert_eq!(s.cache.as_ref().unwrap().build.image.rom[19], 43);
    fs::write(temp.0.join("Forge.toml"), "").unwrap();
    assert_eq!(check(&mut s, &entry).unwrap()["cache_hit"], false);
    fs::write(src.join("Forge.toml"), "").unwrap();
    assert_eq!(check(&mut s, &entry).unwrap()["cache_hit"], false);
    fs::write(temp.0.join("Forge.toml"), "bad = [").unwrap();
    assert_eq!(check(&mut s, &entry).unwrap()["cache_hit"], true);
    fs::remove_file(src.join("Forge.toml")).unwrap();
    assert!(check(&mut s, &entry).is_err());
}

#[test]
#[cfg(any(windows, unix))]
fn junction_swaps_change_the_identity_of_missing_documents() {
    let temp = Root::new();
    let entry = temp.0.join("main.ax");
    fs::write(
        &entry,
        "include \"live/state.ax\"\n@reset fn start(){loop{tick()}}",
    )
    .unwrap();
    for name in ["one", "two"] {
        fs::create_dir(temp.0.join(name)).unwrap();
    }
    let mut session = Session::default();
    let again = json!({"version":1,"method":"check"});
    {
        let _live = DirectoryLink::new(temp.0.join("live"), &temp.0.join("one"));
        session
            .request(
                &json!({"version":1,"method":"check","path":entry,"documents":[
                    {"path":"one/state.ax","source":"zp v:u8=2\nfn tick(){ v +%= 1 }"},
                    {"path":"two/state.ax","source":"zp v:u8=2\nfn tick(){ v +%= 3 }"}
                ]}),
            )
            .unwrap();
        assert_eq!(session.request(&again).unwrap()["cache_hit"], true);
    }
    let before = session.cache.as_ref().unwrap().build.image.rom.clone();
    let _live = DirectoryLink::new(temp.0.join("live"), &temp.0.join("two"));
    assert_eq!(session.request(&again).unwrap()["cache_hit"], false);
    assert_ne!(session.cache.as_ref().unwrap().build.image.rom, before);
    assert_eq!(session.request(&again).unwrap()["cache_hit"], true);
}

#[test]
#[cfg(any(windows, unix))]
fn junction_swaps_recheck_the_whole_path_even_for_identical_files() {
    let temp = Root::new();
    let project = temp.0.join("game");
    let outside = temp.0.join("outside");
    fs::create_dir(&outside).unwrap();
    for parent in [
        project.join("live"),
        project.join("copy"),
        outside.join("copy"),
    ] {
        let target = parent.join("inside");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("state.ax"), "zp v:u8=2\nfn tick(){ v +%= 1 }").unwrap();
        fs::write(target.join("data.s"), ".byte $42\n").unwrap();
        fs::write(target.join("tile.chr"), [0x42]).unwrap();
    }
    let mut cases = [
        (
            "main.ax",
            "include \"live/inside/state.ax\"\n@reset fn start(){loop{tick()}}",
        ),
        (
            "source.asm",
            ".include \"live/inside/data.s\"\nreset: jmp reset\n.vectors reset,reset,reset",
        ),
        (
            "bytes.asm",
            "reset: jmp reset\n.incbin \"live/inside/tile.chr\"\n.vectors reset,reset,reset",
        ),
    ]
    .map(|(name, text)| {
        let entry = project.join(name);
        fs::write(&entry, text).unwrap();
        (Session::default(), entry)
    });
    let warm = |cases: &mut [(Session, PathBuf)]| {
        for (session, entry) in cases {
            assert_eq!(
                check(session, entry).unwrap()["cache_hit"],
                false,
                "{}",
                entry.display()
            );
            assert_eq!(
                check(session, entry).unwrap()["cache_hit"],
                true,
                "{}",
                entry.display()
            );
        }
    };
    warm(&mut cases);
    fs::rename(project.join("live"), project.join("original")).unwrap();
    {
        let _live = DirectoryLink::new(project.join("live"), &project.join("copy"));
        warm(&mut cases);
    }
    // The path now reaches the original *canonical* file through a directory
    // outside the game first. Comparing the canonical leaf alone is too weak.
    let _back = DirectoryLink::new(outside.join("inside"), &project.join("copy/inside"));
    for target in [&outside, &outside.join("copy")] {
        let _live = DirectoryLink::new(project.join("live"), target);
        for (session, entry) in &mut cases {
            let error = check(session, entry).unwrap_err().to_string();
            assert!(
                error.contains("escapes project directory"),
                "{}: {error}",
                entry.display()
            );
        }
    }
}
