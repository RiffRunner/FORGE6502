//! Optional self-contained HTML view of the same measured data as the
//! JSON/CSV exports. Never reopen an output or execute a template from disk.
use super::*;
use serde::{Serialize, Serializer, ser::SerializeSeq};

const LIMIT: usize = 48 << 20;
const TOO_LARGE: &str =
    "E8004 HTML exceeds 48 MiB. Measure fewer frames or offsets, or omit --nmi-costs";
const PAGE: &str = include_str!("report.html");

pub(crate) fn validate(args: &Args) -> R<()> {
    if let Some(path) = args.val("html") {
        if !matches!(args.cmd.as_str(), "cart" | "compare" | "profile")
            || args.has("collect-branches")
        {
            return Err("E8004 --html requires cart, compare or a timing profile".into());
        }
        if !Path::new(path)
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("html") || s.eq_ignore_ascii_case("htm"))
        {
            return Err("E8004 use --html with a .html or .htm destination".into());
        }
    }
    Ok(())
}

// A header followed by row arrays. Retain no copies of the large source
// attribution tables and do not include absolute paths or raw RAM snapshots.
struct Table<'a>(&'a Value, &'static [&'static str]);

impl Serialize for Table<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let rows = self.0.as_array().map(Vec::as_slice).unwrap_or_default();
        let mut out = s.serialize_seq(Some(rows.len() + 1))?;
        out.serialize_element(self.1)?;
        let mut fields = Vec::with_capacity(self.1.len());
        for row in rows {
            fields.clear();
            fields.extend(self.1.iter().map(|&key| &row[key]));
            out.serialize_element(&fields)?;
        }
        out.end()
    }
}

#[derive(Serialize)]
pub(crate) struct Side<'a> {
    name: String,
    sample_count: usize,
    config: BTreeMap<&'static str, &'a Value>,
    ticks: Table<'a>,
    events: Table<'a>,
    frames: Table<'a>,
    functions: Table<'a>,
    sources: Vec<(&'a str, &'a Value)>,
}

pub(crate) fn side<'a>(path: &Path, p: &'a Value) -> Side<'a> {
    let config = [
        "rom_crc32",
        "region",
        "phase",
        "phase_period",
        "startup_origin",
        "nmi_polling",
        "ppu_warmup",
        "pad_wiring",
        "pal_oam",
        "mmc3_revision",
        "instructions",
        "total_cycles",
        "min_sp",
        "nmi",
        "pal_oam_dma",
        "pal_oam_cpu",
        "oam_transfers",
        "oam_dma_cycles",
        "interrupt_cycles",
    ]
    .into_iter()
    .filter_map(|k| p.get(k).map(|v| (k, v)))
    .collect();
    Side {
        name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        sample_count: p["sample_addresses"].as_array().map_or(0, Vec::len),
        config,
        ticks: Table(
            &p["ticks"],
            &[
                "frame",
                "start",
                "resume",
                "wait_cycles",
                "wait_nmi_cycles",
                "foreground",
                "nmi_count",
                "wait_nmi_count",
                "active_nmi_count",
                "pad",
                "frame_crc32",
                "frame_sample",
                "oam_crc32",
            ],
        ),
        events: Table(
            &p["nmis"],
            &[
                "frame",
                "pc",
                "start",
                "cycles",
                "exclusive_cycles",
                "depth",
                "scanline",
                "dot",
                "end_scanline",
                "end_dot",
                "overrun",
                "rendering",
                "oam_transfers",
                "oam_dma_cycles",
                "oam_dmc_reads",
                "ppu_writes",
                "last_ppu_cycle",
                "last_ppu_scanline",
                "last_ppu_dot",
                "ppu_overrun",
                "pal_oam_dma",
                "pal_oam_cpu",
                "instructions",
                "vector_cycles",
                "line_costs",
            ],
        ),
        frames: Table(
            &p["frames"],
            &[
                "frame",
                "start",
                "cycles",
                "instructions",
                "nmi_cycles",
                "irq_count",
                "min_sp",
                "pad",
            ],
        ),
        functions: Table(&p["functions"], &["function", "cycles", "instructions"]),
        sources: p["nmi_sources"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| {
                let path = row[0].as_str().unwrap_or_default();
                (path.rsplit(['/', '\\']).next().unwrap_or_default(), &row[1])
            })
            .collect(),
    }
}

#[derive(Serialize)]
struct Panel<'a> {
    sides: &'a [Side<'a>],
    // Segment names can contain arbitrary user text.
    segments: Table<'a>,
    transitions: &'a Value,
    differences: &'a [Value],
    bus: &'a Value,
    bus_differences: &'a [Value],
}

pub(crate) struct Capture(Vec<u8>);

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) > LIMIT {
            return Err(std::io::Error::other(TOO_LARGE));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn capture(
    args: &Args,
    reference: &Path,
    candidate: &Path,
    sides: [&Value; 2],
    summary: &Value,
    differences: &[Value],
    bus_differences: &[Value],
) -> R<Option<Capture>> {
    if !args.has("html") {
        return Ok(None);
    }
    let mut data = Capture(vec![]);
    serde_json::to_writer(
        &mut data,
        &Panel {
            sides: &[side(reference, sides[0]), side(candidate, sides[1])],
            segments: Table(&summary["segments"], &["name", "start", "count"]),
            transitions: &summary["excluded_foreground_ticks"],
            differences,
            bus: &summary["bus"],
            bus_differences,
        },
    )?;
    Ok(Some(data))
}

pub(crate) fn profile(file: &Path, source: &Path, data: &Value) -> R<()> {
    let mut buf = Capture(vec![]);
    serde_json::to_writer(
        &mut buf,
        &Panel {
            sides: &[side(source, data)],
            segments: Table(&Value::Null, &[]),
            transitions: &Value::Null,
            differences: &[],
            bus: &Value::Null,
            bus_differences: &[],
        },
    )?;
    let mut page = Page::default();
    page.add(Some(buf))?;
    page.save(file)
}

#[derive(Default)]
pub(crate) struct Page(Vec<u8>);
impl Page {
    // Called in phase order. Cap the entire report, even with parallel workers.
    pub fn add(&mut self, item: Option<Capture>) -> R<()> {
        let Some(Capture(mut data)) = item else {
            return Ok(());
        };
        if self.0.len().saturating_add(data.len()) + PAGE.len() + 2 > LIMIT {
            return Err(TOO_LARGE.into());
        }
        if !self.0.is_empty() {
            self.0.push(b',');
        }
        // The JSON data block is a raw-text element. No input byte may
        // start a closing tag or a script comment, including mixed case.
        if data.contains(&b'<') {
            let mut start = 0;
            for (i, b) in data.iter().enumerate() {
                if *b == b'<' {
                    if self.0.len() + i - start + 6 > LIMIT {
                        return Err(TOO_LARGE.into());
                    }
                    self.0.extend_from_slice(&data[start..i]);
                    self.0.extend_from_slice(br"\u003c");
                    start = i + 1;
                }
            }
            if self.0.len() + data.len() - start > LIMIT {
                return Err(TOO_LARGE.into());
            }
            self.0.extend_from_slice(&data[start..]);
        } else {
            self.0.append(&mut data);
        }
        Ok(())
    }

    pub fn save(self, path: &Path) -> R<()> {
        if self.0.is_empty() {
            return Err("E8004 missing HTML timing data".into());
        }
        let (start, end) = PAGE
            .split_once("@@PANELS@@")
            .expect("embedded timing template");
        if start.len() + end.len() + self.0.len() > LIMIT {
            return Err(TOO_LARGE.into());
        }
        let mut contents = Vec::with_capacity(PAGE.len() + self.0.len());
        contents.extend_from_slice(start.as_bytes());
        contents.extend(self.0);
        contents.extend_from_slice(end.as_bytes());
        output::write(path, &contents)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_data_cannot_terminate_the_element_and_drops_host_paths() {
        let report = json!({"nmi_sources":[null,["C:\\private\\lib/example.ax", 91]],
            "nmis":[{"cycles":11,"line_costs":[[1,1,4,0]]}],
            "ticks":[{"frame":3,"memory":[1,2,3]}]});
        let evil = "</ScRiPt><script>throw 42</script><!--";
        let sample = json!({"segments":[{"name":evil,"start":1,"count":1}]});
        let mut args = Args::default();
        args.flags.insert("html".to_owned(), "test.html".to_owned());
        let f = Path::new("name.ax");
        let mut page = Page::default();
        for _ in 0..2 {
            page.add(capture(&args, f, f, [&report, &report], &sample, &[], &[]).unwrap())
                .unwrap();
        }
        let input = String::from_utf8(page.0).unwrap();
        assert!(!input.contains(['<']) && !input.contains("private") && !input.contains("memory"));
        let decoded: Value = serde_json::from_str(&format!("[{input}]")).unwrap();
        assert_eq!(decoded[0]["segments"][1][0], evil);
        assert_eq!(
            decoded[1]["sides"][0]["sources"][1],
            json!(["example.ax", 91])
        );
        assert_eq!(PAGE.matches("@@PANELS@@").count(), 1);
    }
}
