//! Deterministic offline NES asset conversion. All emitted files are derived
//! from the caller's inputs and options. No graphics or audio codecs run in a
//! separate process and no project path is interpreted as a shell command.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

#[cfg(test)]
mod adversarial;
mod audio;
mod graphics;
mod map;
mod mmc3;
mod pages;
pub mod rle;
mod streams;
mod upload;
mod windows;

type Result<T> = std::result::Result<T, String>;
type Outputs = BTreeMap<String, Vec<u8>>;
const MAX_INPUT: usize = 16 * 1024 * 1024;
const MAX_JSON: usize = 4 * 1024 * 1024;

/// A byte limit alone allows a very large DOM of tiny array entries.
/// Count structure before allocating serde_json values. JSON parsing still
/// handles syntax errors and escapes. Quoted punctuation costs no entries.
fn json_document(data: &[u8]) -> Result<Value> {
    if data.len() > MAX_JSON {
        return Err("asset JSON exceeds 4 MiB".into());
    }
    let (mut string, mut escaped) = (false, false);
    let (mut tokens, mut depth) = (0usize, 0usize);
    for &b in data {
        if escaped {
            escaped = false;
            continue;
        }
        if string && b == b'\\' {
            escaped = true;
            continue;
        }
        if b == b'"' {
            string = !string;
            continue;
        }
        if string {
            continue;
        }
        match b {
            b'[' | b'{' => {
                tokens += 1;
                depth += 1;
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            b',' | b':' => tokens += 1,
            _ => continue,
        }
        if tokens > 262144 || depth > 64 {
            return Err("asset JSON exceeds its structure budget".into());
        }
    }
    serde_json::from_slice(data).map_err(|e| format!("invalid asset JSON: {e}"))
}

fn number(v: &Value, key: &str, default: u32, max: u32) -> Result<u32> {
    match v.get(key) {
        None => Ok(default),
        Some(x) => x
            .as_u64()
            .filter(|n| *n <= max as u64)
            .map(|n| n as u32)
            .ok_or_else(|| format!("'{key}' must be an integer in 0..{max}")),
    }
}
fn flag(v: &Value, key: &str, default: bool) -> Result<bool> {
    match v.get(key) {
        None => Ok(default),
        Some(x) => x
            .as_bool()
            .ok_or_else(|| format!("'{key}' must be a boolean")),
    }
}
fn budget(options: &Value, key: &str, used: usize) -> Result<()> {
    let limit = number(options, key, u32::MAX, u32::MAX)? as usize;
    if used > limit {
        return Err(format!("asset needs {used}, exceeding {key} = {limit}"));
    }
    Ok(())
}
fn text<'a>(v: &'a Value, key: &str, default: &'a str) -> Result<&'a str> {
    match v.get(key) {
        None => Ok(default),
        Some(x) => x
            .as_str()
            .ok_or_else(|| format!("'{key}' must be a string")),
    }
}
fn num(v: &Value, limit: u64, what: &str) -> Result<u8> {
    v.as_u64()
        .filter(|n| *n <= limit)
        .map(|n| n as u8)
        .ok_or_else(|| format!("{what} must be in 0..{limit}"))
}
fn validate_keys(v: &Value, allowed: &[&str]) -> Result<()> {
    if v.is_null() {
        return Ok(());
    }
    let fields = v.as_object().ok_or("options must be a JSON object")?;
    for key in fields.keys() {
        if !allowed.contains(&key.as_str())
            && !matches!(
                key.as_str(),
                "compress"
                    | "destination"
                    | "zp"
                    | "prefix"
                    | "decoder"
                    | "max_decoder_bytes"
                    | "max_decoder_cycles"
                    | "max_decoder_stack"
                    | "decoder_policy"
                    | "decoder_address"
                    | "stream_address"
                    | "ram_address"
                    | "max_output_bytes"
                    | "max_packed_bytes"
                    | "streams"
            )
        {
            return Err(format!("unsupported asset option '{key}'"));
        }
    }
    Ok(())
}

// Never truncate existing output paths. Even a regular file can be a hard
// link to the input or to an unrelated file. Replacing the directory entry
// keeps the original inode intact and avoids following dangling symlinks.
struct Staged {
    path: PathBuf,
    destination: PathBuf,
    published: bool,
}

fn link_or_junction(_path: &Path, info: &fs::Metadata) -> bool {
    if info.is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Windows junctions can be reparse points without a symlink
        // attribute. Synced files may also be reparse points, so reject
        // redirection of the leaf without excluding local cloud files.
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            let parent = _path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            return match (
                _path.file_name(),
                parent.canonicalize(),
                _path.canonicalize(),
            ) {
                (Some(name), Ok(parent), Ok(resolved)) => parent.join(name) != resolved,
                _ => true,
            };
        }
    }
    false
}

fn output_directory(dir: &Path) -> Result<()> {
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let info = fs::symlink_metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !info.is_dir() || link_or_junction(dir, &info) {
        return Err(format!(
            "refusing unsafe output directory '{}'",
            dir.display()
        ));
    }
    Ok(())
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_file(&self.path);
        }
    }
}
fn publish(
    input: &Path,
    dir: &Path,
    stem: &str,
    files: Outputs,
    protected: &[&Path],
) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let inputs = std::iter::once(input)
        .chain(protected.iter().copied())
        .map(|path| fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display())))
        .collect::<Result<Vec<_>>>()?;
    fs::create_dir_all(dir).map_err(|e| format!("output directory: {e}"))?;
    output_directory(dir)?;
    let mut targets = vec![];
    for (ext, bytes) in files {
        let target = dir.join(format!("{stem}.{ext}"));
        match fs::symlink_metadata(&target) {
            Ok(info) => {
                if link_or_junction(&target, &info)
                    || !info.is_file()
                    || info.permissions().readonly()
                    || inputs.contains(&fs::canonicalize(&target).map_err(|e| e.to_string())?)
                {
                    return Err(format!("refusing unsafe output '{}'", target.display()));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(format!("{}: {e}", target.display())),
        }
        targets.push((ext == "report.json", target, bytes));
    }
    targets.sort_by_key(|t| t.0);
    let mut jobs = Vec::new();
    for (_, target, bytes) in targets {
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".forge-asset-{}-{serial}.tmp", std::process::id()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| format!("cannot stage '{}': {e}", target.display()))?;
        jobs.push(Staged {
            path,
            destination: target,
            published: false,
        });
        file.write_all(&bytes)
            .map_err(|e| format!("cannot stage asset bytes: {e}"))?;
    }
    // Publish the report only after the payloads. Each rename is independent.
    for job in &mut jobs {
        fs::rename(&job.path, &job.destination)
            .map_err(|e| format!("{}: {e}", job.destination.display()))?;
        job.published = true;
    }
    Ok(())
}

/// Convert one source. The report lists relative file names and no timestamps.
/// All conversion and validation is completed before writing output files.
pub fn run(input: &Path, out_dir: &Path, options: &Value) -> std::result::Result<Value, String> {
    run_protected(input, out_dir, options, &[])
}

/// As run, also preserving secondary input files such as the options JSON.
/// The caller must supply existing files from a stable local tree.
pub fn run_protected(
    input: &Path,
    out_dir: &Path,
    options: &Value,
    protected: &[&Path],
) -> std::result::Result<Value, String> {
    let (stem, report, files) = prepare(input, options)?;
    publish(input, out_dir, stem, files, protected)?;
    Ok(report)
}

/// Rebuild the supplied asset in memory and compare every expected output
/// byte, including the report. Never create, stage or replace files. Other
/// assets may coexist in the directory. Stored JSON never determines what
/// paths to open. As with publication, use a stable local directory tree.
pub fn verify(input: &Path, out_dir: &Path, options: &Value) -> std::result::Result<Value, String> {
    let (stem, mut report, files) = prepare(input, options)?;
    output_directory(out_dir)?;
    let mut buffer = [0u8; 8192];
    for (extension, expected) in files {
        let path = out_dir.join(format!("{stem}.{extension}"));
        let problem = |e: std::io::Error| format!("cannot verify '{}': {e}", path.display());
        let meta = fs::symlink_metadata(&path).map_err(problem)?;
        if !meta.is_file() || link_or_junction(&path, &meta) {
            return Err(format!("refusing unsafe output '{}'", path.display()));
        }
        if meta.len() != expected.len() as u64 {
            return Err(format!(
                "asset size mismatch '{}' expected {} bytes, found {}",
                path.display(),
                expected.len(),
                meta.len()
            ));
        }
        let mut file = fs::File::open(&path).map_err(problem)?;
        let mut offset = 0;
        for chunk in expected.chunks(buffer.len()) {
            let actual = &mut buffer[..chunk.len()];
            file.read_exact(actual).map_err(problem)?;
            if chunk != actual {
                let at = chunk
                    .iter()
                    .zip(actual)
                    .position(|(a, b)| *a != *b)
                    .unwrap_or(0);
                return Err(format!(
                    "asset byte mismatch '{}' at offset {}",
                    path.display(),
                    offset + at
                ));
            }
            offset += chunk.len();
        }
        if file.read(&mut buffer[..1]).map_err(problem)? != 0 {
            return Err(format!(
                "asset grew during verification '{}'",
                path.display()
            ));
        }
    }
    // The published report remains byte-for-byte reproducible. This marker
    // is only part of the response to the explicit verification request.
    report["verified"] = json!(true);
    Ok(report)
}

fn prepare<'a>(input: &'a Path, options: &Value) -> Result<(&'a str, Value, Outputs)> {
    let metadata = input.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("asset source must be a regular file".into());
    }
    if metadata.len() > MAX_INPUT as u64 {
        return Err("asset source exceeds 16 MiB".into());
    }
    let mut data = vec![];
    fs::File::open(input)
        .map_err(|e| e.to_string())?
        .take(MAX_INPUT as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() > MAX_INPUT {
        return Err("asset source exceeds 16 MiB".into());
    }
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("asset needs a UTF-8 file stem")?;
    if stem.contains([':', '"', '\\', '/']) || stem.chars().any(char::is_control) {
        return Err("unsafe asset filename".into());
    }
    let mut default_prefix: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if !default_prefix.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        default_prefix.insert(0, '_')
    }
    let prefix = text(options, "prefix", &default_prefix)?;
    if prefix.is_empty()
        || prefix.len() > 120
        || prefix.starts_with(|c: char| c.is_ascii_digit())
        || !prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err("prefix must be a valid ASCII symbol of at most 120 bytes".into());
    }
    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let (report, files) = convert(&ext, &data, options, stem, prefix)?;
    Ok((stem, report, files))
}

fn convert(
    ext: &str,
    data: &[u8],
    options: &Value,
    stem: &str,
    prefix: &str,
) -> Result<(Value, Outputs)> {
    let mut files = Outputs::new();
    rle::validate_options(options)?;
    let direct = options.get("mmc3_rom").is_some();
    let paged = options.get("mmc3_pages").is_some();
    let mut report = if direct {
        if ext != "chr" {
            return Err("mmc3_rom requires a .chr file of complete 8 KiB views".into());
        }
        windows::generate(data, options, stem, prefix, &mut files)?
    } else if paged {
        if ext != "chr" {
            return Err("mmc3_pages requires a .chr file of whole 1 KiB pages".into());
        }
        pages::generate(data, options, stem, prefix, &mut files)?
    } else {
        match ext {
            "png" => graphics::png(data, options, &mut files)?,
            "wav" => audio::wav(data, options, prefix, &mut files)?,
            "csv" => map::csv(data, options, &mut files)?,
            "json" | "tmj" => {
                let doc = json_document(data)?;
                match text(&doc, "kind", "tilemap")? {
                    "tilemap" => map::tilemap(&doc, options, &mut files)?,
                    "metasprite" => map::metasprite(&doc, options, &mut files)?,
                    "effect" => audio::effect(&doc, options, stem, prefix, &mut files)?,
                    kind => return Err(format!("unknown asset kind '{kind}'")),
                }
            }
            "bin" | "chr" | "nam" | "dat" | "raw" | "pal" | "atr" | "oam" => {
                validate_keys(options, &[])?;
                json!({"kind":"binary"})
            }
            _ => {
                return Err(concat!(
                    "supported extensions: png, wav, json, tmj, csv, bin, ",
                    "chr, nam, atr, oam, pal, dat, raw"
                )
                .into());
            }
        }
    };
    let binary = report["kind"] == "binary";
    if options.get("max_upload_cycles").is_some() {
        upload::generate(options, prefix, &mut report, &mut files)?;
    }
    let by_stream = options.get("streams").is_some();
    let compress = flag(options, "compress", binary || by_stream)?;
    if by_stream && (!compress || binary) {
        return Err("streams selects compressed outputs of a converted asset and cannot be used on binary input or with compress=false".into());
    }
    if binary && !compress {
        return Err("binary input requires compression".into());
    }
    if !paged && !direct && !compress && options.get("max_packed_bytes").is_some() {
        return Err("max_packed_bytes requires compression".into());
    }
    if compress {
        let compressed = if binary {
            vec![rle::encode_asset(data, "", prefix, options, &mut files)?]
        } else {
            streams::encode(&mut files, prefix, options)?
        };
        report["compression_layout"] = json!(if by_stream {
            "joint_prg"
        } else {
            "independent"
        });
        let packed = files
            .iter()
            .filter(|(k, _)| k.as_str() == "rle" || k.ends_with(".rle"))
            .map(|(_, bytes)| bytes.len())
            .sum::<usize>();
        budget(options, "max_packed_bytes", packed)?;
        report["packed_bytes"] = json!(packed);
        report["compression"] = json!(compressed);
    }
    let mut list = vec![];
    for (ext, bytes) in &files {
        list.push(json!({"file":format!("{stem}.{ext}"),"bytes":bytes.len()}));
    }
    report["version"] = json!(1);
    report["source_bytes"] = json!(data.len());
    report["files"] = json!(list);
    let payload = files.values().map(Vec::len).sum::<usize>();
    report["payload_bytes"] = json!(payload);
    let mut summary = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?;
    summary.push(b'\n');
    budget(options, "max_output_bytes", payload + summary.len())?;
    files.insert("report.json".into(), summary);
    Ok((report, files))
}
