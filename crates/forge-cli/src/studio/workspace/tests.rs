use super::*;

#[test]
fn chr_uses_two_planes_and_does_not_modify_adjacent_tiles() {
    assert!(Atlas::new(&[]).is_err());
    assert!(Atlas::new(&[0; 17]).is_err());
    let mut atlas = Atlas::new(&[0; 48]).unwrap();
    atlas.index = 1;
    atlas.begin();
    for y in 0..8 {
        for x in 0..8 {
            atlas.paint(x, y, ((x + y) % 4) as u8);
        }
    }
    assert_eq!(&atlas.data[16..20], &[0x55, 0xaa, 0x55, 0xaa]);
    assert_eq!(&atlas.data[24..28], &[0x33, 0x66, 0xcc, 0x99]);
    let before = atlas.data.clone();
    atlas.paint(8, 0, 2);
    atlas.paint(1, 8, 3);
    atlas.paint(2, 2, 4);
    assert_eq!(atlas.data, before);
    atlas.flip(false);
    atlas.flip(true);
    for y in 0..8 {
        for x in 0..8 {
            assert_eq!(atlas.pixel(1, x, y), (14 - x - y) % 4);
        }
    }
    assert_eq!(&atlas.data[..16], &[0; 16]);
    assert_eq!(&atlas.data[32..], &[0; 16]);
    atlas.index = 0;
    atlas.undo(false);
    atlas.undo(false);
    assert_eq!(atlas.index, 1);
    assert_eq!(atlas.data, before);
    atlas.undo(false);
    assert_eq!(atlas.data, [0; 48]);
    atlas.undo(true);
    assert_eq!(atlas.data, before);
}

#[test]
fn every_scene_cell_only_affects_its_tile_or_palette_quadrant() {
    assert!(Scene::new(&[0; 960]).is_err());
    let mut scene = Scene::new(&[0; 1024]).unwrap();
    for row in 0..30 {
        for col in 0..32 {
            scene.tile = 255;
            scene.attributes = false;
            scene.begin();
            scene.paint(col, row, false);
            scene.attributes = true;
            scene.palette = 3;
            scene.paint(col, row, false);
            let mut wanted = [0; 1024];
            wanted[row * 32 + col] = 255;
            let offset = 960 + (row / 4) * 8 + col / 4;
            let quadrant = ((row / 2) % 2) * 2 + (col / 2) % 2;
            wanted[offset] = 3 << (quadrant * 2);
            assert_eq!(scene.data, wanted);
            assert_eq!(scene.group(col ^ 1, row ^ 1), 3);
            scene.tile = 1;
            scene.palette = 0;
            scene.paint(col, row, true);
            assert_eq!((scene.tile, scene.palette), (255, 3));
            scene.undo(false);
            assert_eq!(scene.data, [0; 1024]);
        }
    }
    scene.undo(true);
    assert_eq!((scene.data[959], scene.data[1023]), (255, 12));
    scene.attributes = false;
    scene.begin();
    scene.paint(32, 0, false);
    scene.paint(0, 30, false);
    assert_eq!((scene.data[32], scene.data[960]), (0, 0));
}

#[test]
fn licenses_are_a_read_only_guide_in_existing_games() {
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mmc3-two-windows/main.ax");
    let mut book = Book::open(&file).unwrap();
    let page = book
        .pages
        .iter_mut()
        .find(|p| p.tab == Tab::Guide && p.label == "Licenses")
        .unwrap();
    assert!(page.path.is_none());
    page.update("accidental edit".into());
    assert_eq!(page.text, plain(crate::commands::LICENSES));
    assert!(!book.dirty());
}

#[test]
fn conflicting_test_file_stops_saving_before_source_is_written() {
    let base = std::env::temp_dir().join(format!(
        "forge conflict {}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&base).unwrap();
    let source = base.join("main.ax");
    let tests = base.join("tests.json");
    fs::write(&source, "// before\r\n").unwrap();
    fs::write(&tests, "[]\n").unwrap();
    let mut book = Book::open(&source).unwrap();
    book.edit().update("// after\n".into());
    let suite = book.tab(Tab::Tests).unwrap();
    book.pages[suite].update("[{}]\n".into());
    fs::write(&tests, "[42]\n").unwrap();
    assert!(
        book.save()
            .unwrap_err()
            .to_string()
            .contains("changed on disk")
    );
    assert_eq!(fs::read(&source).unwrap(), b"// before\r\n");
    assert_eq!(fs::read(&tests).unwrap(), b"[42]\n");
    assert!(book.dirty());
    fs::write(&tests, "[]\n").unwrap();
    assert_eq!(book.save().unwrap(), 2);
    assert!(!book.dirty());
    assert_eq!(fs::read(&source).unwrap(), b"// after\r\n");
    assert_eq!(fs::read(&tests).unwrap(), b"[{}]\n");
    fs::remove_file(source).unwrap();
    fs::remove_file(tests).unwrap();
    fs::remove_dir(base).unwrap();
}
