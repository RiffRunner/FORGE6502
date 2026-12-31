//! PNG import, quadrant-aware palette fitting and planar CHR encoding.
use super::*;
use map::Sprite;
use png::{ColorType, Decoder, Limits, Transformations};
#[cfg(test)]
mod atelier;
mod exact;
mod frames;

// Integer sRGB approximation of 2C02 hues for deterministic quantization.
// 0D is excluded. Equivalent black and white entries are canonicalized.
const RGB: [u32; 64] = [
    0x565656, 0x001579, 0x18088c, 0x38007d, 0x500055, 0x57001b, 0x500b00, 0x3a1d00, 0x1f2f00,
    0x073c00, 0x004200, 0x003a18, 0x002e51, 0, 0, 0, 0xa6a6a6, 0x0f4ac8, 0x4031e4, 0x731ed0,
    0x9a168f, 0xa81844, 0xa02b06, 0x804400, 0x536100, 0x267600, 0x018000, 0x007738, 0x006586, 0, 0,
    0, 0xffffff, 0x619dff, 0x9384ff, 0xc973ff, 0xf36aff, 0xff6d98, 0xff8050, 0xe99a13, 0xb7b600,
    0x85cf0a, 0x5ada40, 0x42d589, 0x49c2d3, 0x4e4e4e, 0, 0, 0xffffff, 0xc2d9ff, 0xd5ceff, 0xeac7ff,
    0xfbc4ff, 0xffc6db, 0xffcdbb, 0xf5d89e, 0xe0e495, 0xcbeea0, 0xbaf2b7, 0xb1efd4, 0xb4e8f3,
    0xb8b8b8, 0, 0,
];
type Hist = [u32; 64];
type Palette = [u8; 4];

fn rgb_cost(a: u32, b: u32) -> u32 {
    let delta = |shift: u32| {
        (((a >> shift) & 255) as i32 - ((b >> shift) & 255) as i32)
            .unsigned_abs()
            .pow(2)
    };
    2 * delta(16) + 4 * delta(8) + delta(0)
}
fn cost(a: u8, b: u8) -> u32 {
    rgb_cost(RGB[a as usize], RGB[b as usize])
}
fn nearest(rgb: u32) -> u8 {
    (0..64u8)
        .filter(|&i| i == 0xf || i % 16 <= 12 || matches!(i, 0x2d | 0x3d))
        .min_by_key(|&i| rgb_cost(rgb, RGB[i as usize]))
        .unwrap()
}

struct Picture {
    w: usize,
    h: usize,
    pixels: Vec<Option<u8>>,
    hist: Hist,
}

// Decode indexed rows before palette expansion. An out-of-range entry
// cannot be recovered after expansion substitutes a fallback RGB value.
fn indexed(
    header: &png::Info<'_>,
    output: &png::OutputInfo,
    raw: &[u8],
    alpha: u8,
) -> Result<Picture> {
    let (w, h) = (output.width as usize, output.height as usize);
    let bits = output.bit_depth as usize;
    if !matches!(bits, 1 | 2 | 4 | 8)
        || output.line_size != w * bits / 8
        || raw.len() != h * output.line_size
    {
        return Err("invalid indexed PNG row geometry".into());
    }
    let palette = header.palette.as_deref().ok_or("missing PNG palette")?;
    let opacity = header.trns.as_deref().unwrap_or_default();
    if palette.is_empty()
        || !palette.len().is_multiple_of(3)
        || palette.len() / 3 > 1 << bits
        || opacity.len() > palette.len() / 3
    {
        return Err("invalid indexed PNG palette or transparency table".into());
    }
    let mut entries = Vec::with_capacity(palette.len() / 3);
    for (i, c) in palette.as_chunks::<3>().0.iter().enumerate() {
        let a = opacity.get(i).copied().unwrap_or(255);
        entries.push((a >= alpha).then(|| nearest(u32::from_be_bytes([0, c[0], c[1], c[2]]))));
    }
    let mut pixels = Vec::with_capacity(w * h);
    let mut hist = [0; 64];
    let mask = u8::MAX >> (8 - bits);
    for &packed in raw {
        for shift in (0..8).step_by(bits).rev() {
            let index = usize::from((packed >> shift) & mask);
            let &pixel = entries.get(index).ok_or_else(|| {
                format!(
                    "PNG palette index {index} at pixel {} exceeds the {} declared entries",
                    pixels.len(),
                    entries.len()
                )
            })?;
            if let Some(id) = pixel {
                hist[id as usize] += 1
            }
            pixels.push(pixel);
        }
    }
    Ok(Picture { w, h, pixels, hist })
}

fn decode(bytes: &[u8], alpha: u8) -> Result<Picture> {
    // Check chunk framing independently of pixel decoding. A decoder can
    // return a complete first frame while the enclosing PNG is truncated.
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("invalid PNG signature".into());
    }
    let mut rest = &bytes[8..];
    let mut chunks = 0;
    loop {
        let header = rest.get(..8).ok_or("missing PNG chunk header")?;
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let end = len.checked_add(12).ok_or("PNG chunk length overflow")?;
        rest = rest.get(end..).ok_or("truncated PNG chunk")?;
        chunks += 1;
        if chunks == 1 {
            if &header[4..] != b"IHDR" || len != 13 {
                return Err("PNG must begin with a 13-byte IHDR".into());
            }
            let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            if !(8..=512).contains(&width)
                || !(8..=512).contains(&height)
                || width % 8 != 0
                || height % 8 != 0
            {
                return Err("PNG dimensions must be multiples of eight from 8 through 512".into());
            }
        }
        if chunks > 65536 {
            return Err("PNG chunk limit exceeded".into());
        }
        if &header[4..] == b"IEND" {
            if len != 0 || !rest.is_empty() {
                return Err("unexpected payload after PNG IEND".into());
            }
            break;
        }
    }
    // PNG's compatibility mode can silently discard a damaged tRNS chunk,
    // changing transparent sprite pixels to opaque colors.
    let mut checks = png::DecodeOptions::default();
    checks.set_ignore_checksums(false);
    checks.set_skip_ancillary_crc_failures(false);
    let mut decoder = Decoder::new_with_options(bytes, checks);
    decoder.set_limits(Limits {
        bytes: 16 * 1024 * 1024,
    });
    // The complete IHDR was checked above. Width is a multiple of eight,
    // so even packed one-bit rows contain no unused trailing pixels.
    if bytes[25] != ColorType::Indexed as u8 {
        decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    }
    decoder.set_ignore_text_chunk(true);
    let mut reader = decoder.read_info().map_err(|e| format!("PNG: {e}"))?;
    if reader.info().animation_control.is_some() {
        return Err("animated PNGs require separate static frames".into());
    }
    let (w, h) = reader.info().size();
    if w == 0 || h == 0 || w > 512 || h > 512 || w % 8 != 0 || h % 8 != 0 {
        return Err("PNG dimensions must be multiples of eight from 8 through 512".into());
    }
    let mut raw = vec![0; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut raw)
        .map_err(|e| format!("PNG frame: {e}"))?;
    reader.finish().map_err(|e| format!("PNG trailer: {e}"))?;
    if info.color_type == ColorType::Indexed {
        return indexed(reader.info(), &info, &raw[..info.buffer_size()], alpha);
    }
    let mut pixels = Vec::with_capacity((w * h) as usize);
    let mut hist = [0; 64];
    let mut cache = BTreeMap::new();
    for px in raw[..info.buffer_size()].chunks_exact(info.color_type.samples()) {
        let (rgb, a) = match info.color_type {
            ColorType::Grayscale => (0x010101 * px[0] as u32, 255),
            ColorType::GrayscaleAlpha => (0x010101 * px[0] as u32, px[1]),
            ColorType::Rgb | ColorType::Rgba => (
                u32::from_be_bytes([0, px[0], px[1], px[2]]),
                px.get(3).copied().unwrap_or(255),
            ),
            ColorType::Indexed => return Err("indexed PNG expansion failed".into()),
        };
        if a < alpha {
            pixels.push(None)
        } else {
            let id = *cache.entry(rgb).or_insert_with(|| nearest(rgb));
            pixels.push(Some(id));
            hist[id as usize] += 1;
        }
    }
    if pixels.len() != (w * h) as usize {
        return Err("incomplete PNG".into());
    }
    Ok(Picture {
        w: w as usize,
        h: h as usize,
        pixels,
        hist,
    })
}

fn color(value: &Value) -> Result<u8> {
    let c = num(value, 63, "NES palette color")?;
    if c == 13 {
        return Err("avoid unsafe NES color $0D, use $0F for black".into());
    }
    Ok(c)
}

fn manual(value: &Value) -> Result<Vec<Palette>> {
    let list = value
        .as_array()
        .ok_or("palette must contain four colors or 1..4 arrays of four colors")?;
    let row = |part: &Value| -> Result<Palette> {
        let colors = part
            .as_array()
            .filter(|row| row.len() == 4)
            .ok_or("palette rows need four NES color indices")?;
        Ok([
            color(&colors[0])?,
            color(&colors[1])?,
            color(&colors[2])?,
            color(&colors[3])?,
        ])
    };
    if list.len() == 4 && list[0].is_number() {
        return Ok(vec![row(value)?]);
    }
    if !(1..=4).contains(&list.len()) {
        return Err("supply one through four palettes".into());
    }
    let palettes: Vec<_> = list.iter().map(row).collect::<Result<_>>()?;
    if palettes.iter().any(|p| p[0] != palettes[0][0]) {
        return Err("palettes must share slot zero".into());
    }
    Ok(palettes)
}

fn lookup(id: u8, p: &Palette, sprite: bool) -> (u32, u8) {
    (usize::from(sprite)..4)
        .map(|i| (cost(id, p[i]), i as u8))
        .min()
        .unwrap()
}
fn error(hist: &Hist, p: &Palette, sprite: bool) -> u64 {
    hist.iter()
        .enumerate()
        .filter(|&(_, n)| *n > 0)
        .map(|(id, n)| *n as u64 * lookup(id as u8, p, sprite).0 as u64)
        .sum()
}
fn fit(hist: &Hist, back: u8, sprite: bool) -> Palette {
    let mut p = [back; 4];
    let mut best = [u32::MAX; 64];
    if !sprite {
        for (i, v) in best.iter_mut().enumerate() {
            *v = cost(i as u8, back)
        }
    }
    for slot in p.iter_mut().skip(1) {
        let mut winner = (u64::MAX, 0);
        for id in 0..64u8 {
            if hist[id as usize] == 0 || best[id as usize] == 0 {
                continue;
            }
            let mut distance = 0u64;
            for (i, &count) in hist.iter().enumerate() {
                if count != 0 {
                    distance += count as u64 * best[i].min(cost(i as u8, id)) as u64
                }
            }
            winner = winner.min((distance, id));
        }
        if winner.0 == u64::MAX {
            break;
        }
        *slot = winner.1;
        for (i, b) in best.iter_mut().enumerate() {
            *b = (*b).min(cost(i as u8, *slot))
        }
    }
    p
}

fn choose(hist: &Hist, palettes: &[Palette], sprite: bool) -> (u64, usize) {
    palettes
        .iter()
        .enumerate()
        .map(|(i, p)| (error(hist, p, sprite), i))
        .min()
        .unwrap()
}

fn automatic(hist: &Hist, regions: &[Hist], back: u8, sprite: bool) -> Vec<Palette> {
    // Seed the first group from overall frequency then allocate additional
    // groups to the worst represented cell. Refit at most six times.
    let mut palettes = vec![fit(hist, back, sprite)];
    for _ in 1..4 {
        let mut worst = (0, 0);
        for (i, h) in regions.iter().enumerate() {
            let distance = choose(h, &palettes, sprite).0;
            if distance > worst.0 {
                worst = (distance, i)
            }
        }
        if worst.0 == 0 {
            break;
        }
        let p = fit(&regions[worst.1], back, sprite);
        if palettes.contains(&p) {
            break;
        }
        palettes.push(p);
    }
    for _ in 0..6 {
        let mut groups = vec![[0; 64]; palettes.len()];
        for h in regions {
            let id = choose(h, &palettes, sprite).1;
            for (n, add) in groups[id].iter_mut().zip(h) {
                *n += add
            }
        }
        let mut changed = false;
        for (h, p) in groups.iter().zip(&mut palettes) {
            let candidate = fit(h, back, sprite);
            if error(h, &candidate, sprite) < error(h, p, sprite) {
                *p = candidate;
                changed = true
            }
        }
        if !changed {
            break;
        }
    }
    palettes
}

fn flipped(tile: &[u8], flags: u8) -> Vec<u8> {
    let mut out = vec![0; tile.len()];
    for (i, &byte) in tile.iter().enumerate() {
        let j = if flags & 0x80 == 0 {
            i
        } else {
            (i ^ 7) ^ if tile.len() == 32 { 16 } else { 0 }
        };
        out[j] = if flags & 0x40 == 0 {
            byte
        } else {
            byte.reverse_bits()
        };
    }
    out
}

pub(super) fn png(data: &[u8], options: &Value, files: &mut Outputs) -> Result<Value> {
    validate_keys(
        options,
        &[
            "mode",
            "palette",
            "background",
            "tile_base",
            "table",
            "pad_chr",
            "fill",
            "scroll",
            "max_pages",
            "max_upload_cycles",
            "alpha_threshold",
            "strict",
            "dedup",
            "flip_dedup",
            "sprite_height",
            "frame_width",
            "frame_height",
            "max_frames",
            "skip_empty",
            "x",
            "y",
            "anchor_x",
            "anchor_y",
            "behind",
            "max_tiles",
            "max_chr_bytes",
            "max_palette_remaps",
            "max_sprites",
            "max_sprites_per_scanline",
            "unused_oam_fill",
        ],
    )?;
    let mode = text(options, "mode", "background")?;
    if !matches!(mode, "background" | "tiles" | "sprite") {
        return Err("mode must be background, tiles or sprite".into());
    }
    let sprite = mode == "sprite";
    let bg = mode == "background";
    if !sprite
        && ["max_sprites", "max_sprites_per_scanline", "unused_oam_fill"]
            .iter()
            .any(|&field| options.get(field).is_some())
    {
        return Err("sprite limits and unused_oam_fill require sprite mode".into());
    }
    let requested_height = number(options, "sprite_height", 8, 16)? as usize;
    if !matches!(requested_height, 8 | 16) || !sprite && requested_height != 8 {
        return Err("sprite_height must be 8 or 16 in sprite mode and 8 otherwise".into());
    }
    let height = requested_height;
    let pic = decode(data, number(options, "alpha_threshold", 128, 255)? as u8)?;
    if pic.h % height != 0 {
        return Err("sprite_height must be 8 or 16 and divide the image height".into());
    }
    let mut sheet = frames::Sheet::new(&pic, height, sprite, options)?;
    if !bg
        && ["scroll", "max_pages", "max_upload_cycles"]
            .iter()
            .any(|&field| options.get(field).is_some())
    {
        return Err("scroll, max_pages and max_upload_cycles require a background image".into());
    }
    let layout = bg
        .then(|| map::Layout::new(pic.w / 8, pic.h / 8, options))
        .transpose()?;
    let base = number(options, "tile_base", 0, 255)? as usize;
    if height == 16 && base % 2 != 0 {
        return Err("8x16 sprite tile_base must be even".into());
    }
    let table = number(options, "table", 0, 1)? as usize;
    let pad = number(options, "pad_chr", 0, 8192)? as usize;
    if !matches!(pad, 0 | 4096 | 8192) {
        return Err("pad_chr must be 0, 4096 or 8192 bytes".into());
    }
    let strict = flag(options, "strict", false)?;
    let dedup = flag(options, "dedup", true)?;
    let flip_dedup = flag(options, "flip_dedup", true)? && sprite;
    let skip_empty = flag(options, "skip_empty", true)?;
    let priority = if flag(options, "behind", false)? {
        0x20
    } else {
        0
    };
    let anchor_x = number(options, "anchor_x", 0, 511)? as i32;
    let anchor_y = number(options, "anchor_y", 0, 511)? as i32;
    let (cell_w, cell_h) = if bg { (16, 16) } else { (8, height) };
    let cells = pic.w.div_ceil(cell_w);
    let mut regions = vec![[0; 64]; cells * pic.h.div_ceil(cell_h)];
    for (i, pixel) in pic.pixels.iter().enumerate() {
        if let Some(c) = pixel {
            regions[(i / pic.w / cell_h) * cells + (i % pic.w / cell_w)][*c as usize] += 1
        }
    }
    let default_back = if sprite || pic.pixels.iter().any(Option::is_none) {
        0xf
    } else {
        pic.hist
            .iter()
            .enumerate()
            .max_by_key(|(_, c)| **c)
            .unwrap()
            .0 as u8
    };
    let backdrop = options.get("background").map(color).transpose()?;
    let mut search_nodes = 0;
    let mut method = "explicit";
    let palettes = match options.get("palette") {
        Some(value) => {
            let palettes = manual(value)?;
            if backdrop.is_some_and(|n| n != palettes[0][0]) {
                return Err("palette slot zero conflicts with background".into());
            }
            palettes
        }
        None => {
            let back = backdrop.unwrap_or(default_back);
            let mut fitted = automatic(&pic.hist, &regions, back, sprite);
            method = "frequency";
            if regions.iter().any(|h| choose(h, &fitted, sprite).0 != 0)
                && let Some(exact) = exact::repair(
                    &pic.hist,
                    &regions,
                    back,
                    sprite,
                    backdrop.is_none() && !sprite && pic.pixels.iter().all(Option::is_some),
                    &mut search_nodes,
                )
            {
                method = "color_sets";
                fitted = exact;
            }
            fitted
        }
    };
    let mut palette_bytes = vec![palettes[0][0]; 16];
    let mut index = [[0; 64]; 4];
    let mut usage = [0; 4];
    for (i, p) in palettes.iter().enumerate() {
        palette_bytes[i * 4..i * 4 + 4].copy_from_slice(p);
        for c in 0..64u8 {
            index[i][c as usize] = lookup(c, p, sprite).1
        }
    }
    let cell_pals: Vec<_> = regions
        .iter()
        .map(|h| choose(h, &palettes, sprite).1)
        .collect();
    let mut patterns = vec![];
    let mut tiles = vec![];
    let mut attributes = vec![];
    let mut seen = BTreeMap::<Vec<u8>, (u8, u8)>::new();
    let mut remapped = 0;
    let mut reused = 0;
    let mut flipped_reuses = 0;
    let mut blank = 0;
    for y in (0..pic.h).step_by(height) {
        for x in (0..pic.w).step_by(8) {
            let palette = cell_pals[(y / cell_h) * cells + x / cell_w];
            let mut pattern = vec![0; 2 * height];
            for row in 0..height {
                for col in 0..8 {
                    let Some(c) = pic.pixels[(y + row) * pic.w + x + col] else {
                        continue;
                    };
                    let slot = index[palette][c as usize];
                    if cost(c, palettes[palette][slot as usize]) > 0 {
                        remapped += 1
                    }
                    let offset = row / 8 * 16 + row % 8;
                    pattern[offset] |= (slot & 1) << (7 - col);
                    pattern[offset + 8] |= (slot >> 1) << (7 - col);
                }
            }
            if sprite && skip_empty && pattern.iter().all(|v| *v == 0) {
                blank += 1;
                continue;
            }
            usage[palette] += 1;
            let (id, flip) = if let Some(&entry) = seen.get(&pattern) {
                reused += 1;
                if entry.1 != 0 {
                    flipped_reuses += 1
                }
                entry
            } else {
                let tile = base + patterns.len() / 16;
                if tile + height / 8 > 256 {
                    return Err(format!(
                        "CHR tile index {tile} exceeds pattern table capacity. Reduce unique tiles or tile_base"
                    ));
                }
                let id = if height == 16 {
                    (tile | table) as u8
                } else {
                    tile as u8
                };
                if dedup {
                    seen.insert(pattern.clone(), (id, 0));
                    if flip_dedup {
                        for flags in [0x40, 0x80, 0xc0] {
                            seen.entry(flipped(&pattern, flags)).or_insert((id, flags));
                        }
                    }
                }
                patterns.extend(pattern);
                (id, 0)
            };
            if sprite {
                sheet.push(
                    x,
                    y,
                    Sprite {
                        dx: x as i32 - anchor_x,
                        dy: y as i32 - anchor_y,
                        tile: id,
                        attr: palette as u8 | flip | priority,
                    },
                );
            } else {
                tiles.push(id);
                attributes.push(palette as u8);
            }
        }
    }
    if strict && remapped > 0 {
        return Err(format!(
            "palette constraints remap {remapped} pixels. Supply compatible palettes or disable strict"
        ));
    }
    let chr_bytes = patterns.len();
    let tile_count = chr_bytes / 16;
    budget(options, "max_tiles", tile_count)?;
    budget(options, "max_palette_remaps", remapped)?;
    if pad != 0 {
        let offset = base * 16 + if pad == 8192 { table * 4096 } else { 0 };
        let mut block = vec![0; pad];
        block[offset..offset + chr_bytes].copy_from_slice(&patterns);
        patterns = block;
    }
    budget(options, "max_chr_bytes", patterns.len())?;
    let load = match pad {
        8192 => 0,
        4096 => table * 4096,
        _ => table * 4096 + base * 16,
    };
    let mut report = json!({
        "kind":"png","mode":mode,"width":pic.w,"height":pic.h,"tile_base":base,
        "table":table,"pattern_address":table*4096+base*16,"source_tiles":pic.w/8*(pic.h/8),
        "chr_load_address":load,"palette_address":if sprite{0x3f10}else{0x3f00},
        "unique_tiles":tile_count,"reused_units":reused,"flipped_reuses":flipped_reuses,
        "empty_sprites_skipped":blank,"chr_bytes":patterns.len(),"chr_free_tiles":256-base-tile_count,
        "palette_colors":palettes,"palette_usage":usage,"palette_remapped_pixels":remapped,
        "palette_method":method,"palette_search_nodes":search_nodes,
        "palette_bytes":16,"ram_bytes":0
    });
    let mut rom_bytes = patterns.len() + 16;
    if let Some(layout) = layout {
        rom_bytes += layout.write(
            &tiles,
            &attributes,
            number(options, "fill", 0, 255)? as u8,
            files,
            &mut report,
        )?;
    } else if sprite {
        rom_bytes += sheet.write(options, files, &mut report)?;
        report["ram_bytes"] = json!(256);
    } else {
        rom_bytes += tiles.len() * 2;
        files.insert("map".into(), tiles);
        files.insert("ids".into(), attributes);
    }
    report["rom_bytes"] = json!(rom_bytes);
    files.insert("chr".into(), patterns);
    files.insert("pal".into(), palette_bytes);
    Ok(report)
}
