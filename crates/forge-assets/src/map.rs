use super::*;

const MAX_PAGES: usize = 16;

/// Screen dimensions are positive and the product of their ceilings is bounded
/// before allocating any plane. Each page has its own attribute grid.
pub(super) struct Layout {
    w: usize,
    h: usize,
    cols: usize,
    rows: usize,
    scroll: &'static str,
}

impl Layout {
    pub(super) fn new(w: usize, h: usize, options: &Value) -> Result<Self> {
        let scroll = match options.get("scroll") {
            None => "",
            Some(v) if v == "x" => "x",
            Some(v) if v == "y" => "y",
            Some(v) if v == "xy" => "xy",
            _ => return Err("scroll must be x, y or xy".into()),
        };
        if w == 0 || h == 0 {
            return Err("tilemap requires positive width and height".into());
        }
        if (w > 32 && !scroll.contains('x')) || (h > 30 && !scroll.contains('y')) {
            return Err("background exceeds 32x30 tiles on a fixed axis. Enable scroll on the required axes or use tiles mode for an atlas".into());
        }
        let (cols, rows) = (w.div_ceil(32), h.div_ceil(30));
        if cols > MAX_PAGES / rows {
            return Err(format!(
                "scrolling background exceeds {MAX_PAGES} nametables"
            ));
        }
        budget(options, "max_pages", cols * rows)?;
        Ok(Self {
            w,
            h,
            cols,
            rows,
            scroll,
        })
    }

    pub(super) fn write(
        self,
        tiles: &[u8],
        palettes: &[u8],
        fill: u8,
        files: &mut Outputs,
        report: &mut Value,
    ) -> Result<usize> {
        let Self {
            w,
            h,
            cols,
            rows,
            scroll,
        } = self;
        if tiles.len() != w * h || palettes.len() != w * h {
            return Err("tile and palette arrays must match the background dimensions".into());
        }
        let mut nam = vec![fill; 1024 * cols * rows];
        let mut atr = vec![0; 64 * cols * rows];
        for y in 0..h {
            for x in 0..w {
                let n = y * w + x;
                let pal = palettes[n];
                if pal > 3 || pal != palettes[(y & !1) * w + (x & !1)] {
                    return Err(format!(
                        "tiles in 2x2 quadrant ({},{}) must share a palette in 0..3",
                        x / 2,
                        y / 2
                    ));
                }
                let page = (y / 30) * cols + x / 32;
                let (u, v) = (x % 32, y % 30);
                nam[page * 1024 + v * 32 + u] = tiles[n];
                // Row 30 starts a fresh attribute byte. Its palette occupies
                // the top quadrant again, not the bottom of the preceding page.
                let shift = (u & 2) + 2 * (v & 2);
                atr[page * 64 + (v / 4) * 8 + u / 4] |= pal << shift;
            }
        }
        for (page, attributes) in nam.chunks_mut(1024).zip(atr.chunks(64)) {
            page[960..].copy_from_slice(attributes);
        }
        if !scroll.is_empty() {
            let resident = cols.min(2) * rows.min(2);
            let pages: Vec<_> = (0..cols * rows)
                .map(|index| {
                    let (x, y) = (index % cols, index / cols);
                    let slot = (x % 2) + 2 * (y % 2);
                    json!({
                        "index":index, "column":x, "row":y,
                        "columns":(w-x*32).min(32), "rows":(h-y*30).min(30),
                        "nam_offset":index*1024, "atr_offset":index*64,
                        "stream":format!("nam{index:02}"), "ppu_address":0x2000+slot*1024
                    })
                })
                .collect();
            report["scroll"] = json!(scroll);
            report["recommended_mirroring"] = json!(match scroll {
                "x" => "vertical",
                "y" => "horizontal",
                _ => "four-screen",
            });
            report["pages"] = json!(pages);
            report["page_columns"] = json!(cols);
            report["page_rows"] = json!(rows);
            report["vram_bytes"] = json!(resident * 1024);
            report["requires_streaming"] = json!(resident < cols * rows);
        }
        let len = nam.len();
        files.insert("nam".into(), nam);
        files.insert("atr".into(), atr);
        files.insert("map".into(), tiles.to_vec());
        Ok(len)
    }
}

pub(super) fn csv(data: &[u8], options: &Value, files: &mut Outputs) -> Result<Value> {
    let csv = std::str::from_utf8(data).map_err(|_| "tile CSV must be UTF-8")?;
    let mut w = 0;
    let mut h = 0;
    let mut tiles = vec![];
    for line in csv
        .trim_start_matches('\u{feff}')
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        let mut cols = 0;
        for field in line.split(',') {
            if cols >= MAX_PAGES * 32 || h >= MAX_PAGES * 30 || tiles.len() >= MAX_PAGES * 960 {
                return Err(format!("CSV exceeds {MAX_PAGES} nametables"));
            }
            tiles.push(field.trim().parse::<u8>().map_err(|_| {
                format!("expected a tile byte at row {}, column {}", h + 1, cols + 1)
            })?);
            cols += 1;
        }
        if w != 0 && w != cols {
            return Err("tile CSV has rows of unequal width".into());
        }
        w = cols;
        h += 1;
        Layout::new(w, h, options)?;
    }
    tilemap(&json!({"width":w,"height":h,"tiles":tiles}), options, files)
}

pub(super) fn tilemap(doc: &Value, options: &Value, files: &mut Outputs) -> Result<Value> {
    validate_keys(
        options,
        &[
            "fill",
            "tile_base",
            "layer",
            "palette",
            "scroll",
            "max_pages",
            "max_upload_cycles",
        ],
    )?;
    let fill = number(options, "fill", 0, 255)? as u8;
    let base = number(options, "tile_base", 0, 255)?;
    let pal = number(options, "palette", 0, 3)? as u8;
    let (map, data, firstgid, tilecount) = if let Some(layers) = doc.get("layers") {
        if number(doc, "tilewidth", 8, u32::MAX)? != 8
            || number(doc, "tileheight", 8, u32::MAX)? != 8
            || text(doc, "orientation", "orthogonal")? != "orthogonal"
            || flag(doc, "infinite", false)?
            || text(doc, "type", "map")? != "map"
        {
            return Err("Tiled imports require a finite orthogonal 8x8 map".into());
        }
        let wanted = text(options, "layer", "")?;
        let layer = layers
            .as_array()
            .ok_or("expected Tiled layer array")?
            .iter()
            .find(|layer| {
                layer["type"] == "tilelayer" && (wanted.is_empty() || layer["name"] == wanted)
            })
            .ok_or("Tiled tile layer not found")?;
        if !matches!(text(layer, "encoding", "")?, "" | "csv")
            || !text(layer, "compression", "")?.is_empty()
            || layer.get("chunks").is_some()
            || ["offsetx", "offsety", "x", "y", "startx", "starty"]
                .into_iter()
                .any(|k| layer.get(k).is_some_and(|a| a.as_f64() != Some(0.0)))
        {
            return Err(
                "Tiled imports require an uncompressed flat tile array at origin (0,0)".into(),
            );
        }
        let sets = doc
            .get("tilesets")
            .map(|v| v.as_array().ok_or("expected a Tiled tilesets array"))
            .transpose()?;
        if sets.is_some_and(|v| v.len() > 1) {
            return Err("Tiled imports support one tileset per map".into());
        }
        let set = sets.and_then(|s| s.first()).unwrap_or(&Value::Null);
        if sets.is_some_and(|v| !v.is_empty())
            && (!set.is_object()
                || number(set, "tilewidth", 8, u32::MAX)? != 8
                || number(set, "tileheight", 8, u32::MAX)? != 8)
        {
            return Err("expected one 8x8 Tiled tileset descriptor".into());
        }
        let firstgid = number(set, "firstgid", 1, 0x0fff_ffff)?;
        let count = number(set, "tilecount", u32::MAX, u32::MAX)?;
        if firstgid == 0 {
            return Err("firstgid must be positive".into());
        }
        (layer, &layer["data"], firstgid, count)
    } else {
        (doc, &doc["tiles"], 0, u32::MAX)
    };
    let w = number(map, "width", 0, u32::MAX)? as usize;
    let h = number(map, "height", 0, u32::MAX)? as usize;
    let layout = Layout::new(w, h, options)?;
    if firstgid > 0
        && (number(doc, "width", w as u32, u32::MAX)? as usize != w
            || number(doc, "height", h as u32, u32::MAX)? as usize != h)
    {
        return Err("Tiled layer dimensions must match the finite map".into());
    }
    let arr = data.as_array().ok_or("expected a flat JSON tile array")?;
    if arr.len() != w * h {
        return Err(format!("tilemap needs {} tile indices", w * h));
    }
    let mut tiles = Vec::with_capacity(w * h);
    for value in arr {
        let tile = value.as_u64().ok_or("tile IDs must be unsigned integers")?;
        if tile >= 0x1000_0000 {
            return Err(
                "Tiled flips and rotations must be baked into CHR before importing a background"
                    .into(),
            );
        }
        if tile == 0 && firstgid > 0 {
            tiles.push(fill);
            continue;
        }
        let index = (tile as u32)
            .checked_sub(firstgid)
            .ok_or("tile ID precedes firstgid")?;
        if index >= tilecount {
            return Err("tile ID exceeds the declared tileset size".into());
        }
        tiles.push(u8::try_from(index + base).map_err(|_| "tile ID exceeds 255 after offset")?);
    }
    let mut palettes = vec![pal; w * h];
    if let Some(ids) = doc.get("palettes") {
        let ids = ids
            .as_array()
            .ok_or("tilemap palettes must be an array of integer IDs")?;
        let cols = w.div_ceil(2);
        if ids.len() == w * h {
            for (p, id) in palettes.iter_mut().zip(ids) {
                *p = num(id, 3, "palette ID")?
            }
        } else if ids.len() == cols * h.div_ceil(2) {
            for y in 0..h {
                for x in 0..w {
                    palettes[y * w + x] = num(&ids[(y / 2) * cols + x / 2], 3, "palette ID")?
                }
            }
        } else {
            return Err("provide a palette ID for each tile or for each 2x2 quadrant".into());
        }
    }
    let mut report = json!({"kind":"tilemap","columns":w,"rows":h,"tile_count":tiles.len(),"max_tile":tiles.iter().max(),"vram_bytes":1024});
    let bytes = layout.write(&tiles, &palettes, fill, files, &mut report)?;
    report["rom_bytes"] = json!(bytes);
    Ok(report)
}

#[derive(Clone, Copy)]
pub(super) struct Sprite {
    pub dx: i32,
    pub dy: i32,
    pub tile: u8,
    pub attr: u8,
}

pub(super) fn write_sprites(
    sprites: &[Sprite],
    options: &Value,
    files: &mut Outputs,
) -> Result<Value> {
    let frame = encode_sprites(sprites, options)?;
    files.insert("meta".into(), frame.meta);
    files.insert("oam".into(), frame.oam);
    Ok(frame.report)
}

pub(super) struct EncodedFrame {
    pub meta: Vec<u8>,
    pub oam: Vec<u8>,
    pub peak: usize,
    pub report: Value,
}

pub(super) fn encode_sprites(sprites: &[Sprite], options: &Value) -> Result<EncodedFrame> {
    if sprites.len() > 64 {
        return Err(format!("{} sprites exceed 64 OAM slots", sprites.len()));
    }
    budget(options, "max_sprites", sprites.len())?;
    let x = number(options, "x", 0, 255)? as i32;
    let y = number(options, "y", 1, 239)? as i32;
    let height = number(options, "sprite_height", 8, 16)? as usize;
    if !matches!(height, 8 | 16) {
        return Err("sprite_height must be 8 or 16".into());
    }
    let mut meta = vec![sprites.len() as u8];
    // Hidden sprites always retain Y=$ff. Other bytes can also be $ff,
    // making the inactive tail one run for a compressed DMA source page.
    let inactive = number(options, "unused_oam_fill", 0, 255)? as u8;
    let mut oam = vec![inactive; 256];
    for slot in oam.as_chunks_mut::<4>().0 {
        slot[0] = 0xff
    }
    let mut scanlines = [0; 240];
    for (i, s) in sprites.iter().enumerate() {
        let sx = x + s.dx;
        let sy = y + s.dy;
        if !(-128..=127).contains(&s.dx) || !(-128..=127).contains(&s.dy) {
            return Err("sprite offsets must fit signed bytes, adjust the anchor".into());
        }
        if !(0..=255).contains(&sx) || !(1..=239).contains(&sy) {
            return Err(format!(
                "sprite {i} lies outside the visible OAM range, adjust x or y"
            ));
        }
        for line in &mut scanlines[sy as usize..(sy as usize + height).min(240)] {
            *line += 1
        }
        meta.extend([s.dx as u8, s.dy as u8, s.tile, s.attr]);
        oam[4 * i..4 * i + 4].copy_from_slice(&[(sy - 1) as u8, s.tile, s.attr, sx as u8]);
    }
    let peak = scanlines.iter().copied().max().unwrap_or_default();
    budget(options, "max_sprites_per_scanline", peak)?;
    let first_overflow = scanlines.iter().position(|&n| n > 8);
    let strict = flag(options, "strict", false)?;
    if let Some(line) = first_overflow
        && strict
    {
        return Err(format!("more than eight sprites on scanline {line}"));
    }
    let report = json!({"sprite_count":sprites.len(),"sprite_height":height,"max_sprites_per_scanline":peak,"first_overflow_scanline":first_overflow,"meta_bytes":meta.len(),"oam_bytes":256,"unused_oam_fill":inactive});
    Ok(EncodedFrame {
        meta,
        oam,
        peak,
        report,
    })
}

pub(super) fn metasprite(doc: &Value, options: &Value, files: &mut Outputs) -> Result<Value> {
    validate_keys(
        options,
        &[
            "x",
            "y",
            "sprite_height",
            "strict",
            "max_sprites",
            "max_sprites_per_scanline",
            "unused_oam_fill",
        ],
    )?;
    let list = doc["sprites"]
        .as_array()
        .ok_or("expected a sprites array")?;
    if list.len() > 64 {
        return Err("metasprite exceeds 64 hardware sprites".into());
    }
    let mut sprites = vec![];
    for s in list {
        let delta = |name: &str| {
            s.get(name)
                .and_then(Value::as_i64)
                .filter(|v| (-128..=127).contains(v))
                .map(|v| v as i32)
                .ok_or_else(|| format!("signed sprite {name} offset required"))
        };
        let attr = number(s, "palette", 0, 3)? as u8
            | ((flag(s, "behind", false)? as u8) << 5)
            | ((flag(s, "flip_x", false)? as u8) << 6)
            | ((flag(s, "flip_y", false)? as u8) << 7);
        sprites.push(Sprite {
            dx: delta("x")?,
            dy: delta("y")?,
            tile: num(&s["tile"], 255, "sprite tile")?,
            attr,
        });
    }
    let mut report = write_sprites(&sprites, options, files)?;
    report["kind"] = json!("metasprite");
    report["rom_bytes"] = report["meta_bytes"].clone();
    report["ram_bytes"] = json!(256);
    Ok(report)
}
