//! Deterministic archive and opt-in packed-section reachability. An unused
//! section must not pull another member into a link through an inactive edge.
use super::*;
use std::borrow::Cow;
use std::collections::{BTreeSet, VecDeque};
use std::ops::Range;
mod audit;
pub use audit::{
    BudgetAudit, BudgetCall, BudgetFarcall, ConstraintAudit, JointAudit, LinkAudit, LinkTrigger,
    MemberAudit, PlacementAudit, PlacementCost, RoutineAudit, SectionAudit, SlideAudit,
    link_executable_with_search, link_executable_with_search_checked,
    link_executable_with_search_profiled, link_with_audit, link_with_search,
    link_with_search_checked, link_with_search_profiled,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Library {
    pub version: u32,
    #[serde(deserialize_with = "limits::bounded_vec::<_,_,4096>")]
    pub objects: Vec<Object>,
}
impl Library {
    pub fn new(objects: Vec<Object>) -> Self {
        Self {
            version: 1,
            objects,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Relocation {
    pub file: String,
    pub line: usize,
    pub symbol: String,
    pub kind: String,
}

// %%foo has always expanded to __macroN_foo within an object. The counter
// restarts for each translation unit, so the generated names must be private
// when independently assembled units share a link.
pub(crate) fn macro_local(name: &str) -> bool {
    name.strip_prefix("__macro")
        .and_then(|s| s.split_once('_'))
        .is_some_and(|(n, _)| !n.is_empty() && n.as_bytes().iter().all(u8::is_ascii_digit))
}

impl Object {
    fn has_macro_labels(&self) -> bool {
        self.nodes.iter().any(
            |node| matches!(&node.kind,Kind::Label(name)|Kind::Equ(name,_) if macro_local(name)),
        )
    }

    /// Rewrite only units that actually declare macro-local symbols. Keep
    /// the seven-byte prefix length to preserve validated IR size limits.
    fn in_unit(&self, prefix: &str) -> Cow<'_, Self> {
        let mut unit = self.clone();
        let qualify = |name: &mut String| {
            if macro_local(name) {
                name.replace_range(..7, prefix);
            }
        };
        Self::rename_nodes(&mut unit.nodes, qualify);
        Cow::Owned(unit)
    }
    pub(crate) fn rename_nodes(nodes: &mut [Node], qualify: impl Fn(&mut String) + Copy) {
        let expr = |e: &mut Expr| e.map_names(qualify, true);
        for node in nodes {
            match &mut node.kind {
                Kind::Label(name) | Kind::Retain(name) => qualify(name),
                Kind::Equ(name, e) => {
                    qualify(name);
                    expr(e);
                }
                Kind::FarCall { target, shadow, .. } => {
                    qualify(target);
                    expr(shadow);
                }
                Kind::BankSelect { bank, shadow, .. } => {
                    expr(bank);
                    if let Some(e) = shadow {
                        expr(e);
                    }
                }
                Kind::Instruction { operand, .. } => {
                    if let Some(e) = operand {
                        expr(e)
                    }
                }
                Kind::Data { exprs, .. } => exprs.iter_mut().for_each(expr),
                Kind::Vectors(fields) => fields.iter_mut().for_each(expr),
                Kind::Reserve { size, fill, .. } => {
                    expr(size);
                    expr(fill);
                }
                Kind::Org(e) | Kind::Assert(e, _) | Kind::Budget(e) => expr(e),
                Kind::Bank(bank, addr) | Kind::Chr(bank, addr) => {
                    expr(bank);
                    if let Some(e) = addr {
                        expr(e)
                    }
                }
                Kind::Bytes(_)
                | Kind::Slide { .. }
                | Kind::Segment(_)
                | Kind::Mapped(_)
                | Kind::PushSegment
                | Kind::PrgFill(_)
                | Kind::PopSegment
                | Kind::Pack(_)
                | Kind::EndPack
                | Kind::EndBudget => (),
            }
        }
    }
    /// Rewrite locations before persisting an object, e.g. from generated
    /// assembly back to AXIOM. Returning None preserves the original node.
    pub fn map_locations(
        &mut self,
        mut f: impl FnMut(&str, usize, usize) -> Option<(String, usize, usize)>,
    ) {
        for node in &mut self.nodes {
            let source = &mut node.source;
            if let Some((file, line, column)) = f(&source.file, source.line, source.column) {
                *source = Source { file, line, column };
            }
        }
    }

    pub fn exports(&self) -> BTreeSet<&str> {
        self.nodes
            .iter()
            .filter_map(|n| match &n.kind {
                Kind::Label(name) | Kind::Equ(name, _) if !macro_local(name) => Some(name.as_str()),
                _ => None,
            })
            .collect()
    }
    /// Validate structural bounds without requiring symbols or a target.
    pub fn validate(&self) -> Result<(), Error> {
        limits::validate_objects(
            std::iter::once(self),
            &Source {
                file: "<object>".into(),
                line: 1,
                column: 1,
            },
        )
    }
    /// Inspect the number of references without copying paths or names.
    pub fn relocation_count(&self) -> usize {
        let mut count = 0;
        self.visit_relocations(|_, _, _| count += 1);
        count
    }
    /// Valid object references. A malformed object yields an empty list.
    /// Use checked_relocations to preserve structural diagnostics.
    pub fn relocations(&self) -> Vec<Relocation> {
        self.checked_relocations().unwrap_or_default()
    }
    /// Check the aggregate path duplication budget before allocating a list.
    pub fn checked_relocations(&self) -> Result<Vec<Relocation>, Error> {
        self.validate()?;
        let mut out = vec![];
        self.visit_relocations(|source, kind, symbol| {
            out.push(Relocation {
                file: source.file.clone(),
                line: source.line,
                symbol: symbol.into(),
                kind: kind.into(),
            });
        });
        Ok(out)
    }
    fn visit_relocations(&self, mut visit: impl FnMut(&Source, &str, &str)) {
        Self::visit_nodes(&self.nodes, &mut visit);
    }
    pub(crate) fn visit_nodes<'a>(
        nodes: &'a [Node],
        mut visit: impl FnMut(&'a Source, &'static str, &'a str),
    ) {
        for n in nodes {
            let mut add = |kind: &'static str, e: &'a Expr| {
                for name in e.symbols() {
                    visit(&n.source, kind, name);
                }
            };
            match &n.kind {
                Kind::Equ(_, e) => add("constant", e),
                Kind::Retain(name) => visit(&n.source, "retain", name),
                Kind::FarCall { target, shadow, .. } => {
                    add("shadow", shadow);
                    visit(&n.source, "farcall", target);
                }
                Kind::BankSelect { bank, shadow, .. } => {
                    if let Some(e) = shadow {
                        add("shadow", e);
                        add("prgselect", bank);
                    } else {
                        add("chrselect", bank);
                    }
                }
                Kind::Instruction {
                    byte,
                    operand: Some(e),
                    ..
                } => add(
                    match opcode(*byte).mode {
                        Mode::Rel => "relative",
                        Mode::Imm => "immediate",
                        Mode::Ind | Mode::Abs | Mode::AbsX | Mode::AbsY => "address",
                        _ => "zero_page",
                    },
                    e,
                ),
                Kind::Data { exprs, width } => {
                    for e in exprs {
                        add(if *width == 1 { "byte" } else { "word" }, e)
                    }
                }
                Kind::Reserve {
                    size, fill, view, ..
                } => {
                    add("size", size);
                    add("fill", fill);
                    if let Some(owner) = view {
                        visit(&n.source, "ram_view", owner);
                    }
                }
                Kind::Org(e) => add("origin", e),
                Kind::Bank(bank, addr) | Kind::Chr(bank, addr) => {
                    add("bank", bank);
                    if let Some(e) = addr {
                        add("address", e)
                    }
                }
                Kind::Vectors(exprs) => {
                    for e in exprs {
                        add("vector", e)
                    }
                }
                Kind::Assert(e, _) => add("assertion", e),
                Kind::Budget(e) => add("budget", e),
                _ => {}
            }
        }
    }
    pub fn imports(&self) -> BTreeSet<String> {
        let names = self.exports();
        let mut imports = BTreeSet::new();
        self.visit_relocations(|_, _, name| {
            if !macro_local(name) && !names.contains(name) && !imports.contains(name) {
                imports.insert(name.into());
            }
        });
        imports
    }
}

/// Link the roots plus the transitive closure of referenced archive members.
/// For multiple definitions across libraries the first match wins. Defining
/// the same name in two selected objects remains a duplicate-symbol error.
pub fn link_with_libraries(
    objects: &[Object],
    libraries: &[Library],
    cfg: &Config,
) -> Result<Image, Error> {
    link_with_selection(objects, libraries, cfg).map(|(image, _)| image)
}

/// Zero-based (input library index, object index within that library) pairs
/// in actual extraction order. Root objects are always linked, and omitted.
pub type SelectedMembers = Vec<(usize, usize)>;

/// The caller's check and extraction order are immutable throughout search.
/// A borrow here avoids copying metadata and spans across each replay.
pub(crate) type Constraint<'a> = dyn Fn(&Image, &[(usize, usize)]) -> Result<(), Error> + 'a;
#[derive(Clone, Copy)]
pub(crate) struct Validation<'a> {
    pub check: &'a Constraint<'a>,
    pub profile: Option<&'a PlacementProfile>,
}
pub(crate) type SelectedConstraint<'a> = (Validation<'a>, &'a [(usize, usize)]);

/// Use these member identities when propagating sidecar constraints or debug
/// information. A duplicate export in a dead archive member is not selected.
pub fn link_with_selection(
    objects: &[Object],
    libraries: &[Library],
    cfg: &Config,
) -> Result<(Image, SelectedMembers), Error> {
    resolve(objects, libraries, cfg, true)
}

#[derive(Clone, Copy)]
struct Request<'a> {
    unit: usize,
    symbol: &'a str,
    at: &'a Source,
    kind: &'static str,
}

struct Section<'a> {
    object: usize,
    range: Range<usize>,
    activated_by: Option<Request<'a>>,
}

#[derive(Default)]
struct Closure<'a> {
    selected: Vec<&'a Object>,
    sections: Vec<Section<'a>>,
    defined: BTreeMap<&'a str, (Option<usize>, &'a Source)>,
    pending: VecDeque<Request<'a>>,
}

impl<'a> Closure<'a> {
    fn include(&mut self, object: &'a Object) -> Result<(), Error> {
        let mut section = None;
        let mut roots = BTreeMap::new();
        let unit = self.selected.len();
        for (i, node) in object.nodes.iter().enumerate() {
            match &node.kind {
                Kind::Pack(spec) if spec.discard => {
                    section = Some(self.sections.len());
                    self.sections.push(Section {
                        object: self.selected.len(),
                        range: i..i,
                        activated_by: None,
                    });
                }
                Kind::EndPack => {
                    if let Some(id) = section.take() {
                        self.sections[id].range.end = i + 1;
                    }
                }
                Kind::Label(name) | Kind::Equ(name, _) => {
                    let name = name.as_str();
                    if let Some((_, prior)) = self.defined.insert(name, (section, &node.source)) {
                        return Err(node.source.err(
                            "E3106",
                            format!(
                                "duplicate symbol '{name}', first defined at {}:{}",
                                prior.file, prior.line
                            ),
                        ));
                    }
                    // The linker can infer these roots even without .vectors.
                    if section.is_some() && matches!(name, "reset" | "nmi" | "irq") {
                        roots.entry(name).or_insert(Request {
                            unit,
                            symbol: name,
                            at: &node.source,
                            kind: "vector_root",
                        });
                    }
                }
                _ => (),
            }
            if section.is_none() {
                Object::visit_nodes(std::slice::from_ref(node), |at, kind, symbol| {
                    let request = Request {
                        unit,
                        at,
                        kind,
                        symbol,
                    };
                    let record = roots.entry(symbol).or_insert(request);
                    // A concrete use explains more than a conventional vector name.
                    if record.kind == "vector_root" {
                        *record = request;
                    }
                });
            }
        }
        self.selected.push(object);
        self.pending.extend(roots.into_values());
        Ok(())
    }
    fn activate(&mut self, request: Request<'a>) {
        if let Some(&(Some(id), _)) = self.defined.get(request.symbol) {
            let section = &mut self.sections[id];
            if section.activated_by.is_some() {
                return;
            }
            section.activated_by = Some(request);
            let nodes = &self.selected[section.object].nodes[section.range.clone()];
            let mut refs = BTreeMap::new();
            Object::visit_nodes(nodes, |at, kind, symbol| {
                refs.entry(symbol).or_insert(Request {
                    unit: section.object,
                    at,
                    kind,
                    symbol,
                });
            });
            self.pending.extend(refs.into_values());
        }
    }
}

pub(crate) fn resolve(
    objects: &[Object],
    libraries: &[Library],
    cfg: &Config,
    allow_fragments: bool,
) -> Result<(Image, SelectedMembers), Error> {
    resolve_inner(objects, libraries, cfg, allow_fragments, None, None)
}

fn resolve_inner(
    objects: &[Object],
    libraries: &[Library],
    cfg: &Config,
    allow_fragments: bool,
    mut audit: Option<&mut LinkAudit>,
    check: Option<Validation<'_>>,
) -> Result<(Image, SelectedMembers), Error> {
    let source = Source {
        file: "<archive>".into(),
        line: 1,
        column: 1,
    };
    if objects.len() > 4096 {
        return Err(source.err("E3100", "object count limit exceeded"));
    }
    let direct = libraries.is_empty()
        && (objects.len() <= 1 || !objects.iter().any(Object::has_macro_labels))
        && !objects
            .iter()
            .flat_map(|o| &o.nodes)
            .any(|n| matches!(&n.kind,Kind::Pack(spec) if spec.discard));
    if direct && audit.is_none() && check.is_none() {
        let image = layout::link_selected(objects.iter(), cfg, allow_fragments, &[], None, None)?;
        return Ok((image, vec![]));
    }
    // The object limit alone does not bound a collection of empty archives.
    if libraries.len() > 4096 {
        return Err(source.err("E3100", "library count limit exceeded"));
    }
    limits::validate_objects(
        objects
            .iter()
            .chain(libraries.iter().flat_map(|lib| &lib.objects)),
        &source,
    )?;
    let inputs = objects
        .iter()
        .chain(libraries.iter().flat_map(|lib| &lib.objects));
    let mut units: Vec<_> = inputs.clone().map(Cow::Borrowed).collect();
    if !direct && inputs.clone().any(Object::has_macro_labels) {
        // Include unresolved references as well as definitions. Otherwise
        // another unit can accidentally import a generated private label by
        // spelling the linker's chosen name.
        let mut taken = BTreeSet::new();
        let mut note = |name: &str| {
            if let Some(hex) = name.strip_prefix('_').and_then(|s| s.get(..6))
                && let Ok(id) = u32::from_str_radix(hex, 16)
            {
                taken.insert(id);
            }
        };
        for object in inputs.clone() {
            for n in &object.nodes {
                if let Kind::Equ(name, _) | Kind::Label(name) = &n.kind {
                    note(name);
                }
            }
            object.visit_relocations(|_, _, name| note(name));
        }
        let mut fresh = (0..=0xff_ffff).filter(|id| !taken.contains(id));
        for (slot, object) in units.iter_mut().zip(inputs) {
            if object.has_macro_labels() {
                let id = fresh
                    .next()
                    .ok_or_else(|| source.err("E3100", "private macro name space exhausted"))?;
                *slot = object.in_unit(&format!("_{id:06X}"));
            }
        }
    }
    let mut slot = objects.len();
    let mut index = BTreeMap::new();
    if let Some(log) = audit.as_deref_mut() {
        log.roots = objects.iter().map(|o| o.name.clone()).collect();
    }
    for (lib, archive) in libraries.iter().enumerate() {
        if archive.version != 1 {
            return Err(Error {
                code: "E3100".into(),
                file: "<archive>".into(),
                line: 1,
                column: 1,
                message: "unsupported library format".into(),
            });
        }
        for (id, member) in archive.objects.iter().enumerate() {
            if let Some(log) = audit.as_deref_mut() {
                log.members.push(MemberAudit {
                    library: lib,
                    member: id,
                    name: member.name.clone(),
                    unit: None,
                    trigger: None,
                });
            }
            for name in member.exports() {
                index.entry(name).or_insert((lib, id, slot));
            }
            slot += 1;
        }
    }
    let mut closure = Closure::default();
    for object in &units[..objects.len()] {
        closure.include(object)?;
    }
    let mut chosen = vec![];
    while let Some(request) = closure.pending.pop_front() {
        if !closure.defined.contains_key(request.symbol)
            && let Some(&(lib, id, slot)) = index.get(request.symbol)
        {
            if let Some(log) = audit.as_deref_mut() {
                let entry = &mut log.members[slot - objects.len()];
                entry.unit = Some(closure.selected.len());
                entry.trigger = Some(request.into());
            }
            closure.include(&units[slot])?;
            chosen.push((lib, id));
        }
        closure.activate(request);
    }
    if let Some(log) = audit.as_deref_mut() {
        log.describe(&closure);
    }
    let mut skipped = vec![Vec::new(); closure.selected.len()];
    for section in closure.sections {
        if section.activated_by.is_none() {
            skipped[section.object].push(section.range);
        }
    }
    Ok((
        layout::link_selected(
            closure.selected.into_iter(),
            cfg,
            allow_fragments,
            &skipped,
            audit,
            check.map(|validate| (validate, chosen.as_slice())),
        )?,
        chosen,
    ))
}
