//! Linkage promises for the native assembler. These do not alter the default
//! visibility of existing objects. Zero-page constraints lower to the same
//! assertion IR as ordinary assembly, including when a pack is discarded.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Linkage {
    Import,
    Export,
    Global,
}

pub(super) struct Declaration {
    source: Source,
    linkage: Linkage,
    zero_page: bool,
}

impl Parser<'_> {
    pub(super) fn declare(&mut self, head: &str, fields: &[&str]) -> Result<(), String> {
        let linkage = match head.trim_end_matches("zp") {
            ".import" => Linkage::Import,
            ".export" => Linkage::Export,
            _ => Linkage::Global,
        };
        for &item in fields {
            let (spec, expr) = if let Some((key, value)) = item.split_once('=') {
                if linkage != Linkage::Export {
                    return Err("only .export permits an inline definition".into());
                }
                (key.trim_end().trim_end_matches(':'), Some(value.trim()))
            } else {
                (item, None)
            };
            let (name, zp) = if let Some((name, width)) = spec.split_once(':') {
                let zp = match width.trim().to_ascii_lowercase().as_str() {
                    "zeropage" | "zp" => true,
                    "absolute" | "abs" if !head.ends_with("zp") => false,
                    _ => {
                        return Err(
                            "expected a consistent zeropage or absolute address class".into()
                        );
                    }
                };
                (name.trim(), zp)
            } else {
                (spec.trim(), head.ends_with("zp"))
            };
            if !valid_name(name)
                || name.starts_with(['@', '.'])
                || archive::macro_local(name)
                || self.counters.iter().any(|(k, _)| k == name)
            {
                return Err(format!("{head} expects a global symbol, got '{name}'"));
            }
            if let Some(old) = self.declarations.get(name) {
                if old.linkage != linkage || old.zero_page != zp {
                    return Err(format!("inconsistent linkage declaration for '{name}'"));
                }
            } else {
                // Bound additional diagnostic paths even for unused imports.
                if self.declarations.len() >= 8192 {
                    return Err("symbol declaration count limit exceeded".into());
                }
                self.declarations.insert(
                    name.to_owned(),
                    Declaration {
                        source: self.source.clone(),
                        linkage,
                        zero_page: zp,
                    },
                );
            }
            if let Some(value) = expr {
                self.equate(name, value)?;
            }
        }
        Ok(())
    }

    pub(super) fn check_declarations(&mut self) -> Result<(), Error> {
        let mut check_zp = false;
        for (name, decl) in &self.declarations {
            match (decl.linkage, self.names.contains(name)) {
                (Linkage::Export, false) => {
                    return Err(decl.source.err(
                        "E3001",
                        format!("exported symbol '{name}' has no definition in this object"),
                    ));
                }
                (Linkage::Import, true) => {
                    return Err(decl.source.err(
                        "E3001",
                        format!("imported symbol '{name}' is defined in this object"),
                    ));
                }
                _ => (),
            }
            check_zp |= decl.zero_page;
        }
        if !check_zp {
            return Ok(());
        }
        let mut section = 0;
        let mut checked = BTreeSet::new();
        let mut promises = Vec::new();
        let original = std::mem::take(&mut self.obj.nodes);
        self.obj.nodes.reserve(original.len());
        for (index, node) in original.into_iter().enumerate() {
            match node.kind {
                Kind::Pack(_) => section = index + 1,
                Kind::EndPack => section = 0,
                _ => (),
            }
            let mut add = |symbol: &str| {
                if let Some((name, decl)) = self.declarations.get_key_value(symbol)
                    && decl.zero_page
                    && checked.insert((section, name.as_str()))
                {
                    promises.push((name, decl));
                }
            };
            if let Kind::Label(name) | Kind::Equ(name, _) = &node.kind {
                add(name);
            }
            Object::visit_nodes(std::slice::from_ref(&node), |_, _, name| add(name));
            self.obj.nodes.push(node);
            // Attach the clause to its first live definition or reference
            // in each section. Unused imports must not extract an archive
            // member, including when their sole caller is discarded.
            for (name, decl) in promises.drain(..) {
                let predicate = Expr::parse(&format!("{name} >= 0 && {name} <= 255"), "", &[], 0)
                    .map_err(|e| decl.source.err("E3001", e))?;
                let kind = Kind::Assert(
                    predicate,
                    format!("'{name}' must resolve to zero page ($0000..$00FF)"),
                );
                self.limits
                    .charge(&decl.source, &kind)
                    .map_err(|e| decl.source.err("E3002", e))?;
                self.obj.nodes.push(Node {
                    source: decl.source.clone(),
                    kind,
                });
            }
        }
        Ok(())
    }
}
