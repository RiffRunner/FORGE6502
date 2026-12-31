//! One lexical level of ca65 procedure or namespace. The object stores
//! qualified names as ordinary dotted symbols, so archives, bank provenance
//! and external calls all use the existing relocation path.
use super::*;
use std::cell::Cell;

pub(super) struct Namespace {
    prefix: String,
    members: BTreeMap<String, String>,
    first: usize,
    procedure: bool,
    packed: bool,
    outer: String,
}
impl Namespace {
    pub(super) fn member(&mut self, raw: &str) -> Result<String, String> {
        if raw.contains(['@', '.']) {
            return Err("use a simple identifier inside a namespace".into());
        }
        let name = format!("{}.{raw}", self.prefix);
        if name.len() > 255 {
            return Err("qualified name exceeds 255 bytes".into());
        }
        self.members.insert(raw.to_owned(), name.clone());
        Ok(name)
    }
    pub(super) fn qualify(&self, symbol: &mut String) {
        if let Some(full) = self.members.get(symbol) {
            *symbol = full.clone();
        }
    }
}

impl Parser<'_> {
    pub(super) fn defined(&self, raw: &str) -> bool {
        let mut sym = scoped(raw, &self.scope);
        if let Some(ns) = &self.namespace {
            ns.qualify(&mut sym);
        }
        self.names.contains(&sym)
    }
    pub(super) fn begin_namespace(
        &mut self,
        decl: &str,
        proc: bool,
        packed: bool,
    ) -> Result<(), String> {
        if self.namespace.is_some() {
            return Err("nested namespaces are unsupported. Close the active scope first".into());
        }
        let name = if let Some((name, kind)) = decl.split_once(':') {
            if !proc
                || !matches!(
                    kind.trim().to_ascii_lowercase().as_str(),
                    "near" | "absolute" | "abs"
                )
            {
                return Err("expected .proc name or .proc name: near".into());
            }
            name.trim()
        } else {
            decl
        };
        let prefix = if !proc && name.is_empty() {
            self.expansion += 1;
            format!("__macro{}_scope", self.expansion)
        } else {
            if !valid_name(name)
                || name.len() > 63
                || name.contains(['@', '.'])
                || archive::macro_local(name)
            {
                return Err("expected one simple namespace name up to 63 bytes".into());
            }
            if !self.namespace_names.insert(name.to_string()) {
                return Err(format!("duplicate namespace '{name}'"));
            }
            if proc {
                let entry = self.register(name)?;
                self.push(Kind::Label(entry))?;
            }
            name.to_string()
        };
        let outer = std::mem::replace(&mut self.scope, prefix.clone());
        self.namespace = Some(Namespace {
            prefix,
            outer,
            procedure: proc,
            packed,
            first: self.obj.nodes.len(),
            members: BTreeMap::new(),
        });
        Ok(())
    }
    pub(super) fn close_namespace(&mut self, proc: bool, packed: bool) -> Result<(), String> {
        let Some(ns) = self.namespace.take() else {
            return Err("unmatched .endproc or .endscope".into());
        };
        if ns.procedure != proc || ns.packed != packed {
            return Err("mismatched namespace terminator or .pack boundary".into());
        }
        // Forward references can only be resolved after all declarations
        // have been seen. Never repeatedly requalify a nested expansion.
        let growth = Cell::new(self.qualified_bytes);
        Object::rename_nodes(&mut self.obj.nodes[ns.first..], |name| {
            if let Some(full) = ns.members.get(name) {
                let size = growth.get().saturating_add(full.len() - name.len());
                growth.set(size);
                if size <= MAX_BYTES {
                    *name = full.clone();
                }
            }
        });
        self.qualified_bytes = growth.get();
        if self.qualified_bytes > MAX_BYTES {
            return Err("namespace expansion size limit exceeded".into());
        }
        // Constants involving forward names were intentionally unavailable to
        // conditionals inside the scope. Their final names are now unambiguous.
        for node in &self.obj.nodes[ns.first..] {
            if let Kind::Equ(name, expr) = &node.kind
                && !self.values.contains_key(name)
                && let Ok(value) = self.early_value(expr)
            {
                self.values.insert(name.clone(), value);
            }
        }
        self.scope = ns.outer;
        Ok(())
    }
}
