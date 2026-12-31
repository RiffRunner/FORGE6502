use super::*;
struct Scan<'a> {
    ir: &'a Ir,
    routine: &'a str,
    modes: &'a BTreeMap<&'a str, &'a str>,
    out: Resources,
}
pub(super) fn scan(ir: &Ir, r: &Routine, modes: &BTreeMap<&str, &str>) -> Result<Resources> {
    let mut s = Scan {
        ir,
        routine: &r.name,
        modes,
        out: Resources::default(),
    };
    s.block(&r.body)?;
    Ok(s.out)
}
impl Scan<'_> {
    fn unknown(&mut self, why: &str) {
        self.out
            .unresolved
            .insert(format!("{} {why}", self.routine));
    }
    fn touch(&mut self, n: &str, i: Option<&Value>, mut write: bool, at: Span) -> Result<()> {
        let sym = &self.ir.symbols[n];
        if let Some(index) = i {
            self.value(index, at)?;
            if write
                && sym.addr.is_some_and(|a| a < 0x2000)
                && !index
                    .imm()
                    .is_some_and(|x| x >= 0 && x < i32::from(sym.count.unwrap_or(0)))
            {
                self.out.dynamic_ram_store = true;
            }
            if sym.ty == Ty::Ptr8 {
                self.unknown("dereferences an indirect address");
                // A write through a pointer reads the pointer itself.
                write = false;
            }
        }
        if matches!(sym.kind.as_str(), "param" | "local") {
            return Ok(());
        }
        let mut read = !write;
        if sym.kind == "reg" {
            if let Some(index) = i.filter(|v| v.imm().is_none()) {
                let (offset, count, _) = sym.split_index(index);
                let base = u32::from(sym.addr.unwrap()) + u32::from(offset);
                let end = (base & 255)
                    + u32::from(count - 1) * u32::from(sym.stride)
                    + u32::from(sym.ty.bytes())
                    - 1;
                if end >= 256 {
                    // For a crossing access the tentative address can fall
                    // outside this view. Do not certify a named allowlist.
                    self.unknown(&format!(
                        "can cross a page while indexing {n} and read a tentative address"
                    ));
                }
                if write || end >= 256 {
                    self.out.indexed_bus_reads.insert(n.into());
                    read = true;
                }
            }
            if let Some(&mode) = self.modes.get(n) {
                if read && mode == "write" {
                    let reason = if write {
                        "an indexed store performs a tentative read"
                    } else {
                        "a read is required"
                    };
                    return err(
                        at,
                        "E0226",
                        format!(
                            "{n} is @access(write) but {reason}. Use a constant index, an explicit read-write view or a separate port"
                        ),
                    );
                }
                if write && mode == "read" {
                    return err(
                        at,
                        "E0226",
                        format!("cannot write through @access(read) register {n}"),
                    );
                }
            }
        }
        if read {
            self.out.reads.insert(n.into());
        }
        if write {
            self.out.writes.insert(n.into());
        }
        Ok(())
    }
    fn value(&mut self, v: &Value, at: Span) -> Result<()> {
        match &v.node {
            Node::Read(n, i) => self.touch(n, i.as_deref(), false, at)?,
            Node::Imm(_) | Node::Address(_) => {}
            Node::Window(_, a) | Node::Convert(_, a) => self.value(a, at)?,
            Node::Binary(_, a, b) | Node::Pair(a, b) => {
                self.value(a, at)?;
                self.value(b, at)?;
            }
            Node::Call(_, args) => self.values(args, at)?,
        }
        Ok(())
    }
    fn values(&mut self, args: &[Value], at: Span) -> Result<()> {
        for v in args {
            self.value(v, at)?;
        }
        Ok(())
    }
    // For every write which could reach $4014, record the physical CPU
    // RAM page read by OAM DMA. Decode mirrors before comparing pages.
    fn dma(&mut self, name: &str, index: Option<&Value>, value: Option<&Value>) {
        let s = &self.ir.symbols[name];
        if s.kind != "reg" {
            return;
        }
        let start = u32::from(s.addr.unwrap());
        let span = u32::from(s.count.unwrap_or(1)) * u32::from(s.stride);
        if !(start..start + span).contains(&0x4014) {
            return;
        }
        let byte = 0x4014 - start;
        if let Some(i) = index.and_then(Value::imm)
            && i as u32 != byte / u32::from(s.stride)
        {
            return;
        }
        self.out.oam_dma = true;
        if let Some(v) = value.and_then(Value::imm) {
            let page = (v >> (8 * (byte % u32::from(s.stride)))) as u8;
            if page < 0x20 {
                self.out.dma_ram_pages.insert(page & 7);
            }
        } else {
            self.out.dma_ram_pages.extend(0..8);
        }
    }
    fn block(&mut self, b: &[Action]) -> Result<()> {
        for Action { span, effect, .. } in b {
            let at = *span;
            match effect {
                Effect::Write(n, i, v) => {
                    self.dma(n, i.as_ref(), Some(v));
                    self.touch(n, i.as_ref(), true, at)?;
                    self.value(v, at)?;
                }
                Effect::Broadcast(value, targets) => {
                    self.value(value, at)?;
                    for (n, index) in targets {
                        let i = index.map(|x| Value::val(Ty::U16, i32::from(x)));
                        self.dma(n, i.as_ref(), Some(value));
                        self.touch(n, i.as_ref(), true, at)?;
                    }
                }
                Effect::Pack(n, i, values, _) => {
                    self.touch(n, Some(i), true, at)?;
                    self.values(values, at)?;
                }
                Effect::Unpack(ptr, index, targets) => {
                    self.touch(ptr, Some(index), false, at)?;
                    for dst in targets {
                        self.dma(dst, None, None);
                        self.touch(dst, None, true, at)?;
                    }
                }
                Effect::Check(v) | Effect::Return(Some(v)) => self.value(v, at)?,
                Effect::Call(_, args) => self.values(args, at)?,
                Effect::If(v, l, r) => {
                    self.value(v, at)?;
                    self.block(l)?;
                    self.block(r)?;
                }
                Effect::Loop(v, body) => {
                    if let Some(v) = v {
                        self.value(v, at)?;
                    }
                    self.block(body)?;
                }
                Effect::Match(v, arms, default) => {
                    self.value(v, at)?;
                    for (_, arm) in arms {
                        self.block(arm)?;
                    }
                    self.block(default)?;
                }
                Effect::Raw(_) => self.unknown("contains inline assembly"),
                Effect::Return(None) | Effect::Label(_) | Effect::Break | Effect::Continue => {}
            }
        }
        Ok(())
    }
}
