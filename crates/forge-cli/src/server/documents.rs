//! Transactional UTF-8 edits to AXIOM includes. A request builds a fresh
//! candidate map (text shared by Arc) and commits it only after linking.
use super::*;
use project::Overlays;
use std::collections::BTreeSet;

/// UTF-8 byte edits need physical offsets, including the original line
/// ending. Preserve the slim array of strings for existing callers.
pub(super) fn lines(request: &Value, src: &str) -> R<Value> {
    let exact = match request.get("exact") {
        None => false,
        Some(v) => v.as_bool().ok_or("expected a boolean for exact")?,
    };
    let offset = count(request, "offset", 0, usize::MAX)?;
    let limit = count(request, "limit", 32, 2048)?;
    let mut total = 0;
    let mut items = Vec::new();
    let mut end = 0;
    for raw in src.split_inclusive('\n') {
        let start = end;
        end += raw.len();
        if total >= offset && items.len() < limit {
            items.push(if exact {
                json!({"line":total+1,"text":raw,"start":start,"end":end})
            } else {
                let text = raw
                    .strip_suffix('\n')
                    .map_or(raw, |t| t.strip_suffix('\r').unwrap_or(t));
                json!(text)
            });
        }
        total += 1;
    }
    Ok(json!({"total":total,"offset":offset,"items":items}))
}

pub(super) fn prepare(
    old: Option<&Cache>,
    entry: &Path,
    method: &str,
    request: &Value,
) -> R<Overlays> {
    let mut documents = old.map(|cache| cache.documents.clone()).unwrap_or_default();
    if let Some(updates) = request.get("documents") {
        if !matches!(method, "check" | "edit") {
            return Err("E9004 use check or edit to change include buffers".into());
        }
        let rows = updates
            .as_array()
            .ok_or("E9004 documents requires an array")?;
        if rows.is_empty() || rows.len() > 128 {
            return Err("E9004 expected 1 through 128 included documents".into());
        }
        let mut seen = BTreeSet::new();
        for doc in rows {
            let name = field(doc, "path")?;
            let key = Overlays::resolve(entry, name)?;
            if !seen.insert(key.clone()) {
                return Err(format!("E9004 duplicate include buffer {name}").into());
            }
            let text = match (doc.get("source"), doc.get("edits")) {
                (Some(source), None) if source.is_string() || source.is_null() => {
                    if method == "edit" || doc.get("revision").is_some() {
                        let prior = if let Some(body) = documents.get(&key) {
                            Some(revision(body))
                        } else if key.try_exists()? {
                            Some(revision(&read(&key)?))
                        } else {
                            None
                        };
                        if doc.get("revision") != Some(&json!(prior)) {
                            return Err(format!(
                                "E9002 {name} revision changed, request source again"
                            )
                            .into());
                        }
                    }
                    source.as_str().map(str::to_owned)
                }
                (None, Some(_)) if method == "edit" => {
                    let disk;
                    let base = if let Some(body) = documents.get(&key) {
                        body
                    } else {
                        disk = read(&key)?;
                        &disk
                    };
                    Some(apply_edits(base, doc).map_err(|e| format!("{e} ({name})"))?)
                }
                _ => return Err(
                    "E9004 expected source text, null, or a revision and edits on an edit request"
                        .into(),
                ),
            };
            documents.set(key, name, text);
            documents.check_limit()?;
        }
    }
    documents.validate(entry)?;
    Ok(documents)
}

pub(super) fn body(entry: &Path, doc: &str, buffers: &Overlays) -> R<String> {
    if let Some(source) = project::embedded(doc) {
        return Ok(source.to_owned());
    }
    let key = Overlays::resolve(entry, doc)?;
    match buffers.get(&key) {
        Some(body) => Ok(body.to_owned()),
        None => read(&key),
    }
}

fn describe(name: &str, origin: &str, body: &str, included: bool) -> Value {
    json!({"path":name,"revision":revision(body),"bytes":body.len(),"origin":origin,"included":included})
}

pub(super) fn list(cache: &Cache, request: &Value) -> R<Value> {
    let entry = &cache.path;
    let base = entry.parent().unwrap_or(Path::new("."));
    let mut rows = vec![describe(
        &entry.to_string_lossy(),
        if cache.virtual_source {
            "entry_buffer"
        } else {
            "entry"
        },
        &cache.text,
        true,
    )];
    let mut deps = BTreeMap::new();
    let mut used = BTreeSet::new();
    for path in &cache.build.unit.object.dependencies {
        if let Some(source) = project::embedded(path) {
            deps.insert(path.clone(), describe(path, "embedded", source, true));
            continue;
        }
        let p = Path::new(path);
        if p.extension().is_none_or(|ext| ext != "ax") {
            continue;
        }
        if cache.documents.get(p).is_some() {
            used.insert(Overlays::resolve(
                entry,
                &p.strip_prefix(base).unwrap_or(p).to_string_lossy(),
            )?);
            continue;
        }
        let name = p
            .strip_prefix(base)
            .unwrap_or(p)
            .to_string_lossy()
            .into_owned();
        let text = read(p)?;
        deps.insert(name.clone(), describe(&name, "include", &text, true));
    }
    for (key, name, body) in cache.documents.buffers() {
        deps.insert(
            name.to_string(),
            describe(name, "buffer", body, used.contains(key)),
        );
    }
    rows.extend(deps.into_values());
    page(request, rows)
}
