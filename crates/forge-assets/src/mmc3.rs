//! Shared project constraints for direct and PRG-backed MMC3 assets.
use super::*;

pub(super) fn keys(kind: &str, o: &Value, allowed: &[&str]) -> Result<()> {
    for k in o
        .as_object()
        .ok_or_else(|| format!("{kind} needs a JSON object"))?
        .keys()
    {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("unsupported option '{k}' for {kind}"));
        }
    }
    Ok(())
}

pub(super) fn prg(spec: &Value) -> Result<usize> {
    let kib = number(spec, "prg_kib", 512, 512)? as usize;
    if !kib.is_power_of_two() || kib < 32 {
        return Err("prg_kib must be 32, 64, 128, 256 or 512".into());
    }
    Ok(kib)
}

pub(super) fn base(spec: &Value, stem: &str) -> Result<String> {
    let path = text(spec, "path", "")?;
    let safe = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    if !safe(stem)
        || !path.is_empty() && !path.split('/').all(safe)
        || path.len() + stem.len() > 190
    {
        return Err("use a short relative folder and stem with ASCII letters, numbers, underscores, dots and hyphens".into());
    }
    let base = if path.is_empty() {
        stem.to_owned()
    } else {
        format!("{path}/{stem}")
    };
    Ok(base)
}
