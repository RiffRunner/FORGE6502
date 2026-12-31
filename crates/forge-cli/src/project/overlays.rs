//! In-memory AXIOM includes. Native assembler, incbin, manifests and CHR
//! inputs always use the strict disk loader, even with an overlay present.
use super::*;
use std::sync::Arc;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Buffer {
    relative: String,
    body: Arc<str>,
}

#[derive(Clone, Default, Debug, Eq, PartialEq)]
pub struct Overlays(BTreeMap<PathBuf, Buffer>);

fn identity(path: &Path) -> std::io::Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            Ok(parent.canonicalize()?.join(path.file_name().ok_or(error)?))
        }
        Err(err) => Err(err),
    }
}

impl Overlays {
    /// The dependency is always resolved with the same project-root rule as a
    /// real include. A virtual file cannot create a directory or replace std.
    pub fn resolve(entry: &Path, relative: &str) -> R<PathBuf> {
        if entry.extension().is_none_or(|s| s != "ax")
            || Path::new(relative).extension().is_none_or(|s| s != "ax")
            || embedded(relative).is_some()
        {
            return Err(
                "E9004 expected a local .ax include, built-in modules are read-only".into(),
            );
        }
        let name = entry.to_str().ok_or("invalid AXIOM path")?;
        let logical = forge_asm::overlay_path(name, name, relative)
            .map_err(|e| format!("E9004 {relative}: {e}"))?;
        let key = identity(&logical)?;
        if key == identity(entry)? {
            return Err("E9004 use source or edits for the project entry".into());
        }
        Ok(key)
    }
    pub fn get(&self, path: &Path) -> Option<&str> {
        if self.0.is_empty() {
            return None;
        }
        Some(self.0.get(&identity(path).ok()?)?.body.as_ref())
    }
    pub fn include(
        &self,
        entry: &str,
        current: &str,
        relative: &str,
    ) -> Result<(PathBuf, Option<Arc<str>>), String> {
        if !self.0.is_empty() && Path::new(relative).extension().is_some_and(|s| s == "ax") {
            let path = forge_asm::overlay_path(entry, current, relative)?;
            let key = identity(&path).map_err(|e| e.to_string())?;
            if let Some(buffer) = self.0.get(&key) {
                return Ok((path, Some(buffer.body.clone())));
            }
        }
        Ok((forge_asm::include_path(entry, current, relative)?, None))
    }
    pub fn buffers(&self) -> impl Iterator<Item = (&Path, &str, &str)> {
        self.0
            .iter()
            .map(|(k, v)| (k.as_path(), v.relative.as_str(), v.body.as_ref()))
    }
    pub fn set(&mut self, key: PathBuf, relative: &str, text: Option<String>) {
        if let Some(text) = text {
            self.0.insert(
                key,
                Buffer {
                    relative: relative.to_string(),
                    body: text.into(),
                },
            );
        } else {
            self.0.remove(&key);
        }
    }
    pub fn check_limit(&self) -> R<()> {
        if self.0.len() > 128 || self.0.values().map(|v| v.body.len()).sum::<usize>() > 4 << 20 {
            return Err("E9004 limit is 128 include buffers and 4 MiB of included text".into());
        }
        Ok(())
    }
    pub fn validate(&self, entry: &Path) -> R<()> {
        for (key, buffer) in &self.0 {
            if Self::resolve(entry, &buffer.relative)? != *key {
                return Err(format!(
                    "E9004 {} changed target, reopen the project",
                    buffer.relative
                )
                .into());
            }
        }
        Ok(())
    }
}
