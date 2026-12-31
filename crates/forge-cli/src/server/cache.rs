//! Revalidate the same project boundary and exact bytes on every warm build.
//! As with the cold loader, the project must be quiescent during a request.
use super::*;
use forge_asm::DependencyTarget;

pub(super) struct Inputs {
    entry: Option<PathBuf>,
    files: Vec<Input>,
}

struct Input {
    logical: PathBuf,
    kind: Kind,
    target: Option<DependencyTarget>,
    bytes: Vec<u8>,
}

enum Kind {
    Include { overlay: bool },
    Manifest,
    Profile,
}

// Optional inputs distinguish an absent file from broken links and errors.
fn optional_target(path: &Path) -> R<Option<PathBuf>> {
    match path.canonicalize() {
        Ok(real) => Ok(Some(real)),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && path
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

impl Kind {
    fn resolve(&self, entry: &Path, path: &Path) -> R<Option<DependencyTarget>> {
        match self {
            Kind::Include { overlay } => Ok(Some(forge_asm::dependency_path(
                entry.to_str().ok_or("invalid entry path")?,
                path.to_str().ok_or("invalid dependency path")?,
                *overlay,
            )?)),
            Kind::Manifest => Ok(optional_target(path)?.map(DependencyTarget::File)),
            Kind::Profile => Ok(Some(DependencyTarget::File(path.canonicalize()?))),
        }
    }
}

impl Inputs {
    /// A successful build with uncacheable inputs remains available for edits.
    /// Do not turn optional snapshot failures into failed builds.
    pub(super) fn capture(
        entry: &Path,
        args: &Args,
        documents: &project::Overlays,
        b: &Build,
    ) -> R<Self> {
        let mut files = Vec::new();
        // One native source tree, expanded AXIOM, profile and manifest.
        let mut remaining = 48 << 20;
        let mut record = |path: PathBuf, kind: Kind| -> R<bool> {
            let target = kind.resolve(entry, &path)?;
            let bytes = if let Some(DependencyTarget::File(real)) = &target {
                let limit = if matches!(kind, Kind::Manifest) {
                    1 << 20
                } else {
                    16 << 20
                };
                let bytes = read_bounded(real, limit.min(remaining))?;
                remaining -= bytes.len();
                bytes
            } else {
                Vec::new()
            };
            let present = target.is_some();
            files.push(Input {
                logical: path,
                kind,
                target,
                bytes,
            });
            Ok(present)
        };
        let dir = entry.parent().unwrap_or(Path::new("."));
        if !record(dir.join("Forge.toml"), Kind::Manifest)?
            && dir.ends_with("src")
            && let Some(parent) = dir.parent()
        {
            record(parent.join("Forge.toml"), Kind::Manifest)?;
        }
        // A profile may be outside the game. If its spelling can double as
        // a local include, check the stricter include rule too.
        let base = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        for name in &b.unit.object.dependencies {
            let logical = Path::new(name);
            let local = logical.starts_with(base);
            let kind = if (args.val("profile-use") == Some(name)
                || args.val("placement-profile") == Some(name))
                && !local
            {
                Kind::Profile
            } else if b.ax.is_some() && project::embedded(name).is_some() && !local {
                continue;
            } else {
                Kind::Include {
                    overlay: documents.get(logical).is_some(),
                }
            };
            record(logical.to_owned(), kind)?;
        }
        Ok(Self {
            entry: optional_target(entry)?,
            files,
        })
    }

    pub(super) fn valid(&self, entry: &Path) -> bool {
        optional_target(entry).is_ok_and(|id| id == self.entry)
            && self.files.iter().all(|f| {
                let Ok(target) = f.kind.resolve(entry, &f.logical) else {
                    return false;
                };
                if target != f.target {
                    return false;
                }
                match target {
                    Some(DependencyTarget::File(real)) => {
                        read_bounded(&real, f.bytes.len()).is_ok_and(|now| now == f.bytes)
                    }
                    None | Some(DependencyTarget::Unsaved(_)) => true,
                }
            })
    }
}
