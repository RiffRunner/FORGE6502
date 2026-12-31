//! Relocation and branch relaxation. A provisional pass may shrink absolute
//! operands into zero page. Expand out-of-range branches only after that
//! layout converges, then widen monotonically until every target fits.
use super::*;
use std::collections::BTreeSet;
mod contracts;
use contracts::Contracts;
#[cfg(test)]
mod convergence;
mod packing;
use packing::Packing;

const MAX_PASSES: usize = 96;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Area {
    Prg,
    Chr,
    Zp,
    Ram,
    Xram,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cursor {
    area: Area,
    bank: usize,
    addr: usize,
    base: usize,
    end: usize,
    offset: usize,
}
impl Cursor {
    fn prg(cfg: &Config, m: &Mapper, bank: usize, addr: Option<usize>) -> Result<Self, String> {
        let unit = m.prg_bank_kib.min(cfg.prg_kib) * 1024;
        let count = cfg.prg_kib * 1024 / unit;
        if bank >= count {
            return Err(format!("PRG bank {bank} outside 0..{}", count - 1));
        }
        let default = match m.id {
            0 | 3 if unit == 16384 => 0xc000,
            1 | 2 if bank + 1 == count => 0xc000,
            4 | 5 | 12 | 21 if bank + 1 == count => 0xe000,
            4 | 5 | 12 | 21 if bank + 2 == count => 0xc000,
            _ => 0x8000,
        };
        let addr = addr.unwrap_or(default);
        if !(0x8000..=0xffff).contains(&addr) {
            return Err("PRG placement must be in $8000..$FFFF".into());
        }
        let base = addr / unit * unit;
        if !cfg.prg_window(m, bank, addr) {
            return Err(format!(
                "bank {bank} cannot occupy ${base:04X} on {}",
                m.name
            ));
        }
        Ok(Self {
            area: Area::Prg,
            bank,
            addr,
            base,
            end: base + unit,
            offset: 16 + bank * unit,
        })
    }
    fn chr(cfg: &Config, m: &Mapper, bank: usize, offset: usize) -> Result<Self, String> {
        let unit = m.chr_bank_kib * 1024;
        if bank >= cfg.chr_kib * 1024 / unit || offset >= unit {
            return Err("CHR bank or offset outside configured CHR ROM".into());
        }
        Ok(Self {
            area: Area::Chr,
            bank,
            addr: offset,
            base: 0,
            end: cfg.chr_kib * 1024 - bank * unit,
            offset: 16 + cfg.prg_kib * 1024 + bank * unit,
        })
    }
    fn ram(area: Area, base: usize, end: usize) -> Self {
        Self {
            area,
            bank: 0,
            addr: base,
            base,
            end,
            offset: 0,
        }
    }
    fn file_offset(self) -> usize {
        self.offset + self.addr - self.base
    }
    /// A binary include can cross many successive CHR banks. Normalize each
    /// *start* so its address remains bank-relative even beyond 64 KiB.
    fn normalized(mut self, m: &Mapper) -> Self {
        if self.area == Area::Chr {
            let unit = m.chr_bank_kib * 1024;
            let skip = self.addr / unit;
            self.bank += skip;
            self.offset += skip * unit;
            self.addr %= unit;
            self.end = self.end.saturating_sub(skip * unit);
        }
        self
    }
    fn is_ram(self) -> bool {
        matches!(self.area, Area::Zp | Area::Ram | Area::Xram)
    }
    fn origin(self) -> Origin {
        match self.area {
            Area::Prg => Origin::Prg(self.bank),
            Area::Chr => Origin::Chr(self.bank),
            _ => Origin::Scalar,
        }
    }
}

struct Segments<'a> {
    cfg: &'a Config,
    m: &'static Mapper,
    current: Cursor,
    prg: Cursor,
    vectors_active: bool,
    stack: Vec<(Cursor, bool, Option<usize>)>,
    active: Option<usize>,
    ids: BTreeMap<String, usize>,
    named: Vec<(MappedSegment, Cursor)>,
    chr: Option<Cursor>,
    zp: Cursor,
    ram: Cursor,
    xram: Cursor,
}
impl<'a> Segments<'a> {
    fn new(cfg: &'a Config, m: &'static Mapper) -> Result<Self, String> {
        let bank = cfg.prg_kib / m.prg_bank_kib.min(cfg.prg_kib) - 1;
        let prg = Cursor::prg(cfg, m, bank, None)?;
        Ok(Self {
            cfg,
            m,
            current: prg,
            prg,
            vectors_active: false,
            stack: Vec::new(),
            active: None,
            ids: BTreeMap::new(),
            named: Vec::new(),
            chr: None,
            zp: Cursor::ram(Area::Zp, 0, 256),
            ram: Cursor::ram(Area::Ram, 0x200, 0x800),
            xram: Cursor::ram(Area::Xram, 0x6000, 0x8000),
        })
    }
    fn save(&mut self) {
        // Preserve each suspended segment's *current* offset, not a frozen
        // address. Nested libraries can reselect and extend that segment.
        // PRG banks and VECTORS are distinct even in the same CPU slot.
        for (cursor, vectors, name) in &mut self.stack {
            if cursor.area == self.current.area
                && cursor.bank == self.current.bank
                && cursor.base == self.current.base
                && *vectors == self.vectors_active
                && *name == self.active
            {
                *cursor = self.current;
            }
        }
        if let Some(id) = self.active {
            self.named[id].1 = self.current;
            return;
        }
        match self.current.area {
            Area::Prg if self.vectors_active => (),
            Area::Prg => self.prg = self.current,
            Area::Chr => self.chr = Some(self.current),
            Area::Zp => self.zp = self.current,
            Area::Ram => self.ram = self.current,
            Area::Xram => self.xram = self.current,
        }
    }

    fn change(&mut self, seg: &str) -> Result<(), String> {
        self.save();
        self.active = None;
        self.vectors_active = seg == "VECTORS";
        self.current = match seg {
            "CODE" | "RODATA" | "DATA" | "PRG" | "STARTUP" => self.prg,
            "BSS" | "RAM" => self.ram,
            "XRAM" | "SRAM" if self.cfg.has_prg_ram() => self.xram,
            "XRAM" | "SRAM" => return Err("this target has no declared cartridge RAM".into()),
            "ZEROPAGE" | "ZP" => self.zp,
            "CHR" | "CHARS" => match self.chr {
                Some(s) => s,
                None => Cursor::chr(self.cfg, self.m, 0, 0)?,
            },
            "VECTORS" => self.vectors()?,
            id if id.starts_with("BANK") => Cursor::prg(
                self.cfg,
                self.m,
                id[4..]
                    .parse()
                    .map_err(|_| "expected BANK followed by a decimal bank number")?,
                None,
            )?,
            _ => return Err(format!("unknown segment '{seg}'")),
        };
        Ok(())
    }
    fn mapped(&mut self, spec: &MappedSegment) -> Result<(), String> {
        self.save();
        let id = if let Some(&id) = self.ids.get(&spec.name) {
            if self.named[id].0 != *spec {
                return Err(format!(
                    "conflicting placement of named segment '{}'",
                    spec.name
                ));
            }
            id
        } else {
            if self.named.len() >= MAX_MAPPINGS {
                return Err("linked named segment limit exceeded".into());
            }
            let mut cursor = match spec.area {
                MappedArea::Zp => Cursor::ram(Area::Zp, spec.start, spec.end),
                MappedArea::Ram => Cursor::ram(Area::Ram, spec.start, spec.end),
                MappedArea::Xram if self.cfg.has_prg_ram() => {
                    Cursor::ram(Area::Xram, spec.start, spec.end)
                }
                MappedArea::Xram => return Err("this target has no declared cartridge RAM".into()),
                MappedArea::Prg => Cursor::prg(self.cfg, self.m, spec.bank, Some(spec.start))?,
            };
            if spec.end > cursor.end {
                return Err(format!("segment '{}' spans more than one bank", spec.name));
            }
            cursor.end = spec.end;
            let id = self.named.len();
            self.ids.insert(spec.name.clone(), id);
            self.named.push((spec.clone(), cursor));
            id
        };
        self.active = Some(id);
        self.vectors_active = false;
        self.current = self.named[id].1;
        Ok(())
    }
    fn vectors(&self) -> Result<Cursor, String> {
        let bank = self.cfg.prg_kib / self.m.prg_bank_kib.min(self.cfg.prg_kib) - 1;
        Cursor::prg(self.cfg, self.m, bank, Some(0xfffa))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Placement {
    pos: Cursor,
    size: usize,
    byte: u8,
    long: bool,
}

#[derive(Default, PartialEq, Eq)]
struct Plan {
    symbols: Values,
    banks: Banks,
    places: Vec<Placement>,
}

fn value(e: &Expr, pc: usize, plan: &Plan) -> Result<i64, String> {
    e.eval(pc, &plan.symbols, &plan.banks)
}
fn unsigned(e: &Expr, pc: usize, plan: &Plan) -> Result<usize, String> {
    usize::try_from(value(e, pc, plan)?).map_err(|_| "expected a nonnegative value".into())
}
fn target(e: &Expr, pc: usize, plan: &Plan) -> Result<u16, String> {
    u16::try_from(value(e, pc, plan)?).map_err(|_| "address outside 0..65535".into())
}

fn place(
    nodes: &[&Node],
    previous: &Plan,
    wide: &[bool],
    preserving: &BTreeSet<&str>,
    cfg: &Config,
    m: &'static Mapper,
    packing: &mut Packing,
) -> Result<Plan, Error> {
    let first = Source {
        file: "<link>".into(),
        line: 1,
        column: 1,
    };
    let mut seg = Segments::new(cfg, m).map_err(|e| first.err("E3101", e))?;
    let mut plan = Plan {
        symbols: previous.symbols.clone(),
        banks: previous.banks.clone(),
        places: Vec::with_capacity(nodes.len()),
    };
    let mut pending = None;
    let mut suspended = None;
    let mut block = 0;
    for (i, node) in nodes.iter().enumerate() {
        let pos = seg.current.normalized(m);
        let pc = pos.addr;
        let mut item = Placement {
            pos,
            size: 0,
            byte: 0,
            long: wide[i],
        };
        let error = |msg: String| node.source.err("E3102", msg);
        let num = |e: &Expr| unsigned(e, pc, &plan).map_err(error);
        match &node.kind {
            Kind::Label(name) => {
                plan.symbols.insert(name.clone(), pc as i64);
                if !seg.current.is_ram() {
                    plan.banks.insert(name.clone(), pos.origin());
                }
            }
            Kind::Equ(name, e) => match value(e, pc, &plan) {
                Ok(v) => {
                    let origin = e.origin(&plan.banks, pos.origin());
                    if origin != Origin::Scalar {
                        plan.banks.insert(name.clone(), origin);
                    } else {
                        plan.banks.remove(name);
                    }
                    plan.symbols.insert(name.clone(), v);
                }
                Err(e) => {
                    pending = Some(error(e));
                }
            },
            Kind::Instruction {
                byte,
                operand,
                short,
                longbranch,
                ..
            } => {
                if seg.current.area != Area::Prg {
                    return Err(error("instructions require a PRG segment".into()));
                }
                // An operand can affect placement only when the assembler
                // supplied a shorter encoding. Final emission resolves every
                // operand, including all fixed-width forward references.
                item.byte = match (short, operand) {
                    (Some(zp), Some(e)) if fits_zp(e, pc, &plan) => *zp,
                    _ => *byte,
                };
                item.long |= *longbranch == Some(LongBranch::Always);
                item.size = if item.long {
                    5
                } else {
                    opcode(item.byte).len as usize
                }
            }
            Kind::Data { width, exprs } => item.size = exprs.len() * (*width as usize),
            Kind::BankSelect { shadow, .. } => {
                let ux = shadow.is_some();
                if seg.current.area != Area::Prg
                    || if ux {
                        cfg.mapper != 2
                            || seg.current.base != 0xc000
                            || seg.current.bank + 1 != cfg.prg_kib / 16
                    } else {
                        cfg.mapper != 3
                    }
                {
                    return Err(error(
                        if ux {
                            ".prgselect must execute in UxROM's fixed last bank"
                        } else {
                            ".chrselect must execute in CNROM PRG"
                        }
                        .into(),
                    ));
                }
                item.size = if ux { 7 } else { 5 };
            }
            Kind::FarCall { mapper, target, .. } => {
                let last = cfg.prg_kib / m.prg_bank_kib.min(cfg.prg_kib) - 1;
                let fixed = if matches!(*mapper, 4 | 12 | 21) {
                    0xe000
                } else {
                    0xc000
                };
                if *mapper != cfg.mapper
                    || seg.current.area != Area::Prg
                    || seg.current.base != fixed
                    || seg.current.bank != last
                {
                    return Err(error(
                        ".farcall must execute from the configured mapper's fixed last bank".into(),
                    ));
                }
                item.size =
                    farcall::size(*mapper, preserving.contains(target.as_str())).map_err(error)?;
            }
            Kind::Bytes(data) => item.size = data.len(),
            Kind::Reserve { size, align, .. } => {
                let n = num(size)?;
                if n > 1024 * 1024 {
                    return Err(error("reserve size exceeds 1 MiB".into()));
                }
                if *align {
                    if !n.is_power_of_two() {
                        return Err(error("alignment must be a positive power of two".into()));
                    }
                    let at = if pos.area == Area::Chr {
                        pc + pos.bank * m.chr_bank_kib * 1024
                    } else {
                        pc
                    };
                    item.size = at.next_multiple_of(n) - at;
                } else {
                    item.size = n
                }
            }
            Kind::Slide { first, last } => {
                let (first, last) = (usize::from(*first), usize::from(*last));
                let invalid = || {
                    node.source.err(
                        "E3113",
                        ".slide needs one PRG bank and CPU window outside the vector segment",
                    )
                };
                if seg.current.area != Area::Prg || seg.vectors_active {
                    return Err(invalid());
                }
                if let Some(id) = seg.active {
                    let spec = &seg.named[id].0;
                    if first < spec.start || last >= spec.end {
                        return Err(node.source.err(
                            "E3113",
                            format!(".slide outside named segment '{}'", spec.name),
                        ));
                    }
                } else if cfg.prg_kib == 16 && matches!(cfg.mapper, 0 | 3) {
                    seg.current = Cursor::prg(cfg, m, 0, Some(first)).map_err(error)?;
                }
                if first < seg.current.base || last >= seg.current.end {
                    return Err(invalid());
                }
                seg.current.addr = packing
                    .slides
                    .origin(i, seg.current.bank)
                    .ok_or_else(invalid)?;
                item.pos = seg.current;
            }
            Kind::Org(e) => {
                let addr = num(e)?;
                let c = seg.current;
                if let Some(id) = seg.active {
                    let (spec, _) = &seg.named[id];
                    if !(spec.start..spec.end).contains(&addr) {
                        return Err(error(format!(".org outside named segment '{}'", spec.name)));
                    }
                    seg.current.addr = addr;
                } else if c.area == Area::Prg && cfg.prg_kib == 16 && matches!(cfg.mapper, 0 | 3) {
                    seg.current = Cursor::prg(cfg, m, 0, Some(addr)).map_err(error)?;
                } else if !(c.base..c.end).contains(&addr) {
                    return Err(error(format!(
                        ".org ${addr:04X} outside {:?} bank {} at ${:04X}..${:04X}, select a bank first",
                        c.area,
                        c.bank,
                        c.base,
                        c.end - 1
                    )));
                } else {
                    seg.current.addr = addr
                }
            }
            Kind::Bank(bank, addr) => {
                let cursor = Cursor::prg(cfg, m, num(bank)?, addr.as_ref().map(num).transpose()?)
                    .map_err(error)?;
                seg.change("CODE").map_err(error)?;
                seg.current = cursor;
            }
            Kind::Chr(bank, addr) => {
                let cursor = Cursor::chr(
                    cfg,
                    m,
                    num(bank)?,
                    addr.as_ref().map(num).transpose()?.unwrap_or(0),
                )
                .map_err(error)?;
                seg.change("CHR").map_err(error)?;
                seg.current = cursor;
            }
            Kind::Segment(name) => seg.change(name).map_err(error)?,
            Kind::Mapped(spec) => seg.mapped(spec).map_err(error)?,
            Kind::PushSegment => {
                seg.save();
                seg.stack
                    .push((seg.current, seg.vectors_active, seg.active));
            }
            Kind::PopSegment => {
                seg.save();
                (seg.current, seg.vectors_active, seg.active) = seg
                    .stack
                    .pop()
                    .ok_or_else(|| error("unmatched .popseg".into()))?;
            }
            Kind::Pack(_) => {
                // A packed region suspends the active cursor, including a
                // manually selected bank. Use its last address to size any
                // PC-dependent operands; assign actual gaps after this pass.
                let cursor = previous
                    .places
                    .get(i)
                    .map_or_else(|| packing.initial(block), |p| p.pos);
                suspended = Some(std::mem::replace(&mut seg.current, cursor));
                item.pos = cursor;
                block += 1;
            }
            Kind::EndPack => {
                seg.current = suspended
                    .take()
                    .ok_or_else(|| error("unmatched .endpack".into()))?;
            }
            Kind::Vectors(_) => {
                item.pos = seg.vectors().map_err(error)?;
                item.size = 6;
            }
            Kind::Assert(..)
            | Kind::Budget(_)
            | Kind::EndBudget
            | Kind::Retain(_)
            | Kind::PrgFill(_) => {}
        }
        if item.size != 0 && !matches!(node.kind, Kind::Vectors(_)) {
            if item.pos.is_ram() && !matches!(node.kind, Kind::Reserve { .. }) {
                return Err(error(
                    "RAM segments support only labels, alignment and reservation".into(),
                ));
            }
            seg.current.addr = seg
                .current
                .addr
                .checked_add(item.size)
                .ok_or_else(|| error("segment cursor overflow".into()))?;
        }
        plan.places.push(item);
    }
    packing.assign(nodes, &mut plan, previous)?;
    if let Some(e) = pending
        && plan.symbols == previous.symbols
        && plan.banks == previous.banks
    {
        return Err(e);
    }
    Ok(plan)
}

fn fits_zp(e: &Expr, pc: usize, plan: &Plan) -> bool {
    value(e, pc, plan).is_ok_and(|n| (0..=255).contains(&n))
}

/// For an unpacked object with constant cursor directives and literal
/// equates, a fixed branch mask leaves just one source of variable widths.
/// If every eligible operand still selects the same width with the final
/// symbols, a second pass must yield the same labels, banks and placements
/// by induction in source order. Symbolic directives use full convergence.
fn width_inputs<'a>(nodes: &[&'a Node]) -> Option<Vec<(usize, u8, &'a Expr)>> {
    let mut inputs = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
        match &node.kind {
            Kind::Pack(_) => return None,
            Kind::Equ(_, value) if !value.literal() => return None,
            Kind::Org(e) | Kind::Reserve { size: e, .. } if !e.literal() => return None,
            Kind::Bank(bank, addr) | Kind::Chr(bank, addr)
                if !bank.literal() || addr.as_ref().is_some_and(|e| !e.literal()) =>
            {
                return None;
            }
            Kind::Instruction {
                short: Some(zp),
                operand: Some(e),
                ..
            } => inputs.push((i, *zp, e)),
            _ => {}
        }
    }
    Some(inputs)
}

fn plan(
    nodes: &[&Node],
    cfg: &Config,
    m: &'static Mapper,
    packing: &mut Packing,
) -> Result<Plan, Error> {
    resolve_plan(nodes, cfg, m, packing, true)
}

fn resolve_plan(
    nodes: &[&Node],
    cfg: &Config,
    m: &'static Mapper,
    packing: &mut Packing,
    prove_widths: bool,
) -> Result<Plan, Error> {
    let mut prev = Plan::default();
    let mut wide = vec![false; nodes.len()];
    let inputs = prove_widths.then(|| width_inputs(nodes)).flatten();
    let preserving = if matches!(cfg.mapper, 4 | 12)
        && nodes.iter().any(|n| matches!(n.kind, Kind::FarCall { .. }))
    {
        let mut proven = farcall::preserving_leaves(nodes);
        packing.note_leaves(nodes, &mut proven);
        proven
    } else {
        BTreeSet::new()
    };
    let passes = MAX_PASSES.min(6_000_000 / nodes.len().max(1));
    let mut deferrals = 0;
    for _ in 0..passes {
        let out = place(nodes, &prev, &wide, &preserving, cfg, m, packing)?;
        if out != prev
            && !inputs.as_ref().is_some_and(|inputs| {
                inputs.iter().all(|&(i, zp, e)| {
                    let item = &out.places[i];
                    (item.byte == zp) == fits_zp(e, item.pos.addr, &out)
                })
            })
        {
            prev = out;
            continue;
        }
        let mut added = 0;
        let mut fixed_error = None;
        let mut deferred = false;
        for (i, (item, node)) in out.places.iter().zip(nodes).enumerate() {
            if let Kind::Instruction {
                operand: Some(e),
                exact,
                longbranch,
                ..
            } = &node.kind
                && opcode(item.byte).mode == Mode::Rel
                && !item.long
            {
                let pc = item.pos.addr;
                let addr = target(e, pc, &out).map_err(|e| node.source.err("E3103", e))?;
                let delta = addr.wrapping_sub((pc as u16).wrapping_add(2)) as i16;
                if *longbranch == Some(LongBranch::Backward) {
                    // This explicit macro choice is independent of ordinary
                    // branch relaxation and includes the -128 edge case.
                    if !(-127..=-2).contains(&delta)
                        || e.origin(&out.banks, item.pos.origin()) != item.pos.origin()
                    {
                        wide[i] = true;
                        added += 1;
                    }
                    continue;
                }
                if !(-128..=127).contains(&delta) {
                    if *exact || !cfg.relax {
                        // Moving a preceding branch can bring this target
                        // back into range without changing the exact opcode.
                        fixed_error.get_or_insert_with(|| node.source.err(
                            "E3104",
                            format!("branch displacement {delta} outside -128..127, use a JMP or enable relaxation")
                        ));
                        continue;
                    }
                    // A fixed origin or alignment may absorb the extra bytes
                    // of an earlier expansion, shortening this displacement.
                    // Recompute the layout before committing borderline
                    // forward branches. Bound speculative extra rounds.
                    if deferrals < 3 && delta > 127 && i32::from(delta) <= 127 + 3 * added {
                        deferred = true;
                        continue;
                    }
                    wide[i] = true;
                    added += 1;
                }
            }
        }
        if added == 0 {
            if let Some(err) = fixed_error {
                return Err(err);
            }
            return Ok(out);
        }
        deferrals += i32::from(deferred);
        prev = out;
    }
    Err(Error {
        code: "E3105".into(),
        file: "<link>".into(),
        line: 1,
        column: 1,
        message: format!(
            "layout did not converge within {passes} passes, check circular constants or force absolute widths"
        ),
    })
}

/// A CPU address alone loses exactly the bank distinction needed to detect
/// e.g. a JSR between two different $8000 banks. Check label relocations while
/// they still carry that distinction. Numeric destinations are checked later
/// against the executable map where the active bank can be resolved.
fn control_relocations(
    nodes: &[&Node],
    plan: &Plan,
    cfg: &Config,
    mapper: &Mapper,
    guards: &packing::Guards,
) -> Result<BTreeMap<usize, usize>, Error> {
    let mut physical = BTreeMap::new();
    let gates = &guards.gates;
    let unit = mapper.prg_bank_kib.min(cfg.prg_kib) * 1024;
    let last = cfg.prg_kib * 1024 / unit - 1;
    let mut inferred = true;
    // Keep the exact CPU window and bank for switchable cartridges. Only
    // fixed 16 KiB NROM and CNROM guarantee that A14 selects the same
    // physical byte. Keep the requested logical PC in the emitted operand.
    let mask = if cfg.fixed_prg_mirror() {
        0x3fff
    } else {
        0x7fff
    };
    let mut starts = vec![0u64; (last + 1) * 512];
    let index = |bank: usize, addr: usize| {
        (bank <= last && (0x8000..=0xffff).contains(&addr))
            .then(|| (bank * 512 + (addr & mask) / 64, 1u64 << (addr % 64)))
    };
    for (node, item) in nodes.iter().zip(&plan.places) {
        if item.pos.area == Area::Prg
            && item.pos.bank == last
            && item.size != 0
            && item.pos.addr % unit + item.size > unit - 6
        {
            inferred = false;
        }
        if matches!(
            node.kind,
            Kind::Instruction { .. } | Kind::FarCall { .. } | Kind::BankSelect { .. }
        ) {
            if let Some((i, bit)) = index(item.pos.bank, item.pos.addr) {
                starts[i] |= bit;
            }
            if item.long
                && let Some((i, bit)) = index(item.pos.bank, item.pos.addr + 2)
            {
                starts[i] |= bit;
            }
        }
    }
    for (node, item) in nodes.iter().zip(&plan.places) {
        let pc = item.pos.addr;
        let err = |msg| node.source.err("E3109", msg);
        let scanned = matches!(cfg.mapper, 1 | 5 | 21)
            || matches!(cfg.mapper, 2 | 4 | 12) && pc >= 65536 - unit;
        let valid = |name: &str,
                     origin: Origin,
                     address: usize,
                     from: Option<(usize, usize)>|
         -> Result<(), Error> {
            if let Some((caller, bank)) = from
                && let Some(block) = guards.routine(bank, caller)
            {
                if !block.contains(&address)
                    || !index(bank, address).is_some_and(|(i, bit)| starts[i] & bit != 0)
                {
                    return Err(err(format!(
                        "control transfer at ${caller:04X} must reach an instruction within its packed switchable routine"
                    )));
                }
            } else if let Some((caller, caller_bank)) = from
                && let Some(mask) = gates.get(&address)
            {
                let known = origin
                    .bank()
                    .or_else(|| (caller / unit == address / unit).then_some(caller_bank));
                if known.is_none_or(|bank| bank >= 64 || mask & (1u64 << bank) != 0) {
                    return Err(err(format!(
                        "direct control transfer to packed switchable code at ${address:04X}. Use .farcall from the fixed bank"
                    )));
                }
            } else if from.is_none()
                && let Some(bank) = origin.bank()
                && let Some(block) = guards.routine(bank, address)
                && block.start != address
            {
                return Err(err(format!(
                    ".farcall must enter a branching switchable routine at its first instruction ${:04X}",
                    block.start
                )));
            }
            let bank = match origin {
                Origin::Scalar => return Ok(()),
                Origin::Prg(bank) => bank,
                Origin::Chr(_) => {
                    return Err(err(format!("control transfer to CHR expression '{name}'")));
                }
                Origin::Mixed => {
                    return Err(err(format!("ambiguous banks in control transfer '{name}'")));
                }
            };
            if !index(bank, address).is_some_and(|(i, bit)| starts[i] & bit != 0) {
                return Err(err(format!(
                    "control transfer to '{name}' is not an instruction start in PRG bank {bank} at ${address:04X}"
                )));
            }
            if let Some((caller, caller_bank)) = from
                && caller / unit == address / unit
                && caller_bank != bank
            {
                return Err(err(format!(
                    "'{name}' is in bank {bank}, but bank {} is executing in the same CPU window. Dispatch through a fixed bank",
                    caller_bank
                )));
            }
            Ok(())
        };
        let mut check = |e: &Expr, at: usize, caller: usize| -> Result<(), Error> {
            let origin = e.origin(&plan.banks, Origin::Scalar);
            if origin != Origin::Scalar || !gates.is_empty() {
                let addr = target(e, at, plan).map_err(err)?;
                valid(
                    e.symbols().next().unwrap_or("expression"),
                    origin,
                    addr as usize,
                    Some((caller, item.pos.bank)),
                )?;
                // Address equality cannot distinguish physical banks. Retain
                // symbolic intent for the final mapper readback. Direct calls
                // within the executing slot were already resolved above.
                if scanned
                    && usize::from(addr) / unit != pc / unit
                    && matches!(node.kind, Kind::Instruction { .. })
                    && let Origin::Prg(bank) = origin
                {
                    let call = item.pos.file_offset() + if item.long { 2 } else { 0 };
                    physical.insert(call, bank);
                }
            }
            Ok(())
        };
        match &node.kind {
            Kind::Instruction {
                operand: Some(e), ..
            } if opcode(item.byte).mode == Mode::Rel || matches!(item.byte, 0x20 | 0x4c) => {
                check(e, pc, pc)?
            }
            Kind::Instruction {
                operand: Some(e), ..
            } if scanned
                && (item.byte == 0x6c
                    || matches!(opcode(item.byte).mode, Mode::Abs | Mode::AbsX | Mode::AbsY)
                        && super::verify::access(item.byte) == Access::Read) =>
            {
                if let Origin::Prg(bank) = e.origin(&plan.banks, Origin::Scalar) {
                    physical.insert(item.pos.file_offset(), bank);
                }
            }
            Kind::Vectors(values) => {
                for e in values {
                    check(e, pc, 0xfffa)?;
                }
            }
            Kind::Data { width: 2, exprs }
                if item.pos.area == Area::Prg
                    && (item.pos.bank == last || matches!(mapper.id, 1 | 7))
                    && pc.is_multiple_of(2)
                    && pc % unit + item.size > unit - 6 =>
            {
                // A conventional .org $fffa / .word table has the same
                // bank constraints as the dedicated vector directive.
                for (i, e) in exprs.iter().enumerate() {
                    let at = pc + 2 * i;
                    if at % unit >= unit - 6 {
                        check(e, at, 0xfffa)?;
                    }
                }
            }
            Kind::Label(name) | Kind::Equ(name, _)
                if inferred && matches!(name.as_str(), "nmi" | "reset" | "irq") =>
            {
                let addr = plan
                    .symbols
                    .get(name)
                    .and_then(|&n| u16::try_from(n).ok())
                    .ok_or_else(|| err(format!("inferred vector '{name}' outside 0..65535")))?;
                let origin = plan.banks.get(name).copied().unwrap_or(Origin::Scalar);
                valid(name, origin, addr as usize, Some((0xfffa, last)))?;
            }
            Kind::FarCall { target, .. } => {
                if let Some(&addr) = plan.symbols.get(target) {
                    let origin = plan.banks.get(target).copied().unwrap_or(Origin::Scalar);
                    valid(target, origin, addr as usize, None)?;
                }
            }
            _ => (),
        }
    }
    Ok(physical)
}

fn checked_byte(v: i64) -> Result<u8, String> {
    if (-128..=255).contains(&v) {
        Ok(v as u8)
    } else {
        Err(format!("byte value {v} outside -128..255"))
    }
}
fn checked_word(v: i64) -> Result<u16, String> {
    if (-32768..=65535).contains(&v) {
        Ok(v as u16)
    } else {
        Err(format!("word value {v} outside -32768..65535"))
    }
}

struct Writer {
    image: Image,
    used: Vec<bool>,
    ram: Vec<bool>,
    ram_label: Option<(usize, String)>,
    budget: Option<(usize, usize)>,
    ux_safe: u16,
}

impl Writer {
    fn new(cfg: &Config, plan: &Plan, prg_fill: Option<u8>) -> Result<Self, String> {
        let prg = cfg.prg_kib * 1024;
        let total = 16 + prg + cfg.chr_kib * 1024;
        let mut rom = vec![0; total];
        rom[..16].copy_from_slice(&cfg.header()?);
        rom[16..16 + prg].fill(prg_fill.unwrap_or(0xff));
        let image = Image {
            rom,
            symbols: plan
                .symbols
                .iter()
                .filter_map(|(k, &v)| u16::try_from(v).ok().map(|v| (k.clone(), v)))
                .collect(),
            symbol_banks: plan
                .banks
                .iter()
                .filter_map(|(name, origin)| origin.bank().map(|b| (name.clone(), b)))
                .collect(),
            listing: Vec::with_capacity(plan.places.len().min(16_384)),
            warnings: vec![],
            prg_used: 0,
            prg_fill,
            ram_allocations: vec![],
            ram_views: vec![],
            rom_allocations: vec![],
            chr_used: 0,
        };
        Ok(Self {
            image,
            used: vec![false; total],
            ram: vec![false; 0x8000],
            ram_label: None,
            budget: None,
            ux_safe: 0,
        })
    }

    fn claim_ram(&mut self, allocation: RamAllocation, cfg: &Config) -> Result<(), String> {
        allocation.validate(false)?;
        if allocation.start >= 0x6000 && !cfg.has_prg_ram() {
            return Err("this target has no declared cartridge RAM".into());
        }
        let range = &mut self.ram[allocation.start..allocation.end];
        if let Some(offset) = range.iter().position(|&used| used) {
            let at = allocation.start + offset;
            let previous = self
                .image
                .ram_allocations
                .iter()
                .find(|other| (other.start..other.end).contains(&at))
                .map(|other| other.name.as_str())
                .unwrap_or_default();
            return Err(format!(
                "overlapping RAM reservation at 0x{at:04X}, '{}' overlaps '{previous}'",
                allocation.name
            ));
        }
        range.fill(true);
        self.image.ram_allocations.push(allocation);
        Ok(())
    }

    fn reserve_uxrom_conflict_byte(
        &mut self,
        plan: &Plan,
        cfg: &Config,
        m: &Mapper,
    ) -> Result<(), String> {
        let last = cfg.prg_kib / m.prg_bank_kib - 1;
        let mut unavailable = vec![false; 0x3ffa];
        for item in &plan.places {
            if item.pos.area != Area::Prg || item.pos.bank != last || item.size == 0 {
                continue;
            }
            let start = item.pos.addr % 0x4000;
            let end = (start + item.size).min(unavailable.len());
            if start < end {
                unavailable[start..end].fill(true)
            }
        }
        let slot = unavailable
            .iter()
            .rposition(|s| !*s)
            .ok_or("UxROM far calls require one unused byte in the fixed bank")?;
        self.ux_safe = 0xc000 + slot as u16;
        let pos = Cursor::prg(cfg, m, last, Some(self.ux_safe as usize))?;
        self.write(
            &Source {
                file: "<uxrom-conflict>".into(),
                line: 1,
                column: 1,
            },
            pos,
            vec![0xff],
            false,
        )
    }
    fn write(
        &mut self,
        source: &Source,
        pos: Cursor,
        bytes: Vec<u8>,
        code: bool,
    ) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        if pos.addr + bytes.len() > pos.end {
            return Err(format!(
                "{:?} bank {} overflow at ${:04X}, need {} bytes",
                pos.area,
                pos.bank,
                pos.addr,
                bytes.len()
            ));
        }
        if pos.is_ram() {
            return Err("unexpected initialized RAM output".into());
        }
        let start = pos.file_offset();
        let end = start + bytes.len();
        if self.used[start..end].contains(&true) {
            return Err(format!(
                "overlap at {:?} bank {} ${:04X}",
                pos.area, pos.bank, pos.addr
            ));
        }
        self.used[start..end].fill(true);
        self.image.rom[start..end].copy_from_slice(&bytes);
        let chr = pos.area == Area::Chr;
        if chr {
            self.image.chr_used += bytes.len()
        } else {
            self.image.prg_used += bytes.len()
        }
        let cycles = if code { opcode(bytes[0]).cycles } else { 0 };
        self.image.listing.push(Line {
            file: source.file.clone(),
            line: source.line,
            bank: pos.bank,
            addr: pos.addr as u16,
            bytes,
            cycles,
            code,
            chr,
            offset: start,
            explicit: false,
            local_policy: None,
        });
        Ok(())
    }

    fn node<'a>(
        &mut self,
        node: &'a Node,
        item: &Placement,
        plan: &Plan,
        cfg: &Config,
        contracts: &mut Contracts<'a>,
    ) -> Result<(), String> {
        let pos = item.pos;
        let pc = pos.addr;
        if pc + item.size > pos.end && item.size != 0 {
            return Err(format!(
                "{:?} bank {} overflows by {} bytes at ${pc:04X}",
                pos.area,
                pos.bank,
                pc + item.size - pos.end
            ));
        }
        let val = |e: &Expr| value(e, pc, plan);
        let mut data = Vec::new();
        if self.budget.is_some()
            && !matches!(
                node.kind,
                Kind::Instruction { .. }
                    | Kind::FarCall { .. }
                    | Kind::BankSelect { .. }
                    | Kind::Equ(..)
                    | Kind::Label(_)
                    | Kind::Assert(..)
                    | Kind::EndBudget
            )
        {
            return Err(
                "only labels, assertions, constants and instructions are allowed inside .budget"
                    .into(),
            );
        }
        match &node.kind {
            Kind::BankSelect {
                bank,
                shadow,
                policy,
            } => {
                // Both discrete latches see one absolute STA. Its address
                // holds the LDA immediate, so ROM and CPU drive the same
                // bits with either conflict wiring. No table or gap needed.
                let ux = shadow.is_some();
                bank.check_selection(&plan.banks, pos.origin(), ux)?;
                let limit = if ux {
                    cfg.prg_kib / 16
                } else {
                    cfg.chr_kib / 8
                };
                let index = val(bank)?;
                if !(0..limit as i64).contains(&index) {
                    return Err(format!("bank selection {index} outside 0..{}", limit - 1));
                }
                let [lo, hi] = ((pc + 1) as u16).to_le_bytes();
                let mut at = pos;
                let mut emit = |bytes: Vec<u8>| -> Result<(), String> {
                    check_policy(cfg, *policy, bytes[0], false)?;
                    let len = bytes.len();
                    self.write(&node.source, at, bytes, true)?;
                    if let Some(row) = self.image.listing.last_mut() {
                        row.local_policy = *policy;
                    }
                    at.addr += len;
                    Ok(())
                };
                emit(vec![0xa9, index as u8])?;
                if let Some(e) = shadow {
                    let zp = u8::try_from(val(e)?)
                        .map_err(|_| ".prgselect shadow must be in zero page")?;
                    emit(vec![0x85, zp])?;
                }
                emit(vec![0x8d, lo, hi])?;
                return Ok(());
            }
            Kind::FarCall {
                target,
                shadow,
                mapper,
                mode,
            } => {
                let start = self.image.listing.len();
                let addr = *self
                    .image
                    .symbols
                    .get(target)
                    .ok_or_else(|| format!("invalid far-call symbol '{target}'"))?;
                let bank = plan
                    .banks
                    .get(target)
                    .and_then(|origin| origin.bank())
                    .ok_or_else(|| format!("unknown bank of far-call target '{target}'"))?;
                let shadow = u8::try_from(val(shadow)?)
                    .map_err(|_| ".farcall bank shadow must reside in zero page")?;
                let preserves_selector =
                    matches!(*mapper, 4 | 12) && item.size == farcall::size(*mapper, true)?;
                let code = farcall::emit(
                    *mapper,
                    addr,
                    bank as u8,
                    shadow,
                    *mode,
                    self.ux_safe,
                    preserves_selector,
                )?;
                let mut off = 0;
                while off < code.len() {
                    let end = off + opcode(code[off]).len as usize;
                    self.write(
                        &node.source,
                        Cursor {
                            addr: pc + off,
                            ..pos
                        },
                        code[off..end].to_vec(),
                        true,
                    )?;
                    off = end;
                }
                if contracts.enabled {
                    contracts.call(
                        start..self.image.listing.len(),
                        (bank, addr),
                        &node.source,
                        true,
                    );
                }
                return Ok(());
            }
            Kind::Instruction {
                operand,
                explicit,
                policy,
                longbranch,
                ..
            } => {
                let op = opcode(item.byte);
                check_policy(cfg, *policy, op.byte, *explicit)?;
                if matches!(op.stability, Stability::Sensitive | Stability::Jam) {
                    self.image.warnings.push(format!(
                        "{}:{}: {} ${:02X}: {}",
                        node.source.file,
                        node.source.line,
                        op.mnemonic,
                        op.byte,
                        op.details().sensitivity
                    ))
                }
                let v = operand.as_ref().map(val).transpose()?.unwrap_or(0);
                if op.mode == Mode::Rel && u16::try_from(v).is_err() {
                    return Err("branch target outside 0..65535".into());
                }
                if item.long {
                    let begin = self.image.listing.len();
                    self.write(&node.source, pos, vec![op.byte ^ 0x20, 3], true)?;
                    let [lo, hi] = (v as u16).to_le_bytes();
                    self.write(
                        &node.source,
                        Cursor {
                            addr: pc + 2,
                            ..pos
                        },
                        vec![0x4c, lo, hi],
                        true,
                    )?;
                    if longbranch.is_some() {
                        for line in &mut self.image.listing[begin..] {
                            line.explicit = *explicit;
                            line.local_policy = *policy;
                        }
                    }
                    return Ok(());
                }
                data.push(op.byte);
                match op.mode {
                    Mode::Imp | Mode::Acc => {}
                    Mode::Imm => data.push(checked_byte(v)?),
                    Mode::Rel => {
                        data.push((v as u16).wrapping_sub((pc as u16).wrapping_add(2)) as u8)
                    }
                    _ if op.len == 2 => data.push(
                        u8::try_from(v)
                            .map_err(|_| format!("zero page address {v} outside 0..255"))?,
                    ),
                    _ => data.extend(
                        u16::try_from(v)
                            .map_err(|_| format!("absolute address {v} outside 0..65535"))?
                            .to_le_bytes(),
                    ),
                }
                self.write(&node.source, pos, data, true)?;
                if contracts.enabled
                    && item.byte == 0x20
                    && let Some(e) = operand
                    && e.symbols().next().is_some()
                    && let Origin::Prg(bank) = e.origin(&plan.banks, pos.origin())
                {
                    let end = self.image.listing.len();
                    contracts.call(end - 1..end, (bank, v as u16), &node.source, false);
                }
                if let Some(line) = self.image.listing.last_mut() {
                    line.explicit = *explicit;
                    line.local_policy = *policy;
                }
                return Ok(());
            }
            Kind::Bytes(bytes) => data = bytes.clone(),
            Kind::Data { width, exprs } => {
                let chr_unit = if pos.area == Area::Chr {
                    Some(
                        mapper(cfg.mapper)
                            .ok_or("unknown CHR mapping")?
                            .chr_bank_kib
                            * 1024,
                    )
                } else {
                    None
                };
                for expr in exprs {
                    let mut at = pc + data.len();
                    if let Some(unit) = chr_unit {
                        at %= unit;
                    }
                    let n = value(expr, at, plan)?;
                    if *width == 1 {
                        data.push(checked_byte(n)?)
                    } else {
                        data.extend(checked_word(n)?.to_le_bytes())
                    }
                }
            }
            Kind::Label(name) if pos.is_ram() => {
                self.ram_label = Some((pc, name.clone()));
            }
            Kind::Reserve {
                fill, align, view, ..
            } => {
                let byte = checked_byte(val(fill)?)?;
                if view.is_some() && (!pos.is_ram() || item.size == 0) {
                    return Err(".ramview requires a nonempty RAM reservation".into());
                }
                if pos.is_ram() && byte != 0 {
                    return Err(
                        "RAM reservations cannot initialize memory, emit explicit startup stores"
                            .into(),
                    );
                }
                if pos.is_ram() && item.size != 0 {
                    let name = self
                        .ram_label
                        .take()
                        .filter(|(addr, _)| *addr == pc)
                        .map(|(_, label)| label)
                        .unwrap_or_default();
                    if let Some(owner) = view {
                        if name.is_empty() {
                            return Err("name each .res inside .ramview with a label".into());
                        }
                        if self.image.ram_views.len() >= memory::MAX_RAM_RANGES {
                            return Err("too many RAM views".into());
                        }
                        self.image.ram_views.push(RamView {
                            owner: owner.clone(),
                            name,
                            start: pc,
                            end: pc + item.size,
                        });
                        return Ok(());
                    }
                    return self.claim_ram(
                        RamAllocation {
                            name,
                            start: pc,
                            end: pc + item.size,
                            kind: if *align {
                                SegmentKind::Alignment
                            } else {
                                SegmentKind::Reservation
                            },
                        },
                        cfg,
                    );
                }
                data.resize(item.size, byte);
            }
            Kind::Vectors(exprs) => {
                for e in exprs {
                    data.extend(target(e, pc, plan)?.to_le_bytes())
                }
            }
            Kind::Assert(e, msg) if val(e)? == 0 => {
                return Err(format!("link assertion failed: {msg}"));
            }
            Kind::Retain(name) if !plan.symbols.contains_key(name) => {
                return Err(format!("undefined retained symbol '{name}'"));
            }
            Kind::Budget(e) => {
                if self.budget.is_some() {
                    return Err("nested .budget".into());
                }
                self.budget = Some((self.image.listing.len(), unsigned(e, pc, plan)?));
            }
            Kind::EndBudget => {
                let Some((start, limit)) = self.budget.take() else {
                    return Err("unmatched .endbudget".into());
                };
                contracts.close(start..self.image.listing.len(), limit, &node.source);
            }
            _ => {}
        }
        self.write(&node.source, pos, data, false)
    }

    fn finish(mut self, cfg: &Config, m: &'static Mapper) -> Result<(Image, bool), String> {
        if self.budget.is_some() {
            return Err("missing .endbudget".into());
        }
        let pos = Segments::new(cfg, m)?.vectors()?;
        let offset = pos.file_offset();
        let count = self.used[offset..offset + 6].iter().filter(|u| **u).count();
        let fragment = count == 0 && !self.image.symbols.contains_key("reset");
        if count == 0 {
            let addr = |name: &str| self.image.symbols.get(name).copied();
            let reset = addr("reset")
                .or_else(|| {
                    self.image
                        .listing
                        .iter()
                        .find(|l| l.code && l.bank == pos.bank)
                        .map(|l| l.addr)
                })
                .ok_or("missing .vectors and no executable reset address in the final bank")?;
            let nmi = addr("nmi").unwrap_or(reset);
            let irq = addr("irq").unwrap_or(reset);
            let bytes = [nmi, reset, irq]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            self.write(
                &Source {
                    file: "<vectors>".into(),
                    line: 1,
                    column: 1,
                },
                pos,
                bytes,
                false,
            )?;
            self.image.warnings.push(format!("inferred vectors NMI ${nmi:04X}, RESET ${reset:04X}, IRQ ${irq:04X}, use .vectors to specify all three"));
        } else if count != 6 {
            return Err("partial interrupt vector table, supply all six bytes".into());
        }
        // AxROM has no fixed bank. Some MMC1 revisions also power up in
        // an unknown PRG mode. Supply a reset stub in each bank with no
        // vector table. AxROM selects the last bank at a conflict-safe $ff
        // byte. MMC1 bit 7 resets its serial register and forces PRG mode 3.
        // After either write, the next fetch is the last bank's JMP at $fff5.
        if matches!(m.id, 1 | 7) && pos.bank > 0 {
            let first = self.image.listing.len();
            let src = Source {
                file: format!("<{}-bootstrap>", m.name),
                line: 1,
                column: 1,
            };
            let mut bootstrap = false;
            for bank in 0..pos.bank {
                let here = Cursor::prg(cfg, m, bank, Some(0xfffa))?;
                let a = here.file_offset();
                let used = self.used[a..a + 6].iter().filter(|s| **s).count();
                if used == 6 {
                    continue;
                }
                if used != 0 {
                    return Err(format!("partial {} vectors in bank {bank}", m.name));
                }
                self.write(
                    &src,
                    Cursor {
                        addr: 0xfff0,
                        ..here
                    },
                    vec![0xa9, if m.id == 1 { 0x80 } else { pos.bank as u8 }],
                    true,
                )?;
                self.write(
                    &src,
                    Cursor {
                        addr: 0xfff2,
                        ..here
                    },
                    vec![0x8d, 0xf5, 0xff],
                    true,
                )?;
                self.write(
                    &src,
                    Cursor {
                        addr: 0xfff5,
                        ..here
                    },
                    vec![0xff],
                    false,
                )?;
                self.write(
                    &src,
                    Cursor {
                        addr: 0xfff6,
                        ..here
                    },
                    vec![0x40],
                    true,
                )?;
                self.write(&src, here, vec![0xf6, 0xff, 0xf0, 0xff, 0xf6, 0xff], false)?;
                bootstrap = true;
            }
            if bootstrap {
                let jump = vec![0x4c, self.image.rom[offset + 2], self.image.rom[offset + 3]];
                self.write(
                    &src,
                    Cursor {
                        addr: 0xfff5,
                        ..pos
                    },
                    jump,
                    true,
                )?;
                self.image.warnings.push(format!("{} reset stubs generated for banks without vectors. These banks use RTI for NMI and IRQ. Supply complete vectors for custom handlers.",m.name));
            }
            self.image.tag_rows(first, SegmentKind::Bootstrap);
        }
        Ok((self.image, fragment))
    }
}

pub fn link(objects: &[Object], cfg: &Config) -> Result<Image, Error> {
    archive::resolve(objects, &[], cfg, true).map(|(image, _)| image)
}

/// Link for direct execution, prohibiting even a trailing fallthrough into
/// unwritten PRG. Use link() when handling standalone instruction fragments.
pub fn link_executable(objects: &[Object], cfg: &Config) -> Result<Image, Error> {
    archive::resolve(objects, &[], cfg, false).map(|(image, _)| image)
}

pub(crate) fn link_selected<'a>(
    objects: impl Iterator<Item = &'a Object> + Clone,
    cfg: &Config,
    allow_fragments: bool,
    skipped: &[Vec<std::ops::Range<usize>>],
    audit: Option<&mut LinkAudit>,
    check: Option<archive::SelectedConstraint<'_>>,
) -> Result<Image, Error> {
    let source = Source {
        file: "<link>".into(),
        line: 1,
        column: 1,
    };
    let mapper = cfg.validate().map_err(|e| source.err("E3101", e))?;
    limits::validate_objects(objects.clone(), &source)?;
    let mut nodes = vec![];
    let boundary = Node {
        source: source.clone(),
        kind: Kind::Segment("CODE".into()),
    };
    let mut names = BTreeMap::<&str, &Source>::new();
    let mut budget_sites = std::collections::VecDeque::new();
    let mut timing = false;
    let mut fill_request: Option<(u8, &Source)> = None;
    for (unit, object) in objects.clone().enumerate() {
        let mut owners = None;
        // A new translation unit defaults to the current code cursor. The
        // preceding unit may have ended in RAM, CHR or its vector table.
        if !nodes.is_empty() && !object.nodes.is_empty() {
            nodes.push(&boundary);
        }
        let mut omitted = skipped
            .get(unit)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .peekable();
        for (i, node) in object.nodes.iter().enumerate() {
            if let Some(range) = omitted.peek()
                && i >= range.start
            {
                if i + 1 == range.end {
                    omitted.next();
                }
                continue;
            }
            match &node.kind {
                Kind::PrgFill(byte) => {
                    if let Some((previous, site)) = fill_request
                        && previous != *byte
                    {
                        return Err(node.source.err("E3101", format!(
                            "conflicting .prgfill ${byte:02X}. ${previous:02X} requested at {}:{}",
                            site.file, site.line
                        )));
                    }
                    fill_request.get_or_insert((*byte, &node.source));
                }
                Kind::Budget(_) => {
                    timing = true;
                    if audit.is_some() {
                        budget_sites.push_back((unit, &node.source));
                    }
                }
                Kind::Label(name) | Kind::Equ(name, _) => {
                    if let Some(prev) = names.insert(name, &node.source) {
                        return Err(node.source.err(
                            "E3106",
                            format!(
                                "duplicate symbol '{name}', first defined at {}:{}",
                                prev.file, prev.line
                            ),
                        ));
                    }
                }
                Kind::Reserve {
                    view: Some(name), ..
                } => {
                    let (fixed, defined) = owners.get_or_insert_with(|| {
                        (
                            object
                                .allocations
                                .iter()
                                .filter(|r| r.kind == SegmentKind::Fixed)
                                .map(|r| r.name.as_str())
                                .collect::<std::collections::BTreeSet<_>>(),
                            object.exports(),
                        )
                    });
                    if !fixed.contains(name.as_str()) || !defined.contains(name.as_str()) {
                        return Err(node.source.err("E3112",format!("RAM view owner '{name}' must be a fixed RAM allocation and symbol in this object")));
                    }
                }
                Kind::Instruction {
                    byte,
                    short,
                    explicit,
                    policy,
                    ..
                } => {
                    check_policy(cfg, *policy, *byte, *explicit)
                        .map_err(|e| node.source.err("E3004", e))?;
                    if let Some(short) = short {
                        check_policy(cfg, *policy, *short, *explicit)
                            .map_err(|e| node.source.err("E3004", e))?;
                    }
                }
                _ => {}
            }
            nodes.push(node);
        }
    }
    let mut packing = Packing::new(&nodes, objects.clone(), cfg, mapper)?;
    let emit = |packing: &mut Packing, mut audit: Option<&mut LinkAudit>| {
        let plan = plan(&nodes, cfg, mapper, packing)?;
        let guards = packing.guards(&nodes, &plan)?;
        let physical = control_relocations(&nodes, &plan, cfg, mapper, &guards)?;
        let mut out = Writer::new(cfg, &plan, fill_request.map(|(byte, _)| byte))
            .map_err(|e| source.err("E3101", e))?;
        if cfg.mapper == 1 && packing.has_dmc() {
            out.image.warnings.push("MMC1 DMC placement requires PRG mode 3 with the last 16 KiB mapped at $C000 for the entire sample, including looped playback".into());
        }
        let mut shared = BTreeMap::new();
        for object in objects.clone() {
            for allocation in &object.allocations {
                let err = |message: String| Error {
                    file: object.name.clone(),
                    line: 1,
                    column: 1,
                    code: "E3112".into(),
                    message,
                };
                if allocation.kind == SegmentKind::Shared
                    && let Some(previous) = shared.insert(allocation.name.as_str(), allocation)
                {
                    if previous != allocation {
                        return Err(err(format!(
                            "conflicting shared RAM reservation '{}'",
                            allocation.name
                        )));
                    }
                    continue;
                }
                out.claim_ram(allocation.clone(), cfg).map_err(err)?;
            }
        }
        if cfg.mapper == 2 && nodes.iter().any(|n| matches!(n.kind, Kind::FarCall { .. })) {
            let first = out.image.listing.len();
            out.reserve_uxrom_conflict_byte(&plan, cfg, mapper)
                .map_err(|e| source.err("E3107", e))?;
            out.image.tag_rows(first, SegmentKind::Conflict);
        }
        let mut active_routine = None;
        let mut contracts = Contracts::new(cfg, mapper, timing);
        for (node, item) in nodes.iter().zip(&plan.places) {
            let first = out.image.listing.len();
            if let Kind::Pack(spec) = node.kind
                && (matches!(spec.region, PackRegion::Switch | PackRegion::SwitchA)
                    || (timing && spec.region == PackRegion::Fixed))
            {
                let branched = guards.routine(item.pos.bank, item.pos.addr).is_some();
                active_routine = Some((first, &node.source, spec.region, branched));
            } else if matches!(node.kind, Kind::EndPack)
                && let Some((start, src, kind, branched)) = active_routine.take()
            {
                contracts.packed(&out.image.listing, start, src, kind, branched)?;
            }
            out.node(node, item, &plan, cfg, &mut contracts)
                .map_err(|e| {
                    let code = if item.pos.is_ram() && matches!(node.kind, Kind::Reserve { .. })
                        || matches!(node.kind, Kind::Reserve { view: Some(_), .. })
                    {
                        "E3112"
                    } else {
                        "E3107"
                    };
                    node.source.err(code, e)
                })?;
            match node.kind {
                Kind::Reserve { align: true, .. } => {
                    out.image.tag_rows(first, SegmentKind::Alignment)
                }
                Kind::Reserve { .. } => out.image.tag_rows(first, SegmentKind::Reservation),
                Kind::FarCall { .. } => out.image.tag_rows(first, SegmentKind::Trampoline),
                Kind::BankSelect { .. } => out.image.tag_rows(first, SegmentKind::Selector),
                _ => {}
            }
        }
        let timing = contracts.verify(
            &out.image.listing,
            budget_sites.clone(),
            audit.as_deref_mut(),
        );
        // A missed deadline can be recovered by placement. First
        // establish the nominal control-flow and hardware references.
        let pending = match timing {
            Err(e) if packing.capturing() => Some(e),
            Err(e) => return Err(e),
            Ok(()) => None,
        };
        if !out.image.ram_views.is_empty() {
            out.image.ram_views.sort_unstable_by_key(|r| r.start);
            out.image
                .check_views()
                .map_err(|e| source.err("E3112", e))?;
        }
        let (image, fragment) = out
            .finish(cfg, mapper)
            .map_err(|e| source.err("E3108", e))?;
        image.verify_layout(cfg, fragment && allow_fragments, &guards.gates, &physical)?;
        packing
            .check_ports(&image, cfg, mapper)
            .map_err(|e| source.err("E3113", e))?;
        packing.slides.observe(
            &nodes,
            &plan,
            &image,
            cfg,
            mapper,
            check.and_then(|(v, _)| v.profile),
        )?;
        if let Some(e) = pending {
            return Err(e);
        }
        if let Some(log) = audit {
            packing
                .record(log, &plan)
                .map_err(|e| source.err("E3100", e))?;
        }
        Ok(image)
    };
    match audit {
        Some(log) if log.placement.is_some() => packing.improve(nodes.len(), log, check, emit),
        _ if check.is_some() => {
            Err(source.err("E3100", "image constraint requires a placement search"))
        }
        other => emit(&mut packing, other),
    }
}
