//! Source-level memory effects. Analyze the original, typed program before
//! rewriting. Calls are checked through a bounded walk of the call graph.
//! A missing effect or a partial summary is never permission to optimize.
use super::*;
mod scan;
use scan::scan;

/// Accesses to named, externally visible source objects. Does not include
/// compiler temporaries, instruction fetch, stack, DMA source or reactions
/// inside the device receiving a write.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Resources {
    pub reads: BTreeSet<String>,
    pub writes: BTreeSet<String>,
    pub indexed_bus_reads: BTreeSet<String>,
    /// A dynamic write may escape its declared allocation when index
    /// checking is disabled. Used by the private serial-shift selector.
    #[serde(skip)]
    pub(crate) dynamic_ram_store: bool,
    pub oam_dma: bool,
    pub dma_ram_pages: BTreeSet<u8>,
    pub unresolved: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub disjoint: BTreeSet<String>,
    /// A holder in this set cannot be a new operand, even if it is
    /// ordinary RAM. Includes restrictions inherited through calls.
    #[serde(skip)]
    pub(crate) write_only: BTreeSet<String>,
}

type Names = BTreeSet<String>;
const WALK_LIMIT: usize = 8192;
const UNIT_LIMIT: usize = 2_097_152;

fn list(ir: &Ir, r: &Routine, kind: &str) -> Result<Option<Names>> {
    let Some(raw) = r.attrs.get(kind) else {
        return Ok(None);
    };
    let mut names = Names::new();
    if !raw.is_empty() {
        for name in raw.split(',') {
            let admissible = ir.symbols.get(name).is_some_and(|s| {
                !matches!(s.kind.as_str(), "local" | "param" | "packed")
                    && !(s.kind == "const" && s.count.is_none())
                    && !(kind == "writes" && matches!(s.kind.as_str(), "const" | "rom"))
            });
            if !admissible || !names.insert(name.into()) {
                return err(
                    r.span,
                    "E0227",
                    format!(
                        "{} has a duplicate or invalid @{kind} resource {name:?}. Use an individually named global or packed field",
                        r.name
                    ),
                );
            }
        }
    }
    Ok(Some(names))
}

// Only CPU internal RAM, the PPU mirrors and the discrete device registers
// have an address decoder that the compiler can establish here. A mapper
// can decode arbitrary subsets of the address bits or remap physical RAM.
fn disjoint(ir: &Ir, r: &Routine, names: &Names) -> Result<()> {
    if !(2..=64).contains(&names.len()) {
        return err(r.span, "E0228", "@noalias requires 2..64 distinct globals");
    }
    let mut seen = BTreeMap::new();
    for name in names {
        let s = &ir.symbols[name];
        let bad = || {
            diag(
                r.span,
                "E0228",
                format!(
                    "cannot prove @noalias for {name}. Use internal RAM or fixed CPU and PPU register views through $4017"
                ),
            )
        };
        let base = s.addr.ok_or_else(bad)?;
        if s.ty == Ty::Ptr8 || base > 0x4017 {
            return Err(bad());
        }
        for index in 0..s.count.unwrap_or(1) {
            for byte in 0..s.ty.bytes() {
                let a = u32::from(base) + u32::from(index) * u32::from(s.stride) + u32::from(byte);
                let key = match a {
                    0..=0x1fff => a & 0x7ff,
                    0x2000..=0x3fff => 0x2000 + (a & 7),
                    0x4000..=0x4017 => a,
                    _ => return Err(bad()),
                };
                if let Some(other) = seen.insert(key, name)
                    && other != name
                {
                    return err(
                        r.span,
                        "E0228",
                        format!(
                            "@noalias fails. {name} and {other} share decoded address ${key:04X}"
                        ),
                    );
                }
            }
        }
    }
    Ok(())
}

impl Ir {
    fn traverse<'a>(
        &'a self,
        root: &'a str,
        unit: &mut usize,
        mut visit: impl FnMut(&'a str, &'a Resources) -> Result<()>,
    ) -> Result<bool> {
        let mut todo = vec![root];
        let mut seen = BTreeSet::new();
        let mut budget = WALK_LIMIT;
        while let Some(name) = todo.pop() {
            if !seen.insert(name) {
                continue;
            }
            let Some(summary) = self.resources.get(name) else {
                return Ok(false);
            };
            let children = &self.call_graph[name];
            let work = 1
                + children.len()
                + summary.reads.len()
                + summary.writes.len()
                + summary.unresolved.len();
            if work > budget || work > *unit {
                return Ok(false);
            }
            budget -= work;
            *unit -= work;
            visit(name, summary)?;
            todo.extend(children.iter().map(String::as_str));
        }
        Ok(true)
    }

    /// Union for one named routine. The disjoint list belongs only to
    /// the requested root. Separate pairwise claims cannot be unioned.
    pub fn effects(&self, name: &str) -> Option<Resources> {
        let root = self.resources.get(name)?;
        let mut result = Resources {
            disjoint: root.disjoint.clone(),
            ..Resources::default()
        };
        let mut budget = WALK_LIMIT;
        let complete = self
            .traverse(name, &mut budget, |_, s| {
                result.reads.extend(s.reads.iter().cloned());
                result.writes.extend(s.writes.iter().cloned());
                result
                    .indexed_bus_reads
                    .extend(s.indexed_bus_reads.iter().cloned());
                result.oam_dma |= s.oam_dma;
                result.dynamic_ram_store |= s.dynamic_ram_store;
                result.dma_ram_pages.extend(&s.dma_ram_pages);
                result.unresolved.extend(s.unresolved.iter().cloned());
                Ok(())
            })
            .ok()?;
        if !complete {
            result.unresolved.insert("traversal limit".into());
        }
        Some(result)
    }
}
pub(super) fn check(ir: &mut Ir, p: &Program) -> Result<()> {
    let modes = p
        .globals
        .iter()
        .filter_map(|g| g.attrs.get("access").map(|v| (g.name.as_str(), v.as_str())))
        .collect::<BTreeMap<_, _>>();
    for name in ir.imports.keys() {
        let mut row = Resources::default();
        row.unresolved.insert(format!("{name} calls native code"));
        ir.resources.insert(name.clone(), row);
    }
    for r in &ir.routines {
        let mut res = scan(ir, r, &modes)?;
        if r.attrs.contains_key("reset") {
            for (name, sym) in &ir.symbols {
                if matches!(sym.kind.as_str(), "zp" | "ram" | "sram") && !sym.init.is_empty() {
                    res.writes.insert(name.clone());
                }
            }
        }
        if r.attrs.contains_key("switch") {
            res.unresolved
                .insert(format!("{} uses mapper banking", r.name));
        }
        if let Some(names) = list(ir, r, "noalias")? {
            disjoint(ir, r, &names)?;
            res.disjoint = names;
        }
        ir.resources.insert(r.name.clone(), res);
    }
    let mut budget = UNIT_LIMIT;
    let mut protected = BTreeMap::<String, Names>::new();
    for r in &ir.routines {
        let reads = list(ir, r, "reads")?;
        let writes = list(ir, r, "writes")?;
        if reads.is_none() && writes.is_none() {
            continue;
        }
        let proved = ir.traverse(&r.name, &mut budget, |name, s| {
            if let Some(allowed) = &reads {
                protected
                    .entry(name.into())
                    .or_default()
                    .extend(s.writes.difference(allowed).cloned());
            }
            for (mode, allowed, actual) in
                [("reads", &reads, &s.reads), ("writes", &writes, &s.writes)]
            {
                if let Some(limit) = allowed
                    && let Some(n) = actual.iter().find(|n| !limit.contains(*n))
                {
                    let why = if mode == "reads" && s.indexed_bus_reads.contains(n) {
                        " including possible indexed bus reads"
                    } else {
                        ""
                    };
                    return err(
                        r.span,
                        "E0229",
                        format!("{} exceeds @{mode}. {name} {mode} {n}{why}", r.name),
                    );
                }
            }
            if let Some(why) = s.unresolved.first() {
                return err(
                    r.span,
                    "E0230",
                    format!("cannot prove the access list for {}. {why}", r.name),
                );
            }
            Ok(())
        })?;
        if !proved {
            return err(r.span, "E0230", "access summary exceeds traversal budget");
        }
    }
    for (name, protected) in protected {
        ir.resources.get_mut(&name).unwrap().write_only = protected;
    }
    Ok(())
}
