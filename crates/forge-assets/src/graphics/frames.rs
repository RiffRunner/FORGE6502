//! Sprite sheets are split *after* palette negotiation and pattern reuse.
//! Frames share CHR and can all be displayed without switching pattern tables.
use super::*;
#[cfg(test)]
mod tests;

pub(super) struct Sheet {
    width: usize,
    height: usize,
    columns: usize,
    animated: bool,
    frames: Vec<Vec<Sprite>>,
}

impl Sheet {
    pub fn new(pic: &Picture, unit: usize, sprite: bool, options: &Value) -> Result<Self> {
        let animated = ["frame_width", "frame_height", "max_frames"]
            .iter()
            .any(|key| options.get(key).is_some());
        let (width, height) = if animated {
            if !sprite {
                return Err("frame_width, frame_height and max_frames require sprite mode".into());
            }
            let w = number(options, "frame_width", 0, 512)? as usize;
            let h = number(options, "frame_height", 0, 512)? as usize;
            if w == 0
                || h == 0
                || !w.is_multiple_of(8)
                || !h.is_multiple_of(unit)
                || !pic.w.is_multiple_of(w)
                || !pic.h.is_multiple_of(h)
            {
                return Err(format!(
                    "frame_width and frame_height must divide the sheet into whole 8x{unit} sprite cells"
                ));
            }
            (w, h)
        } else {
            (pic.w, pic.h)
        };
        let columns = pic.w / width;
        let count = columns * (pic.h / height);
        if count > 256 {
            return Err("sprite sheet exceeds the 256-frame limit".into());
        }
        budget(options, "max_frames", count)?;
        Ok(Self {
            width,
            height,
            columns,
            animated,
            frames: vec![Vec::new(); count],
        })
    }

    pub fn push(&mut self, x: usize, y: usize, mut part: Sprite) {
        let col = x / self.width;
        let row = y / self.height;
        part.dx -= (col * self.width) as i32;
        part.dy -= (row * self.height) as i32;
        self.frames[row * self.columns + col].push(part);
    }

    pub fn write(self, options: &Value, files: &mut Outputs, report: &mut Value) -> Result<usize> {
        if !self.animated {
            let frame = &self.frames[0];
            report["sprites"] = map::write_sprites(frame, options, files)?;
            return Ok(1 + frame.len() * 4);
        }
        let mut index = Vec::with_capacity((self.frames.len() + 1) * 2);
        let mut meta = Vec::new();
        let mut oam = Vec::with_capacity(self.frames.len() * 256);
        let mut peak = 0;
        let mut rows = Vec::with_capacity(self.frames.len());
        // Offsets are relative to the start of .meta. The final offset
        // makes every frame length a subtraction, including the last one.
        index.extend(0u16.to_le_bytes());
        for (id, parts) in self.frames.iter().enumerate() {
            let mut frame = map::encode_sprites(parts, options)
                .map_err(|e| format!("sprite frame {id}: {e}"))?;
            peak = peak.max(frame.peak);
            frame.report["frame"] = json!(id);
            frame.report["meta_offset"] = json!(meta.len());
            frame.report["oam_offset"] = json!(oam.len());
            rows.push(frame.report);
            meta.extend(frame.meta);
            oam.extend(frame.oam);
            let end =
                u16::try_from(meta.len()).map_err(|_| "sprite sheet offsets exceed 16 bits")?;
            index.extend(end.to_le_bytes());
        }
        report["sprites"] = json!({
            "frame_width":self.width, "frame_height":self.height, "columns":self.columns,
            "rows":rows.len()/self.columns, "frame_count":rows.len(), "frames":rows,
            "max_sprites_per_scanline":peak,
            "max_sprite_count":self.frames.iter().map(Vec::len).max(),
            "meta_bytes":meta.len(),"index_bytes":index.len(),"oam_bytes":oam.len(),
        });
        let size = meta.len() + index.len();
        files.insert("idx".into(), index);
        files.insert("meta".into(), meta);
        files.insert("oam".into(), oam);
        Ok(size)
    }
}
