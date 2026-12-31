//! Scalar memory effects for typed routines. This analysis requires a closed
//! unit without arbitrary pointers, native code or register aliases to RAM.
//! Interrupt contexts are propagated by lowering, including all callees.
//! An interrupt can observe RAM through OAM DMA without reading it in AXIR.
use super::*;

#[derive(Default)]
pub(super) struct Access {
    pub interrupt: BTreeSet<String>,
    pub changed_by_interrupt: BTreeSet<String>,
    pub dma: bool,
    pub dma_pages: BTreeSet<u8>,
    pub interrupt_pages: BTreeSet<u8>,
    // Missing entries mean "may write anything". Cap both walks and sets
    // so large projects can safely lose precision without a quadratic pass.
    writes: BTreeMap<String, BTreeSet<String>>,
}
impl Access {
    pub fn analyze(ir: &Ir, calls: bool) -> Self {
        let mut result = Self::default();
        // Source effects include pre-inlining callees. Shared storage is
        // global, lexical and ABI slots cannot cross interrupt contexts.
        let mut direct = BTreeMap::new();
        for r in &ir.routines {
            let row = &ir.resources[&r.name];
            direct.insert(r.name.as_str(), &row.writes);
            result.dma_pages.extend(&row.dma_ram_pages);
            if r.context == 1 {
                continue;
            }
            result
                .changed_by_interrupt
                .extend(row.writes.iter().cloned());
            for name in row.reads.iter().chain(&row.writes) {
                if ir.symbols[name].ordinary() {
                    result.interrupt.insert(name.clone());
                }
            }
            result.dma |= row.oam_dma;
            result.interrupt_pages.extend(&row.dma_ram_pages);
        }
        if !calls {
            return result;
        }
        for r in &ir.routines {
            if let Some(set) = transitive(&r.name, &direct, &ir.call_graph) {
                result.writes.insert(r.name.clone(), set);
            }
        }
        result
    }
    pub fn invalidate<V>(
        &self,
        callee: &str,
        env: &mut BTreeMap<String, V>,
        syms: &BTreeMap<String, Symbol>,
    ) -> usize {
        let Some(writes) = self.writes.get(callee) else {
            env.clear();
            return 0;
        };
        // Calling convention storage and lexical slots may be shared.
        env.retain(|name, _| {
            matches!(syms[name].kind.as_str(), "zp" | "ram") && !writes.contains(name)
        });
        env.len()
    }
}

fn transitive<'a>(
    root: &'a str,
    direct: &BTreeMap<&str, &BTreeSet<String>>,
    calls: &'a BTreeMap<String, BTreeSet<String>>,
) -> Option<BTreeSet<String>> {
    let mut work = vec![root];
    let mut seen = BTreeSet::new();
    let mut writes = BTreeSet::new();
    let mut fuel = 256usize;
    while let Some(name) = work.pop() {
        if !seen.insert(name) {
            continue;
        }
        let children = calls.get(name)?;
        let set = direct.get(name)?;
        fuel = fuel.checked_sub(1 + children.len() + set.len())?;
        work.extend(children.iter().map(String::as_str));
        writes.extend(set.iter().cloned());
        if writes.len() > 64 {
            return None;
        }
    }
    Some(writes)
}
