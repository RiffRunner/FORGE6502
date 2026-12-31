//! Read-only integration check on Glass Shift's actual source artwork.
//! Use png's RGBA expansion, independently compose tile bitplanes, attributes
//! and source OAM pages, and compare every pixel before emulator color mapping.
use super::RGB;
use std::{fs, path::Path};

struct Asset {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    chr: Vec<u8>,
    palette: Vec<u8>,
}

impl Asset {
    fn checked(base: &Path, stem: &str) -> Self {
        let path = base.join(format!("source/{stem}.png"));
        let output = base.join("art");
        let options =
            serde_json::from_slice(&fs::read(path.with_extension("json")).unwrap()).unwrap();
        let report = crate::verify(&path, &output, &options).unwrap();
        assert_eq!(report["palette_remapped_pixels"], 0);
        assert_eq!(report["verified"], true);
        let mut png = png::Decoder::new(fs::File::open(path).unwrap());
        png.set_transformations(png::Transformations::EXPAND);
        let mut reader = png.read_info().unwrap();
        let mut rgba = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut rgba).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(info.bit_depth, png::BitDepth::Eight);
        let file = |ext| fs::read(output.join(format!("{stem}.{ext}"))).unwrap();
        Self {
            width: info.width as usize,
            height: info.height as usize,
            rgba,
            chr: file("chr"),
            palette: file("pal"),
        }
    }

    fn texel(&self, tile: u8, x: usize, y: usize) -> usize {
        let row = 16 * usize::from(tile) + y;
        let bit = 0x80 >> x;
        usize::from(self.chr[row] & bit != 0) + 2 * usize::from(self.chr[row + 8] & bit != 0)
    }

    fn color(&self, which: u8, slot: usize) -> [u8; 4] {
        let index = self.palette[4 * usize::from(which) + slot];
        let [_, r, g, b] = RGB[usize::from(index)].to_be_bytes();
        [r, g, b, 255]
    }

    fn compare(&self, x: usize, y: usize, color: [u8; 4]) {
        let pos = 4 * (y * self.width + x);
        assert_eq!(self.rgba[pos..pos + 4], color, "pixel ({x},{y})");
    }
}

const BASE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/atelier");

#[test]
fn each_workshop_pixel_matches_the_nametable_and_attribute_quadrants() {
    let dir = Path::new(BASE);
    let bg = Asset::checked(dir, "workshop");
    let map = fs::read(dir.join("art/workshop.nam")).unwrap();
    assert_eq!((bg.width, bg.height), (256, 240));
    for y in 0..bg.height {
        for x in 0..bg.width {
            let tile = map[32 * (y / 8) + x / 8];
            let attr = map[960 + 8 * (y / 32) + x / 32];
            let shift = (x / 16) % 2 * 2 + (y / 16) % 2 * 4;
            let slot = bg.texel(tile, x % 8, y % 8);
            let pal = if slot == 0 { 0 } else { (attr >> shift) & 3 };
            bg.compare(x, y, bg.color(pal, slot));
        }
    }
}

#[test]
fn all_twelve_actor_poses_reconstruct_from_their_snapshot_pages() {
    let dir = Path::new(BASE);
    let sprites = Asset::checked(dir, "actors");
    let pages = fs::read(dir.join("art/actors.oam")).unwrap();
    assert_eq!((sprites.width, sprites.height), (64, 48));
    assert_eq!(pages.len(), 12 * 256);
    for (i, page) in pages.as_chunks::<256>().0.iter().enumerate() {
        let mut frame = [[[0; 4]; 16]; 16];
        for &[y, tile, attr, x] in page.as_chunks::<4>().0.iter().rev() {
            // The configured origin is (0,1), so stored Y is the local row.
            if y == 255 {
                continue;
            }
            for v in 0..8 {
                for u in 0..8 {
                    let col = if attr & 0x40 == 0 { u } else { 7 - u };
                    let row = if attr & 0x80 == 0 { v } else { 7 - v };
                    let slot = sprites.texel(tile, col, row);
                    if slot != 0 {
                        frame[usize::from(y) + v][usize::from(x) + u] =
                            sprites.color(attr & 3, slot);
                    }
                }
            }
        }
        for (v, row) in frame.into_iter().enumerate() {
            for (u, color) in row.into_iter().enumerate() {
                sprites.compare(i % 4 * 16 + u, i / 4 * 16 + v, color);
            }
        }
    }
}
