//! Shared physical source navigation for windowed and headless Probe.
//! A switched bank can change instruction identity at a fixed CPU address.
use forge_emulator::Machine;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Site {
    pub(crate) pc: u16,
    pub(crate) offset: Option<usize>,
}
impl Site {
    pub(crate) fn at(m: &Machine, pc: u16) -> Self {
        Self {
            pc,
            offset: m.prg_offset(pc),
        }
    }
    pub(crate) fn here(m: &Machine) -> Self {
        Self::at(m, m.cpu().pc)
    }
}

/// Each suspended call or interrupt keeps the last instruction in its
/// caller. A continuation after an RTS or RTI can still be the same
/// statement. Backward edges and deeper calls enter fresh statements.
#[derive(Clone, Default)]
pub(crate) struct SourcePath {
    pub(crate) previous: Option<Site>,
    callers: Vec<Option<Site>>,
}

impl SourcePath {
    pub(crate) fn align(&mut self, m: &Machine) {
        // Starting from a disk state, or attaching partway through a
        // subroutine, may give us call frames with no source observations.
        self.callers.resize(m.call_depth(), None);
    }

    pub(crate) fn retired(&mut self, m: &Machine, site: Site) {
        let depth = m.call_depth();
        // Interrupt entry occurs after the instruction retires. An RTS
        // followed by an IRQ can leave the net depth unchanged.
        let before_irq = depth.saturating_sub(usize::from(m.interrupt().is_some()));
        self.previous = Some(site);
        match before_irq.cmp(&self.callers.len()) {
            std::cmp::Ordering::Less => {
                self.previous = self.callers[before_irq];
                self.callers.truncate(before_irq);
            }
            std::cmp::Ordering::Greater => self.callers.resize(before_irq, self.previous.take()),
            std::cmp::Ordering::Equal => {}
        }
        if depth > before_irq {
            self.callers.push(self.previous.take());
        }
    }

    pub(crate) fn depth(&self) -> usize {
        self.callers.len()
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.callers.capacity() * std::mem::size_of::<Option<Site>>()
    }
}

pub(crate) fn axiom_file(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ax"))
}

/// Source maps can combine an entry path passed by an editor with native
/// separators for its includes. No filesystem lookup or suffix matching.
pub(crate) fn same_document(a: &str, b: &str) -> bool {
    a == b || a.split(['/', '\\']).eq(b.split(['/', '\\']))
}

/// A line may contain several linked instructions. Descending edges,
/// re-entry at the same PC and new call frames start a fresh occurrence.
pub(crate) fn statement_entry<T: PartialEq>(
    prev: Option<Site>,
    site: Site,
    location: impl Fn(Site) -> Option<T>,
) -> Option<T> {
    let pos = location(site)?;
    if let Some(last) = prev
        && site.pc > last.pc
        && location(last).as_ref() == Some(&pos)
    {
        return None;
    }
    Some(pos)
}
