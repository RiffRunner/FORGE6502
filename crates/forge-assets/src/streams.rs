//! Select and place several compressed binary outputs of one conversion.
//! The original compress=true mode measures outputs independently. A streams
//! object requests a joint PRG layout, with shared call-site budgets.
use super::*;

fn payload(key: &str) -> bool {
    matches!(
        key,
        "chr" | "nam" | "map" | "atr" | "ids" | "pal" | "oam" | "meta" | "idx" | "sfx" | "dmc"
    )
}

const LOCAL: &[&str] = &[
    "destination",
    "zp",
    "decoder",
    "decoder_policy",
    "decoder_address",
    "stream_address",
    "ram_address",
];
const GLOBAL: &[&str] = &[
    "max_decoder_bytes",
    "max_decoder_cycles",
    "max_decoder_stack",
];

fn settings(base: &Value, local: &Value) -> Result<Value> {
    let fields = local
        .as_object()
        .ok_or("each stream placement must be a JSON object")?;
    if let Some(key) = fields.keys().find(|k| !LOCAL.contains(&k.as_str())) {
        return Err(format!(
            "unsupported stream setting '{key}'. Decoder limits belong to the whole conversion"
        ));
    }
    rle::validate_options(local)?;
    // Copy validated scalar options only, excluding arbitrary nested input.
    let mut output = json!({});
    for &key in LOCAL.iter().chain(GLOBAL) {
        if key == "ram_address" && local.get(key).is_none() && local["destination"] == "ppu" {
            continue;
        }
        if let Some(value) = local.get(key).or_else(|| base.get(key)) {
            output[key] = value.clone();
        }
    }
    Ok(output)
}

fn check_layout(reports: &[Value]) -> Result<()> {
    let mut ranges = Vec::new();
    for report in reports {
        let name = report["extension"].as_str().ok_or("missing stream name")?;
        let index = |v: &Value| v.as_u64().ok_or("missing stream measurement");
        let code = index(&report["measurement"]["jsr"])?;
        let source = index(&report["measurement"]["source"])?;
        let code_bytes = index(&report["decoder_bytes"])?;
        let packed = index(&report["packed_bytes"])?;
        ranges.push((code, code + 4 + code_bytes, name, "call and decoder"));
        ranges.push((source, source + packed, name, "packed data"));
    }
    ranges.sort_unstable();
    for pair in ranges.windows(2) {
        let (_, end, a, ak) = pair[0];
        let (start, _, b, bk) = pair[1];
        if start < end {
            return Err(format!(
                "overlapping streams in PRG at ${start:04X}. {a} {ak} overlaps {b} {bk}. Choose distinct decoder_address and stream_address values"
            ));
        }
    }
    Ok(())
}

pub(super) fn encode(files: &mut Outputs, prefix: &str, options: &Value) -> Result<Vec<Value>> {
    let mut reports = Vec::new();
    // Expose page-sized slices without copying the raw .nam or publishing
    // duplicate outputs. Each decoder starts with an explicit new PPUADDR.
    let paged = options.get("scroll").is_some();
    let mut sources = BTreeMap::new();
    for (ext, data) in files.iter().filter(|(k, v)| payload(k) && !v.is_empty()) {
        if paged && matches!(ext.as_str(), "nam" | "atr") {
            let size = if ext == "nam" { 1024 } else { 64 };
            for (i, page) in data.chunks_exact(size).enumerate() {
                sources.insert(format!("{ext}{i:02}"), page);
            }
        } else {
            sources.insert(ext.clone(), data.as_slice());
        }
    }
    let mut outputs = Outputs::new();
    if let Some(request) = options.get("streams") {
        let selected = request
            .as_object()
            .filter(|m| !m.is_empty() && m.len() <= sources.len())
            .ok_or("streams must be a nonempty object selecting available binary outputs")?;
        let mut keys: Vec<_> = selected.keys().collect();
        keys.sort_unstable();
        for ext in keys {
            if paged && matches!(ext.as_str(), "nam" | "atr") {
                return Err(format!(
                    "scrolling imports require a page number, such as {ext}00"
                ));
            }
            let raw = sources.get(ext).ok_or_else(|| {
                format!("stream '{ext}' is not an available nonempty binary output")
            })?;
            let setting = settings(options, &selected[ext])?;
            reports.push(
                rle::encode_asset(
                    raw,
                    &format!("{ext}."),
                    &format!("{prefix}_{ext}"),
                    &setting,
                    &mut outputs,
                )
                .map_err(|e| format!("stream '{ext}': {e}"))?,
            );
        }
        check_layout(&reports)?;
    } else {
        for (key, raw) in sources {
            if matches!(key.as_str(), "chr" | "oam" | "meta" | "idx" | "sfx" | "dmc")
                || key.starts_with("nam")
            {
                reports.push(rle::encode_asset(
                    raw,
                    &format!("{key}."),
                    &format!("{prefix}_{key}"),
                    options,
                    &mut outputs,
                )?)
            }
        }
    }
    files.extend(outputs);
    Ok(reports)
}
