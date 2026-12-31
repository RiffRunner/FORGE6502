//! Fold a single NES controller bit into a private byte. A serial read
//! consumes a bit even when none of its result is used.
use super::*;

#[derive(Default)]
pub(super) struct Serial {
    blocked: Option<BTreeSet<u8>>,
}

impl Serial {
    pub(super) fn analyze(p: &Program, ir: &Ir) -> Self {
        // The old expression saves A on the stack and spills its RHS to ZP.
        // Their contents must not be exposed by DMA or opaque code. Unlike
        // promoting a global to a register, we need exclusion of indirect
        // accesses only in code that can run *between* these instructions.
        if p.vectors.is_some() || !p.assembly.is_empty() || !ir.imports.is_empty() {
            return Self::default();
        }
        let mut pages = BTreeSet::new();
        for r in &ir.routines {
            let Some(e) = ir.resources.get(&r.name) else {
                return Self::default();
            };
            if flow::raw(&r.body)
                || !e.indexed_bus_reads.is_empty()
                || r.context != 1 && (!e.unresolved.is_empty() || e.dynamic_ram_store)
            {
                return Self::default();
            }
            pages.extend(&e.dma_ram_pages);
        }
        if pages.contains(&0) || pages.contains(&1) {
            return Self::default();
        }
        Self {
            blocked: Some(pages),
        }
    }
}

impl Gen<'_> {
    pub(super) fn read_serial_bit(&mut self, dst: &str, v: &Value) -> bool {
        let Some(blocked) = &self.serial.blocked else {
            return false;
        };
        let s = &self.ir.symbols[dst];
        if self.opt == Opt::O0
            || !self.foreground
            || s.kind != "local"
            || s.ty != Ty::U8
            || s.on_page(blocked)
        {
            return false;
        }
        let Node::Binary(or, left, right) = &v.node else {
            return false;
        };
        let Node::Binary(shl, byte, shift) = &left.node else {
            return false;
        };
        let Node::Binary(and, input, mask) = &right.node else {
            return false;
        };
        let Node::Read(port, None) = &input.node else {
            return false;
        };
        let source = &self.ir.symbols[port];
        if or != "|"
            || shl != "<<"
            || and != "&"
            || !matches!(&byte.node, Node::Read(n,None) if n == dst)
            || shift.imm() != Some(1)
            || mask.imm() != Some(1)
            || source.kind != "reg"
            || source.ty != Ty::U8
            || !matches!(source.addr, Some(0x4016 | 0x4017))
        {
            return false;
        }
        // LSR moves exactly D0 to carry. ROL uses that carry and writes
        // the old byte, then the result, to ordinary internal RAM only.
        self.op("lda", self.addr(port, 0));
        self.ins("lsr a");
        self.op("rol", self.addr(dst, 0));
        let abs = u32::from(s.addr.unwrap() >= 256);
        self.change("controller bit through carry", 16 + abs, 10 + abs);
        true
    }
}
