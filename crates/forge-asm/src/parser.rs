use super::*;
use expr::{scoped, valid_name};
use limits::{Limits, MAX_LINES, MAX_PATH};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
mod compat;
mod declarations;
mod macros;
mod namespaces;
use macros::Macro;

pub(crate) const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 32;
const MAX_INCLUDES: usize = 4096;
const MAX_REPEAT: i64 = 65_536;

pub fn assemble(name: &str, source: &str, config: &Config) -> Result<Object, Error> {
    Parser::new(config, name, true).parse(source)
}

/// Apply the stricter automatic-instruction gate, including in included code.
/// The compiler can delimit user-written assembly with .explicit/.endexplicit.
pub fn assemble_generated(name: &str, source: &str, config: &Config) -> Result<Object, Error> {
    Parser::new(config, name, false).parse(source)
}

/// An intersection of active local opcode scopes. Stable ∩ Manual permits
/// explicit stable encodings and only documented automatic ones, so keeping
/// just the innermost scope would be unsound. Resolve per instruction at emit.
#[derive(Clone, Copy, Default)]
struct Options {
    policies: u8,
    exact: bool,
    longbranch: bool,
}
impl Options {
    fn local_policy(self, explicit: bool) -> Option<Policy> {
        use Policy::*;
        let ordered = if explicit {
            [Official, Stable, Manual, Experimental]
        } else {
            [Official, Manual, Stable, Experimental]
        };
        ordered
            .into_iter()
            .find(|p| self.policies & (1 << (*p as u8)) != 0)
    }
}

struct Parser<'a> {
    config: &'a Config,
    obj: Object,
    source: Source,
    scope: String,
    names: BTreeSet<String>,
    values: Values,
    macros: BTreeMap<String, Macro>,
    mappings: BTreeMap<String, MappedSegment>,
    declarations: BTreeMap<String, declarations::Declaration>,
    namespace: Option<namespaces::Namespace>,
    namespace_names: BTreeSet<String>,
    qualified_bytes: usize,
    anonymous: usize,
    segment_depth: usize,
    stacked_segments: bool,
    view: Option<(String, bool)>,
    counters: Vec<(String, i64)>,
    options: Options,
    before_explicit: Options,
    explicit: bool,
    origin: bool,
    in_explicit: bool,
    expansion: usize,
    lines: usize,
    bytes: usize,
    includes: usize,
    seen_dependencies: BTreeSet<PathBuf>,
    limits: Limits,
}

fn strip_comment(line: &str) -> &str {
    let mut quote = None;
    let mut escape = false;
    for (i, c) in line.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None
            } else if c == '\\' {
                escape = true
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c)
        } else if c == ';' || c == '/' && line.as_bytes().get(i + 1) == Some(&b'/') {
            return &line[..i];
        }
    }
    line
}

fn args(text: &str) -> Result<Vec<&str>, String> {
    split_args(text, false)
}

fn split_args(text: &str, macro_call: bool) -> Result<Vec<&str>, String> {
    let mut out = vec![];
    let mut last = 0;
    let mut quote = None;
    let mut depth = 0_usize;
    let mut braces = false;
    let mut closed = false;
    let mut escape = false;
    if text.trim().is_empty() {
        return Ok(out);
    }
    for (i, c) in text.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None
            } else if c == '\\' {
                escape = true
            }
            continue;
        }
        if closed && !c.is_whitespace() && c != ',' {
            return Err("put the whole macro argument inside braces".into());
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '{' if macro_call => {
                if braces || !text[last..i].trim().is_empty() {
                    return Err("unexpected '{' in macro argument".into());
                }
                braces = true;
            }
            '}' if macro_call => {
                if !braces || depth != 0 {
                    return Err("unexpected '}' in macro argument".into());
                }
                braces = false;
                closed = true;
            }
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1).ok_or("unmatched ')'")?,
            ',' if depth == 0 && !braces => {
                out.push(text[last..i].trim());
                closed = false;
                last = i + 1
            }
            _ => {}
        }
    }
    if depth != 0 || quote.is_some() {
        return Err("unterminated quote or parentheses".into());
    }
    out.push(text[last..].trim());
    if braces {
        return Err("unclosed macro argument braces".into());
    }
    if macro_call {
        for field in &mut out {
            if let Some(inner) = field.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                *field = inner.trim();
            }
        }
    }
    if out.iter().any(|s| s.is_empty()) {
        return Err("missing argument".into());
    }
    Ok(out)
}

fn split_word(s: &str) -> (&str, &str) {
    // Common conditional spelling in neslib and other ca65 sources.
    if s.starts_with('.')
        && let Some(n) = s.find('(')
        && (s[..n].eq_ignore_ascii_case(".if") || s[..n].eq_ignore_ascii_case(".elseif"))
    {
        return (&s[..n], &s[n..]);
    }
    s.split_once(char::is_whitespace)
        .map(|(a, b)| (a, b.trim_start()))
        .unwrap_or((s, ""))
}

fn marker(s: &str) -> bool {
    s.eq_ignore_ascii_case(".explicit") || s.eq_ignore_ascii_case(".endexplicit")
}

fn leading_label(line: &str) -> (Option<&str>, &str) {
    if let Some(tail) = line.strip_prefix(':') {
        return (Some(":"), tail.trim_start());
    }
    if let Some((label, tail)) = line.split_once(':')
        // A colon after a mnemonic can introduce an unnamed target (`bne :+`).
        // Keep whitespace before a colon legal in ordinary definitions.
        && !(label.ends_with(char::is_whitespace) && tail.starts_with(['+', '-', '<', '>', ':']))
        && valid_name(label.trim())
    {
        return (Some(label.trim()), tail.trim_start());
    }
    (None, line)
}

/// Resolve a quoted include against the containing source. Constrain it to the
/// entry source directory (or a Forge.toml project with a src subdirectory).
/// Like any ordinary filesystem check this assumes no concurrent path swaps.
pub fn include_path(entry: &str, current: &str, raw: &str) -> Result<PathBuf, String> {
    resolve_include(entry, current, raw, false).map(|(path, _)| path)
}

/// Resolve an editor buffer using the include rules. A new AXIOM document
/// may have a missing final filename, but its parent must already exist and
/// no link may occupy that name. Return the same logical path as include_path.
/// Callers must match it against a supplied buffer before using the contents.
pub fn overlay_path(entry: &str, current: &str, raw: &str) -> Result<PathBuf, String> {
    resolve_include(entry, current, raw, true).map(|(path, _)| path)
}

/// Physical identity of a checked dependency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DependencyTarget {
    /// The canonical path of an existing, regular file.
    File(PathBuf),
    /// A missing editor document with its canonical parent directory.
    Unsaved(PathBuf),
}

/// Revalidate an include's recorded logical path from the entry point. Walk
/// each component even when the final canonical file and bytes are unchanged.
/// Set overlay only for a path matched to a supplied editor document.
/// As with include_path, callers must exclude concurrent changes while reading.
pub fn dependency_path(
    entry: &str,
    logical: &str,
    overlay: bool,
) -> Result<DependencyTarget, String> {
    let base = Path::new(entry)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let raw = Path::new(logical)
        .strip_prefix(base)
        .map_err(|_| "dependency is not relative to the entry directory")?
        .to_str()
        .ok_or("invalid dependency path")?;
    resolve_include(entry, entry, raw, overlay).map(|(_, target)| target)
}

fn missing_document(path: &Path, physical: &Path, raw: &str) -> bool {
    let absent = |p: &Path| {
        std::fs::symlink_metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    };
    let Some(parent) = physical.parent() else {
        return false;
    };
    // Check logical spelling too. Windows can fold trailing dots, reserved
    // device names and parent components before opening the target. Never
    // create a virtual document via a dangling link or a missing directory.
    !raw.ends_with(['/', '\\', '.', ' '])
        && (cfg!(windows) || !raw.contains('\\'))
        && !raw
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
        && !raw
            .split(['/', '\\'])
            .any(|part| part != "." && part.ends_with(['.', ' ']))
        && physical
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ax"))
        && parent.is_dir()
        && path
            .parent()
            .is_some_and(|p| p.canonicalize().is_ok_and(|v| v == parent))
        && absent(physical)
        && absent(path)
}

fn resolve_include(
    entry: &str,
    current: &str,
    raw: &str,
    overlay: bool,
) -> Result<(PathBuf, DependencyTarget), String> {
    fn parent(name: &str) -> &Path {
        Path::new(name)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    }
    fn windows_special(s: &str) -> bool {
        let stem = s
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        matches!(
            stem.as_str(),
            "CON" | "CONIN$" | "CONOUT$" | "PRN" | "AUX" | "NUL"
        ) || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|t| {
                matches!(
                    t,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
    }
    if raw.is_empty()
        || raw.len() > MAX_PATH
        || raw.starts_with(['/', '\\'])
        || raw.contains([':', '\0'])
        || raw.split(['/', '\\']).any(windows_special)
        || [entry, current].iter().any(|p| {
            p.len() > MAX_PATH
                || p.contains('\0')
                || p.starts_with("//")
                || (p.starts_with(r"\\")
                    && !(p.starts_with(r"\\?\") && p.as_bytes().get(5) == Some(&b':')))
        })
    {
        return Err("include requires a relative, local, non-device path".into());
    }
    let dir = parent(entry);
    let root = if dir.file_name().is_some_and(|s| s == "src") && dir.join("../Forge.toml").is_file()
    {
        dir.join("..")
    } else {
        dir.to_owned()
    };
    let in_root = parent(current).as_os_str() == root.as_os_str();
    let root = root
        .canonicalize()
        .map_err(|e| format!("cannot resolve project directory: {e}"))?;
    let mut cursor = if in_root {
        root.clone()
    } else {
        parent(current)
            .canonicalize()
            .map_err(|e| format!("cannot resolve include directory: {e}"))?
    };
    let invalid = || "include escapes project directory".to_string();
    if !cursor.starts_with(&root) {
        return Err(invalid());
    }
    // Resolve each component in order, so even a symlink in an intermediate
    // directory cannot permit the next component to escape the project.
    let path = parent(current).join(raw);
    if path.as_os_str().len() > MAX_PATH {
        return Err("include path limit exceeded".into());
    }
    let mut parts = Path::new(raw).components().peekable();
    while let Some(part) = parts.next() {
        match part {
            Component::CurDir => continue,
            Component::ParentDir => {
                cursor.pop();
            }
            Component::Normal(s) => {
                cursor.push(s);
                cursor = match cursor.canonicalize() {
                    Ok(real) => real,
                    Err(e)
                        if overlay
                            && e.kind() == std::io::ErrorKind::NotFound
                            && parts.peek().is_none()
                            && missing_document(&path, &cursor, raw) =>
                    {
                        return Ok((path, DependencyTarget::Unsaved(cursor)));
                    }
                    Err(e) => return Err(format!("cannot resolve '{raw}': {e}")),
                };
            }
            _ => return Err(invalid()),
        }
        if !cursor.starts_with(&root) {
            return Err(invalid());
        }
    }
    // Some platforms collapse ".." before resolving a symlink. Require the
    // path that will be opened to resolve to the same checked destination.
    if path.canonicalize().map_err(|_| invalid())? != cursor {
        return Err(invalid());
    }
    if !cursor.is_file() {
        return Err("include must be a regular file".into());
    }
    Ok((path, DependencyTarget::File(cursor)))
}

fn read_bounded(path: &Path, remaining: usize) -> Result<Vec<u8>, String> {
    let info = path
        .metadata()
        .map_err(|e| format!("cannot stat '{}': {e}", path.display()))?;
    if !info.is_file() {
        return Err("include must be a regular file".into());
    }
    if info.len() > remaining as u64 {
        return Err("include size limit exceeded".into());
    }
    let file =
        std::fs::File::open(path).map_err(|e| format!("cannot open '{}': {e}", path.display()))?;
    let mut data = Vec::new();
    file.take(remaining as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| format!("cannot read '{}': {e}", path.display()))?;
    if data.len() > remaining {
        return Err("include size limit exceeded".into());
    }
    Ok(data)
}

impl<'a> Parser<'a> {
    fn new(config: &'a Config, file: &str, explicit: bool) -> Self {
        Self {
            config,
            obj: Object {
                version: 1,
                name: file.into(),
                dependencies: vec![],
                source_crc32: BTreeMap::new(),
                allocations: vec![],
                nodes: vec![],
            },
            source: Source {
                file: file.into(),
                line: 1,
                column: 1,
            },
            scope: String::new(),
            values: Values::new(),
            names: BTreeSet::new(),
            macros: BTreeMap::new(),
            mappings: BTreeMap::new(),
            declarations: BTreeMap::new(),
            namespace: None,
            namespace_names: BTreeSet::new(),
            qualified_bytes: 0,
            anonymous: 0,
            segment_depth: 0,
            stacked_segments: false,
            view: None,
            counters: Vec::new(),
            options: Options::default(),
            before_explicit: Options::default(),
            explicit,
            origin: explicit,
            in_explicit: false,
            expansion: 0,
            lines: 0,
            bytes: 0,
            includes: 0,
            seen_dependencies: BTreeSet::new(),
            limits: Limits::default(),
        }
    }
    fn source_revision(&mut self, source: &[u8]) -> Result<(), Error> {
        let revision = format!("{:08x}", crc32fast::hash(source));
        let previous = self
            .obj
            .source_crc32
            .entry(self.source.file.clone())
            .or_insert_with(|| revision.clone());
        if *previous != revision {
            return Err(self
                .source
                .err("E3003", "source changed while assembling repeated include"));
        }
        Ok(())
    }
    fn parse(mut self, source: &str) -> Result<Object, Error> {
        if self.source.file.len() > MAX_PATH || self.source.file.contains('\0') {
            self.source.file = "<input>".into();
            return Err(self.source.err("E3002", "invalid source path"));
        }
        if self.origin && source.len() <= MAX_BYTES {
            self.source_revision(source.as_bytes())?;
        }
        self.process(source, 0, 1)?;
        self.check_declarations()?;
        if self.qualified_bytes > 0 || self.stacked_segments {
            self.obj.validate()?;
        }
        Ok(self.obj)
    }
    fn push(&mut self, kind: Kind) -> Result<(), String> {
        self.limits.charge(&self.source, &kind)?;
        self.obj.nodes.push(Node {
            source: self.source.clone(),
            kind,
        });
        Ok(())
    }
    fn number(&self, text: &str) -> Result<i64, String> {
        let expr = self.expr(text)?;
        self.early_value(&expr)
    }
    fn early_value(&self, expr: &Expr) -> Result<i64, String> {
        if expr.needs_pc() {
            return Err("the current address is unavailable before link".into());
        }
        if self.namespace.is_some()
            && let Some(name) = expr.unresolved_local()
        {
            return Err(format!(
                "'{name}' may be defined later in this scope. Use ::{name} for a global constant"
            ));
        }
        expr.eval(0, &self.values, &Banks::new())
    }
    fn expr(&self, text: &str) -> Result<Expr, String> {
        let mut e = Expr::parse(text, &self.scope, &self.counters, self.anonymous)?;
        if let Some(ns) = &self.namespace {
            e.map_names(|name| ns.qualify(name), false);
        } else if text.contains("::") {
            e.map_names(|_| {}, true);
        }
        Ok(e)
    }
    fn register(&mut self, raw: &str) -> Result<String, String> {
        if !valid_name(raw) {
            return Err(format!("invalid symbol '{raw}'"));
        }
        if self.counters.iter().any(|(id, _)| id == raw) {
            return Err(format!("'{raw}' is the active .repeat counter"));
        }
        if raw.starts_with("__macro0_anon") {
            return Err("reserved unnamed-label namespace".into());
        }
        let name = if let Some(ns) = &mut self.namespace
            && !raw.starts_with(['@', '.'])
            && !archive::macro_local(raw)
        {
            ns.member(raw)?
        } else {
            scoped(raw, &self.scope)
        };
        if !self.names.insert(name.clone()) {
            return Err(format!("duplicate symbol '{name}'"));
        }
        Ok(name)
    }

    fn repeat(
        &mut self,
        rest: &str,
        body: &str,
        depth: usize,
        line_base: usize,
    ) -> Result<(), Error> {
        let err = |msg: &str| self.source.err("E3001", msg);
        let fields = args(rest).map_err(|e| err(&e))?;
        let [count, optional @ ..] = fields.as_slice() else {
            return Err(err(".repeat expects a count and optional counter"));
        };
        let count = self.number(count).map_err(|e| err(&e))?;
        if count < 0 {
            return Err(err("negative .repeat count"));
        }
        if count > MAX_REPEAT || body.len().saturating_mul(count as usize) > MAX_BYTES - self.bytes
        {
            return Err(self
                .source
                .err("E3002", "repeat count or expansion size limit exceeded"));
        }
        let counter = match optional {
            [] => None,
            [counter] if valid_name(counter) && !counter.starts_with(['@', '.']) => Some(*counter),
            _ => return Err(err("expected .repeat count[,counter]")),
        };
        if count == 0 || body.is_empty() {
            return Ok(());
        }
        let old = self.source.clone();
        if let Some(id) = counter {
            self.counters.push((id.to_string(), 0));
        }
        for index in 0..count {
            if counter.is_some() {
                self.counters.last_mut().unwrap().1 = index;
            }
            self.process(body, depth + 1, line_base)?;
        }
        if counter.is_some() {
            self.counters.pop();
        }
        self.source = old;
        Ok(())
    }

    // A zero line base keeps all expansions mapped to the macro call site.
    // Repeated source keeps original line numbers for every copy.
    fn process(&mut self, source: &str, depth: usize, line_base: usize) -> Result<(), Error> {
        let expanding = line_base == 0;
        let parent = self.options;
        let parent_explicit = self.in_explicit;
        let parent_view = self.view.is_some();
        let parent_ns = self.namespace.is_some();
        let segment_floor = self.segment_depth;
        let outer_scope = self.scope.clone();
        self.bytes = self.bytes.saturating_add(source.len());
        if depth > MAX_DEPTH || self.bytes > MAX_BYTES {
            return Err(self
                .source
                .err("E3002", "include or macro expansion limit exceeded"));
        }
        let mut conds: Vec<(bool, bool, bool)> = vec![];
        let mut active = true;
        let mut pack_scope = None;
        let mut lines = source.trim_start_matches('\u{feff}').lines().enumerate();
        while let Some((n, raw)) = lines.next() {
            if !expanding {
                self.source.line = n + line_base;
                self.source.column = raw.len() - raw.trim_start().len() + 1;
            }
            self.lines += 1;
            if self.lines > MAX_LINES || raw.len() > 65_536 {
                return Err(self
                    .source
                    .err("E3002", "assembly line or line count limit exceeded"));
            }
            let line = strip_comment(raw).trim();
            if line.is_empty() {
                continue;
            }
            // Labels bind to the current location before an include or macro
            // expands. This also establishes the caller's local name scope.
            let statement = line;
            let generated;
            let (label, line) = if active
                && statement
                    .get(..6)
                    .is_some_and(|s| s.eq_ignore_ascii_case(".ident"))
                && statement[6..].trim_start().starts_with('(')
            {
                generated = self
                    .generated_label(statement)
                    .map_err(|e| self.source.err("E3001", e))?;
                (Some(generated.as_str()), "")
            } else {
                leading_label(statement)
            };
            let (name, rest) = split_word(line);
            let lower;
            let directive = if (name.starts_with('.') || !self.macros.is_empty())
                && name.bytes().any(|b| b.is_ascii_uppercase())
            {
                lower = name.to_ascii_lowercase();
                lower.as_str()
            } else {
                name
            };
            if let Some(label) = label {
                if marker(name) {
                    return Err(self.source.err(
                        "E3001",
                        "explicit assembly markers must be on their own line",
                    ));
                }
                if matches!(
                    directive,
                    ".if"
                        | ".ifdef"
                        | ".ifndef"
                        | ".elseif"
                        | ".else"
                        | ".endif"
                        | ".macro"
                        | ".endmacro"
                        | ".endmac"
                        | ".repeat"
                        | ".endrep"
                        | ".endrepeat"
                        | ".pack"
                        | ".slide"
                        | ".endpack"
                        | ".ramview"
                        | ".endramview"
                        | ".proc"
                        | ".endproc"
                        | ".scope"
                        | ".endscope"
                        | ".pushseg"
                        | ".prgfill"
                        | ".popseg"
                ) {
                    return Err(self.source.err(
                        "E3001",
                        format!("place the label on its own line before {name}"),
                    ));
                }
                if !active {
                    continue;
                }
                let symbol = if label == ":" {
                    self.anonymous += 1;
                    let id = format!("__macro0_anon{}", self.anonymous);
                    self.names.insert(id.clone());
                    id
                } else {
                    self.register(label)
                        .map_err(|e| self.source.err("E3001", e))?
                };
                if label != ":" && !label.starts_with(['@', '.']) {
                    self.scope = symbol.clone()
                }
                self.push(Kind::Label(symbol))
                    .map_err(|e| self.source.err("E3002", e))?;
                if line.is_empty() {
                    continue;
                }
                if !expanding {
                    self.source.column += statement.len() - line.len();
                }
            }
            let err = |m: &str| {
                self.source.err(
                    if m.ends_with("limit exceeded") {
                        "E3002"
                    } else {
                        "E3001"
                    },
                    m,
                )
            };
            if marker(name) && (depth != 0 || !conds.is_empty()) {
                return Err(err(
                    "explicit assembly markers must delimit complete top-level blocks",
                ));
            }
            if marker(name) && self.view.is_some() {
                return Err(err(
                    "explicit assembly markers must not split .ramview regions",
                ));
            }
            if marker(name) && self.namespace.is_some() {
                return Err(err("explicit assembly markers must not split namespaces"));
            }
            if marker(name) && pack_scope.is_some() {
                return Err(err(
                    "explicit assembly markers must not split .pack regions",
                ));
            }
            if marker(name) && self.segment_depth != 0 {
                return Err(err(
                    "explicit assembly markers must not split a segment stack",
                ));
            }
            match directive {
                ".prgfill" if active => {
                    if !self.origin
                        || depth != 0
                        || self.view.is_some()
                        || self.namespace.is_some()
                        || self.segment_depth != 0
                        || pack_scope.is_some()
                    {
                        return Err(err(
                            "use .prgfill only at the top level of a native assembly file",
                        ));
                    }
                    let fill = self.number(rest).map_err(|e| err(&e))?;
                    let byte = u8::try_from(fill)
                        .map_err(|_| err(".prgfill requires a byte in 0..255"))?;
                    self.push(Kind::PrgFill(byte))
                        .map_err(|e| self.source.err("E3002", e))?;
                    continue;
                }
                ".pushseg" | ".popseg" if active => {
                    if !rest.is_empty() || pack_scope.is_some() {
                        return Err(err(
                            "use .pushseg and .popseg on their own lines outside .pack",
                        ));
                    }
                    let kind = if directive == ".pushseg" {
                        if self.segment_depth == limits::MAX_SEGMENT_DEPTH {
                            return Err(err("segment stack depth limit exceeded"));
                        }
                        self.segment_depth += 1;
                        self.stacked_segments = true;
                        Kind::PushSegment
                    } else {
                        if self.segment_depth == segment_floor {
                            return Err(err("unmatched .popseg in this source"));
                        }
                        self.segment_depth -= 1;
                        Kind::PopSegment
                    };
                    self.push(kind).map_err(|e| self.source.err("E3002", e))?;
                    continue;
                }
                ".proc" | ".scope" if active => {
                    self.begin_namespace(rest, directive == ".proc", pack_scope.is_some())
                        .map_err(|e| self.source.err("E3001", e))?;
                    continue;
                }
                ".endproc" | ".endscope" if active => {
                    if parent_ns || !rest.is_empty() {
                        return Err(err(
                            "close each namespace on its own line in the source that opened it",
                        ));
                    }
                    self.close_namespace(directive == ".endproc", pack_scope.is_some())
                        .map_err(|e| {
                            self.source.err(
                                if e.ends_with("limit exceeded") {
                                    "E3002"
                                } else {
                                    "E3001"
                                },
                                e,
                            )
                        })?;
                    continue;
                }
                ".ramview" if active => {
                    if self.view.is_some() || pack_scope.is_some() {
                        return Err(err(
                            ".ramview cannot be nested inside .pack or another view",
                        ));
                    }
                    if !memory::valid_owner(rest) {
                        return Err(err(".ramview requires one named fixed RAM owner"));
                    }
                    self.view = Some((rest.to_string(), false));
                    continue;
                }
                ".endramview" if active => {
                    if parent_view || !rest.is_empty() {
                        return Err(err("unexpected .endramview or extra arguments"));
                    }
                    match self.view.take() {
                        Some((_, true)) => (),
                        Some((_, false)) => {
                            return Err(err("a .ramview needs at least one named .res"));
                        }
                        None => return Err(err("unmatched .endramview")),
                    }
                    continue;
                }
                ".pack" if self.view.is_some() && active => {
                    return Err(err(".pack cannot start inside a RAM view"));
                }
                ".if" | ".ifdef" | ".ifndef" => {
                    if rest.is_empty() || directive != ".if" && !valid_name(rest) {
                        return Err(err("expected a condition or symbol name"));
                    }
                    let test = active
                        && match directive {
                            ".ifdef" => self.defined(rest),
                            ".ifndef" => !self.defined(rest),
                            _ => self.number(rest).map_err(|e| err(&e))? != 0,
                        };
                    conds.push((active, test, false));
                    active = test;
                    continue;
                }
                ".elseif" => {
                    if rest.is_empty() {
                        return Err(err("expected a condition after .elseif"));
                    }
                    let Some((parent, taken, seen_else)) = conds.last_mut() else {
                        return Err(err("unmatched .elseif"));
                    };
                    if *seen_else {
                        return Err(err(".elseif cannot follow .else"));
                    }
                    active = *parent && !*taken && self.number(rest).map_err(|e| err(&e))? != 0;
                    *taken |= active;
                    continue;
                }
                ".else" => {
                    if !rest.is_empty() {
                        return Err(err("unexpected arguments after .else"));
                    }
                    let Some((parent, test, seen)) = conds.last_mut() else {
                        return Err(err("unmatched .else"));
                    };
                    if *seen {
                        return Err(err("duplicate .else"));
                    }
                    *seen = true;
                    active = *parent && !*test;
                    continue;
                }
                ".endif" => {
                    if !rest.is_empty() {
                        return Err(err("unexpected arguments after .endif"));
                    }
                    active = conds.pop().ok_or_else(|| err("unmatched .endif"))?.0;
                    continue;
                }
                ".repeat" => {
                    let mut body = String::new();
                    let mut nesting = 1;
                    for (_, raw) in lines.by_ref() {
                        self.lines += 1;
                        if self.lines > MAX_LINES || raw.len() > 65_536 {
                            return Err(self
                                .source
                                .err("E3002", "repeat line count or line size limit exceeded"));
                        }
                        let text = strip_comment(raw).trim();
                        let (prefix, stmt) = leading_label(text);
                        let (keyword, other) = split_word(stmt);
                        if marker(keyword) {
                            return Err(err(
                                "a .repeat cannot contain an explicit assembly marker",
                            ));
                        }
                        if keyword.eq_ignore_ascii_case(".repeat") {
                            if prefix.is_some() {
                                return Err(err("place a label on its own line before .repeat"));
                            }
                            nesting += 1;
                            if nesting + depth > MAX_DEPTH {
                                return Err(self
                                    .source
                                    .err("E3002", "repeat nesting limit exceeded"));
                            }
                        } else if keyword.eq_ignore_ascii_case(".endrep")
                            || keyword.eq_ignore_ascii_case(".endrepeat")
                        {
                            if prefix.is_some() || !other.is_empty() {
                                return Err(err("place .endrepeat on its own line"));
                            }
                            nesting -= 1;
                            if nesting == 0 {
                                break;
                            }
                        }
                        if active {
                            body.push_str(raw);
                            body.push('\n');
                        }
                    }
                    if nesting != 0 {
                        return Err(err("missing .endrepeat"));
                    }
                    if active {
                        let first = if expanding { 0 } else { self.source.line + 1 };
                        self.repeat(rest, &body, depth, first)?;
                    }
                    continue;
                }
                ".endrepeat" | ".endrep" => return Err(err("unmatched .endrepeat")),
                ".macro" => {
                    let (id, params) = split_word(rest);
                    let mut body = vec![];
                    let mut closed = false;
                    for (_, s) in lines.by_ref() {
                        self.lines += 1;
                        if self.lines > MAX_LINES || s.len() > 65_536 {
                            return Err(err("macro line or line count limit exceeded"));
                        }
                        let s = strip_comment(s).trim();
                        if marker(split_word(leading_label(s).1).0) {
                            return Err(err("a macro cannot contain an explicit assembly marker"));
                        }
                        if s.eq_ignore_ascii_case(".endmacro") || s.eq_ignore_ascii_case(".endmac")
                        {
                            closed = true;
                            break;
                        }
                        body.push(s.to_string());
                    }
                    if !closed {
                        return Err(err("missing .endmacro"));
                    }
                    if active {
                        let names: Vec<_> = params
                            .split(|c: char| c == ',' || c.is_whitespace())
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect();
                        if !valid_name(id)
                            || id.starts_with('.')
                            || OPCODES.iter().any(|op| {
                                op.matches(id.split(['.', '@']).next().unwrap_or_default())
                            })
                            || names.iter().any(|s| !valid_name(s))
                            || names.len() > 32
                            || names.iter().collect::<BTreeSet<_>>().len() != names.len()
                        {
                            return Err(err("invalid macro name or parameter list"));
                        }
                        let mac = Macro::new(names, body).map_err(|e| err(&e))?;
                        if self.options.longbranch && compat::jump(id).is_some() {
                            return Err(self
                                .source
                                .err("E3001", "name is reserved by .macpack longbranch"));
                        }
                        if self.macros.insert(id.to_ascii_lowercase(), mac).is_some() {
                            return Err(err("duplicate macro"));
                        }
                    }
                    continue;
                }
                _ if !active => continue,
                _ => {}
            }
            if directive == ".include" || directive == ".incbin" {
                let parts = args(rest).map_err(|e| err(&e))?;
                if parts.is_empty() || parts.len() > if directive == ".include" { 1 } else { 3 } {
                    return Err(err(
                        "expected quoted path and optional binary offset, length",
                    ));
                }
                let raw = parts[0]
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .ok_or_else(|| err("include path must be quoted"))?;
                self.includes += 1;
                if self.includes > MAX_INCLUDES {
                    return Err(self.source.err("E3002", "include count limit exceeded"));
                }
                let file = include_path(&self.obj.name, &self.source.file, raw)
                    .map_err(|e| self.source.err("E3003", e))?;
                let data = read_bounded(&file, MAX_BYTES - self.bytes)
                    .map_err(|e| self.source.err("E3003", e))?;
                let path = file.to_string_lossy().into_owned();
                // Path comparison folds alternate separators on Windows,
                // including paths reached through nested source includes.
                if self.seen_dependencies.insert(file) {
                    self.obj.dependencies.push(path.clone())
                }
                if directive == ".include" {
                    let text = std::str::from_utf8(&data)
                        .map_err(|_| err("include must contain UTF-8"))?;
                    let old = self.source.clone();
                    self.source.file = path;
                    self.source_revision(&data)?;
                    self.process(text, depth + 1, 1)?;
                    self.source = old;
                } else {
                    let start = parts
                        .get(1)
                        .map(|s| self.number(s))
                        .transpose()
                        .map_err(|e| err(&e))?
                        .unwrap_or(0);
                    let size = parts
                        .get(2)
                        .map(|s| self.number(s))
                        .transpose()
                        .map_err(|e| err(&e))?;
                    let end = if let Some(len) = size {
                        start
                            .checked_add(len)
                            .ok_or_else(|| err("binary range overflow"))?
                    } else {
                        data.len() as i64
                    };
                    let start =
                        usize::try_from(start).map_err(|_| err("binary offset outside file"))?;
                    let end = usize::try_from(end).map_err(|_| err("binary range outside file"))?;
                    let bytes = data
                        .get(start..end)
                        .ok_or_else(|| err("binary range outside file"))?;
                    self.bytes += data.len();
                    self.push(Kind::Bytes(bytes.to_vec()))
                        .map_err(|e| self.source.err("E3002", e))?;
                }
                continue;
            }
            if let Some(mac) = self.macros.get(directive) {
                self.expansion += 1;
                let expanded = mac
                    .expand(rest, self.expansion, MAX_BYTES - self.bytes)
                    .map_err(|e| err(&e))?;
                let old = self.source.clone();
                self.process(&expanded, depth + 1, 0)?;
                self.source = old;
                continue;
            }
            match directive {
                ".pack" => {
                    if pack_scope.is_some() {
                        return Err(err("nested .pack"));
                    }
                    pack_scope = Some(self.scope.clone());
                }
                ".endpack" => {
                    self.scope = pack_scope
                        .take()
                        .ok_or_else(|| err("unmatched .endpack in this source"))?;
                }
                _ => (),
            }
            self.line(line, (name, rest, directive), parent, parent_explicit)
                .map_err(|e| {
                    self.source.err(
                        if e.ends_with("limit exceeded") {
                            "E3002"
                        } else if e.contains("not permitted under") {
                            "E3004"
                        } else {
                            "E3001"
                        },
                        e,
                    )
                })?;
        }
        if !conds.is_empty() {
            return Err(self.source.err("E3001", "missing .endif"));
        }
        if pack_scope.is_some() {
            return Err(self.source.err("E3001", "missing .endpack in this source"));
        }
        if self.in_explicit != parent_explicit {
            return Err(self
                .source
                .err("E3001", "missing .endexplicit in this scope"));
        }
        if self.namespace.is_some() != parent_ns {
            return Err(self
                .source
                .err("E3001", "missing .endproc or .endscope in this source"));
        }
        if self.segment_depth != segment_floor {
            return Err(self.source.err("E3001", "missing .popseg in this source"));
        }
        if self.view.is_some() != parent_view {
            return Err(self
                .source
                .err("E3001", "missing .endramview in this source"));
        }
        self.options = parent;
        // Labels exported by an include or macro remain visible, but a
        // private %% label must not change how the caller's @names bind.
        self.scope = outer_scope;
        Ok(())
    }

    fn line(
        &mut self,
        line: &str,
        (head, rest, name): (&str, &str, &str),
        parent: Options,
        parent_explicit: bool,
    ) -> Result<(), String> {
        let inherited = if self.in_explicit && !parent_explicit {
            self.before_explicit
        } else {
            parent
        };
        if let Some(origin) = line
            .strip_prefix('*')
            .and_then(|s| s.trim_start().strip_prefix('='))
        {
            return self.push(Kind::Org(self.expr(origin)?));
        }
        if line.starts_with(':') || matches!(head, "+" | "-" | "+:" | "-:") {
            return Err("use : on its own line and refer to it with :+ or :-".into());
        }
        if leading_label(line).0.is_some() {
            return Err("place each label on its own line".into());
        }
        if let Some((id, value)) = line.split_once('=')
            && valid_name(id.trim())
            && !id.starts_with('.')
        {
            return self.equate(id.trim(), value);
        }
        if !head.starts_with('.') {
            return self.instruction(head, rest);
        }
        let fields = args(rest)?;
        let get = |n: usize| {
            fields
                .get(n)
                .copied()
                .ok_or_else(|| format!("missing argument for {head}"))
        };
        let count = |min, max| {
            if (min..=max).contains(&fields.len()) {
                Ok(())
            } else {
                Err(format!("wrong argument count for {head}"))
            }
        };
        match name {
            ".define" | ".equ" => {
                let (id, value) = if fields.len() == 2 {
                    (fields[0], fields[1])
                } else {
                    split_word(rest)
                };
                self.equate(id, value)?
            }
            ".hex" => {
                // Dense, relocation-free data. Keep the byte payload separate
                // from instruction validation even when every byte is an opcode.
                let mut bytes = Vec::with_capacity(rest.len() / 2);
                for group in rest.split_ascii_whitespace() {
                    if group.len() % 2 != 0 || !group.as_bytes().iter().all(u8::is_ascii_hexdigit) {
                        return Err(
                            ".hex expects whole hexadecimal byte pairs such as 00FF 80".into()
                        );
                    }
                    for n in (0..group.len()).step_by(2) {
                        bytes.push(
                            u8::from_str_radix(&group[n..n + 2], 16)
                                .map_err(|_| "invalid .hex byte")?,
                        );
                    }
                }
                if bytes.is_empty() {
                    return Err(".hex needs at least one byte pair".into());
                }
                self.push(Kind::Bytes(bytes))?;
            }
            ".asciiz" => {
                count(1, 1)?;
                let text: String = serde_json::from_str(rest)
                    .map_err(|_| ".asciiz expects one quoted ASCII string")?;
                if !text.is_ascii() || text.contains('\0') {
                    return Err(".asciiz requires ASCII text without embedded NUL bytes".into());
                }
                let mut bytes = text.into_bytes();
                bytes.push(0);
                self.push(Kind::Bytes(bytes))?;
            }
            ".lobytes" | ".hibytes" | ".bankbytes" => {
                count(1, usize::MAX)?;
                let function = &name[..name.len() - 1];
                let exprs = fields
                    .into_iter()
                    .map(|field| self.expr(&format!("{function}({field})")))
                    .collect::<Result<_, _>>()?;
                self.push(Kind::Data { width: 1, exprs })?;
            }
            ".byte" | ".byt" | ".db" | ".addr" | ".word" | ".dw" | ".text" => {
                count(1, usize::MAX)?;
                let width = if matches!(name, ".word" | ".dw" | ".addr") {
                    2
                } else {
                    1
                };
                let mut exprs = vec![];
                for field in fields {
                    if field.starts_with('"') && width == 1 {
                        if !exprs.is_empty() {
                            self.push(Kind::Data {
                                width,
                                exprs: std::mem::take(&mut exprs),
                            })?
                        }
                        let string: String = serde_json::from_str(field)
                            .map_err(|e| format!("invalid quoted string: {e}"))?;
                        self.push(Kind::Bytes(string.into_bytes()))?;
                    } else {
                        exprs.push(self.expr(field)?)
                    }
                }
                if !exprs.is_empty() {
                    self.push(Kind::Data { width, exprs })?
                }
            }
            ".org" => {
                count(1, 1)?;
                self.push(Kind::Org(self.expr(rest)?))?
            }
            ".slide" => {
                count(2, 2)?;
                let origin = |i| {
                    u16::try_from(self.number(get(i)?)?)
                        .map_err(|_| ".slide origin outside 16-bit addresses".to_owned())
                };
                self.push(Kind::Slide {
                    first: origin(0)?,
                    last: origin(1)?,
                })?;
            }
            ".pack" => {
                count(1, 5)?;
                let region = match get(0)?.to_ascii_lowercase().as_str() {
                    "fixed" => PackRegion::Fixed,
                    "dmc" => PackRegion::Dmc,
                    "switch" => PackRegion::Switch,
                    "switch_a" => PackRegion::SwitchA,
                    "chr" => PackRegion::Chr,
                    "zp" => PackRegion::Zp,
                    "ram" => PackRegion::Ram,
                    "xram" => PackRegion::Xram,
                    _ => {
                        return Err(
                            "expected .pack fixed, dmc, switch, switch_a, chr, zp, ram or xram"
                                .into(),
                        );
                    }
                };
                let mut args = &fields[1..];
                let discard = args
                    .last()
                    .is_some_and(|s| s.eq_ignore_ascii_case("discard"));
                if discard {
                    args = &args[..args.len() - 1];
                }
                let page = args.last().is_some_and(|s| s.eq_ignore_ascii_case("page"));
                if page {
                    args = &args[..args.len() - 1];
                }
                let mut bank = None;
                if let Some((key, value)) = args.last().and_then(|s| s.split_once('='))
                    && key.trim_end().eq_ignore_ascii_case("bank")
                    && !value.starts_with('=')
                {
                    bank = Some(
                        usize::try_from(self.number(value)?)
                            .map_err(|_| ".pack requires a nonnegative bank number")?,
                    );
                    args = &args[..args.len() - 1];
                }
                let alignment = match args {
                    [] if region == PackRegion::Dmc => 64,
                    [] => 1,
                    [n] => self.number(n)?,
                    _ => {
                        return Err(
                            "expected .pack region[,alignment][,bank=N][,page][,discard]".into(),
                        );
                    }
                };
                let alignment =
                    usize::try_from(alignment).map_err(|_| ".pack requires positive alignment")?;
                self.push(Kind::Pack(PackSpec {
                    region,
                    alignment,
                    bank,
                    page,
                    discard,
                }))?;
            }
            ".retain" => {
                count(1, usize::MAX)?;
                for label in fields {
                    if !valid_name(label) {
                        return Err(".retain requires one or more names".into());
                    }
                    self.push(Kind::Retain(scoped(label, &self.scope)))?;
                }
            }
            ".endpack" => {
                count(0, 0)?;
                self.push(Kind::EndPack)?;
            }
            ".bank" | ".chr" => {
                count(1, 2)?;
                let bank = self.expr(get(0)?)?;
                let addr = fields.get(1).map(|s| self.expr(s)).transpose()?;
                self.push(if name == ".bank" {
                    Kind::Bank(bank, addr)
                } else {
                    Kind::Chr(bank, addr)
                })?;
            }
            ".mapsegment" => self.map_segment(&fields)?,
            ".segment" | ".code" | ".zeropage" | ".bss" | ".rodata" => {
                let seg = if name == ".segment" {
                    count(1, 1)?;
                    rest
                } else {
                    count(0, 0)?;
                    &name[1..]
                };
                self.select_segment(seg)?;
            }
            ".vectors" => {
                count(3, 3)?;
                self.push(Kind::Vectors([
                    self.expr(get(0)?)?,
                    self.expr(get(1)?)?,
                    self.expr(get(2)?)?,
                ]))?
            }
            ".chrselect" | ".prgselect" => {
                let ux = name == ".prgselect";
                let args = if ux { 2 } else { 1 };
                count(args, args)?;
                if self.config.mapper != if ux { 2 } else { 3 } {
                    return Err(if ux {
                        ".prgselect requires UxROM"
                    } else {
                        ".chrselect requires CNROM"
                    }
                    .into());
                }
                self.push(Kind::BankSelect {
                    bank: self.expr(get(0)?)?,
                    shadow: if ux { Some(self.expr(get(1)?)?) } else { None },
                    policy: self.options.local_policy(false),
                })?;
            }
            ".farcall" => {
                count(2, 3)?;
                let target = get(0)?;
                if !valid_name(target) {
                    return Err(".farcall requires a target label".into());
                }
                let mode = fields
                    .get(2)
                    .map(|s| self.number(s))
                    .transpose()?
                    .unwrap_or(0);
                if !matches!(self.config.mapper, 1 | 2 | 4 | 12 | 21) {
                    return Err(
                        ".farcall requires an MMC1, UxROM, MMC3, SL-5020B or VRC4a target".into(),
                    );
                }
                if mode != 0 && !(matches!(self.config.mapper, 4 | 12) && mode == 0x80) {
                    return Err(
                        "only the optional MMC3 CHR inversion bit ($80) is supported".into(),
                    );
                }
                self.push(Kind::FarCall {
                    target: scoped(target, &self.scope),
                    shadow: self.expr(get(1)?)?,
                    mapper: self.config.mapper,
                    mode: mode as u8,
                })?
            }
            ".res" | ".fill" | ".align" => {
                count(1, 2)?;
                let view = if let Some((owner, used)) = &mut self.view {
                    if name != ".res" || fields.len() != 1 {
                        return Err("use only uninitialized .res declarations in .ramview".into());
                    }
                    *used = true;
                    Some(owner.clone())
                } else {
                    None
                };
                self.push(Kind::Reserve {
                    view,
                    size: self.expr(get(0)?)?,
                    fill: fields
                        .get(1)
                        .map(|s| self.expr(s))
                        .transpose()?
                        .unwrap_or(Expr::constant(0)),
                    align: name == ".align",
                })?
            }
            ".assert" => {
                count(1, 3)?;
                self.push(Kind::Assert(
                    self.expr(get(0)?)?,
                    fields.last().unwrap().trim_matches('"').into(),
                ))?
            }
            ".budget" => {
                count(1, 1)?;
                self.push(Kind::Budget(self.expr(rest)?))?
            }
            ".endbudget" => {
                count(0, 0)?;
                self.push(Kind::EndBudget)?
            }
            ".opcodes" => {
                count(1, 1)?;
                self.options.policies = inherited.policies;
                if rest != "default" {
                    let requested: Policy = rest.parse()?;
                    self.options.policies |= 1 << (requested as u8);
                }
            }
            ".explicit" => {
                count(0, 0)?;
                if self.in_explicit {
                    return Err("nested .explicit".into());
                }
                self.in_explicit = true;
                self.before_explicit = self.options;
                self.explicit = true
            }
            ".endexplicit" => {
                count(0, 0)?;
                if !self.in_explicit || parent_explicit {
                    return Err("unmatched .endexplicit".into());
                }
                self.in_explicit = false;
                self.options = self.before_explicit;
                self.explicit = self.origin
            }
            ".exact" => {
                count(1, 1)?;
                self.options.exact = match rest {
                    "on" => true,
                    "off" => inherited.exact,
                    _ => return Err("expected .exact on or .exact off".into()),
                }
            }
            ".opcode" => {
                count(1, 2)?;
                let byte =
                    u8::try_from(self.number(get(0)?)?).map_err(|_| "opcode must be in 0..255")?;
                let operand = fields.get(1).map(|s| self.expr(s)).transpose()?;
                self.emit(byte, operand, None, true)?
            }
            ".export" | ".exportzp" | ".import" | ".importzp" | ".global" | ".globalzp" => {
                if self.namespace.is_some() {
                    return Err("put linkage declarations outside .proc and .scope".into());
                }
                count(1, usize::MAX)?;
                self.declare(name, &fields)?;
            }
            ".forceimport" => {
                count(1, usize::MAX)?;
                for symbol in fields {
                    if !valid_name(symbol)
                        || symbol.starts_with(['.', '@'])
                        || archive::macro_local(symbol)
                    {
                        return Err(".forceimport requires global symbols".into());
                    }
                    self.push(Kind::Retain(symbol.to_owned()))?;
                }
            }
            ".macpack" => {
                count(1, 1)?;
                if !rest.eq_ignore_ascii_case("longbranch") {
                    return Err("only .macpack longbranch is supported. Include source definitions for other macros".into());
                }
                if self.macros.keys().any(|id| compat::jump(id).is_some()) {
                    return Err(".macpack longbranch conflicts with an existing macro".into());
                }
                self.options.longbranch = true;
            }
            ".setcpu" => {
                count(1, 1)?;
                if rest != "\"6502\"" {
                    return Err("only .setcpu \"6502\" is supported. Select undocumented encodings via the opcode policy".into());
                }
            }
            ".inesprg" | ".ineschr" | ".inesmap" | ".inesmir" | ".inesbat" => {
                return Err(format!(
                    "{head} is unsupported. Set the cartridge layout in Forge.toml or the build options"
                ));
            }
            _ => return Err(format!("unknown directive {head}")),
        }
        Ok(())
    }

    fn equate(&mut self, id: &str, value: &str) -> Result<(), String> {
        let name = self.register(id)?;
        let expr = self.expr(value)?;
        if let Ok(v) = self.early_value(&expr) {
            self.values.insert(name.clone(), v);
        }
        self.push(Kind::Equ(name, expr))?;
        Ok(())
    }

    fn emit(
        &mut self,
        byte: u8,
        operand: Option<Expr>,
        short: Option<u8>,
        exact: bool,
    ) -> Result<(), String> {
        if (opcode(byte).len > 1) != operand.is_some() {
            return Err(format!("wrong operand count for opcode ${byte:02X}"));
        }
        let policy = self.options.local_policy(self.explicit);
        check_policy(self.config, policy, byte, self.explicit)?;
        self.push(Kind::Instruction {
            byte,
            operand,
            short,
            explicit: self.explicit,
            policy,
            exact: exact || self.options.exact,
            longbranch: None,
        })?;
        Ok(())
    }

    fn instruction(&mut self, head: &str, operand: &str) -> Result<(), String> {
        use Mode::*;
        if self.options.longbranch
            && let Some(byte) = compat::jump(head)
        {
            return self.emit_jump(byte, operand);
        }
        let (head, selected) = if let Some((name, raw)) = head.split_once('@') {
            (
                name,
                Some(u8::try_from(self.number(raw)?).map_err(|_| "opcode outside byte range")?),
            )
        } else {
            (head, None)
        };
        let (head, width) = if let Some((name, width)) = head.split_once('.') {
            (
                name,
                Some(match width.to_ascii_lowercase().as_str() {
                    "b" | "zp" => 1,
                    "w" | "abs" => 2,
                    _ => return Err("use .b for zero page or .w for absolute".into()),
                }),
            )
        } else {
            (head, None)
        };
        // The ca65 address-size override is part of the operand. Keep
        // explicit opcode/width consistency checks common to both spellings.
        let (operand, width) = if let Some((prefix, rest)) = operand.split_once(':')
            && !rest.starts_with(':')
            && (prefix.eq_ignore_ascii_case("a") || prefix.eq_ignore_ascii_case("z"))
        {
            if width.is_some() || rest.trim().is_empty() {
                return Err("specify one address width followed by a direct operand".into());
            }
            (
                rest.trim_start(),
                Some(if prefix.eq_ignore_ascii_case("z") {
                    1
                } else {
                    2
                }),
            )
        } else {
            (operand, width)
        };
        let encodings = forge_isa::encodings(head);
        let find = |mode| encodings.and_then(|row| row.get(mode));
        let (mode, expr) = if operand.is_empty() {
            (if find(Acc).is_some() { Acc } else { Imp }, None)
        } else if operand.eq_ignore_ascii_case("A") && find(Acc).is_some() {
            (Acc, None)
        } else if let Some(immediate) = operand.strip_prefix('#') {
            (Imm, Some(immediate))
        } else if find(Rel).is_some() {
            (Rel, Some(operand))
        } else if !operand.contains([',', '(', ')', '\'', '"']) {
            (Abs, Some(operand))
        } else {
            let fields = args(operand)?;
            if fields.is_empty() || fields.len() > 2 {
                return Err("expected a single address and optional index".into());
            }
            let arg = fields[0];
            let index = fields
                .get(1)
                .map(|s| s.to_ascii_uppercase())
                .unwrap_or_default();
            if let Some(inner) = arg.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
                let inside = args(inner)?;
                match (inside.as_slice(), index.as_str()) {
                    ([a], "Y") => (IndY, Some(*a)),
                    ([a], "") if head.eq_ignore_ascii_case("JMP") => (Ind, Some(*a)),
                    ([a, x], "") if x.eq_ignore_ascii_case("X") => (IndX, Some(*a)),
                    ([_], "") if width.is_some() => (Abs, Some(arg)),
                    ([_], "") => return Err("this CPU only supports unindexed indirect addressing for JMP. Use .b or .w for a grouped direct expression".into()),
                    _ => return Err("invalid indirect operand".into()),
                }
            } else {
                (
                    match index.as_str() {
                        "" => Abs,
                        "X" => AbsX,
                        "Y" => AbsY,
                        _ => return Err("index must be X or Y".into()),
                    },
                    Some(arg),
                )
            }
        };
        let operand = expr.map(|e| self.expr(e)).transpose()?;
        if width.is_some() && mode.zero_page().is_none() {
            return Err(
                "address width suffix requires direct zero-page or absolute addressing".into(),
            );
        }
        let mut short = None;
        let op = if let Some(b) = selected {
            let op = opcode(b);
            if !op.matches(head) || !(op.mode == mode || Some(op.mode) == mode.zero_page()) {
                return Err(format!(
                    "encoding ${b:02X} is not {} in that mode",
                    head.to_ascii_uppercase()
                ));
            }
            if width.is_some_and(|w| op.len != w + 1) {
                return Err("address width suffix conflicts with explicit encoding".into());
            }
            Some(op)
        } else if let Some(zp) = mode.zero_page() {
            let digits = expr
                .and_then(|s| s.strip_prefix('$'))
                .filter(|s| s.chars().all(|c| c.is_ascii_hexdigit()))
                .map(str::len);
            let width = width.or(match digits {
                Some(1 | 2) if find(zp).is_some() => Some(1),
                Some(3 | 4) => Some(2),
                _ => None,
            });
            match width {
                Some(1) => find(zp),
                Some(2) => find(mode),
                _ if find(mode).is_none() => find(zp),
                _ => {
                    short = find(zp).map(|op| op.byte);
                    find(mode)
                }
            }
        } else {
            find(mode)
        }
        .ok_or_else(|| {
            format!(
                "no encoding of {} with {mode:?} addressing",
                head.to_ascii_uppercase()
            )
        })?;
        self.emit(op.byte, operand, short, selected.is_some())
    }
}
