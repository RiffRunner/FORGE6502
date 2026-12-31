//! Conservative linked longest paths with proven register trip counts. Costs are
//! CPU bus cycles. No bound is asserted for asynchronous DMC or nested IRQs.
use super::*;
use forge_asm::{Image, Line, Mode, opcode};
use forge_axiom::{Attrs, Span, Ty};
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Contract {
    pub name: String,
    pub attrs: Attrs,
    pub span: Span,
    pub parameters: Vec<Ty>,
    pub ret: Option<Ty>,
    pub context: u8,
}

use std::collections::BTreeSet;
mod window;
use window::Window;

#[derive(Clone, Default)]
struct Bound {
    time: Window,
    depth: i32,
    peak: i32,
    changed: BTreeSet<&'static str>,
}
fn operand(l: &Line) -> u16 {
    u16::from_le_bytes([
        l.bytes.get(1).copied().unwrap_or(0),
        l.bytes.get(2).copied().unwrap_or(0),
    ])
}
fn dest(l: &Line) -> u16 {
    if opcode(l.bytes[0]).mode == Mode::Rel {
        l.addr
            .wrapping_add(2)
            .wrapping_add_signed(l.bytes[1] as i8 as i16)
    } else {
        operand(l)
    }
}
pub fn cfg(img: &Image) -> Value {
    let mut rows = vec![];
    for l in img.listing.iter().filter(|l| l.code) {
        let op = opcode(l.bytes[0]);
        let mut edges = vec![];
        if op.mode == Mode::Rel || matches!(op.mnemonic, "JMP" | "JSR") && op.mode == Mode::Abs {
            edges.push(dest(l))
        }
        if !matches!(op.mnemonic, "RTI" | "RTS" | "JMP" | "BRK" | "JAM") {
            edges.push(l.addr.wrapping_add(op.len.into()))
        }
        rows.push(
            json!({"bank":l.bank,"address":l.addr,"op":op.mnemonic,"edges":edges,"line":l.line}),
        );
    }
    json!(rows)
}
fn note_writes(state: &mut Bound, line: &Line) {
    let detail = opcode(line.bytes[0]).details();
    for (letter, name) in [('A', "a"), ('X', "x"), ('Y', "y")] {
        if detail.registers_written.contains(letter) {
            state.changed.insert(name);
        }
    }
    if !detail.flags_written.is_empty() {
        state.changed.insert("flags");
    }
    if detail.flags_written.contains('C') {
        state.changed.insert("carry");
    }
}

struct Counted {
    after: u16,
    trips: u16,
    bound: Bound,
}
// Collapse single-entry register loops with acyclic interiors. A second
// reachable edge into the body still reaches the uncollapsed back edge and
// fails ordinary forward-flow checking. Counters run with byte wrap.
fn counted(img: &Image, code: &BTreeMap<u16, &Line>, start: u16) -> Option<Counted> {
    let init = *code.get(&start)?;
    let op = opcode(init.bytes[0]);
    let (reg, inc, dec, cmp) = match (op.mnemonic, op.mode) {
        ("LDX", Mode::Imm) => ('X', "INX", "DEX", "CPX"),
        ("LDY", Mode::Imm) => ('Y', "INY", "DEY", "CPY"),
        _ => return None,
    };
    let first = start.checked_add(2)?;
    let mut pc = first;
    let mut body = vec![];
    let mut bound = Bound {
        time: Window::delay(u64::from(op.cycles)),
        ..Default::default()
    };
    note_writes(&mut bound, init);
    let branch = loop {
        if pc.checked_sub(first)? > 126 {
            return None;
        }
        let line = *code.get(&pc)?;
        let op = opcode(line.bytes[0]);
        if op.mode == Mode::Rel && dest(line) <= pc {
            if op.mnemonic != "BNE" || dest(line) != first {
                return None;
            }
            break line;
        }
        if matches!(
            op.mnemonic,
            "JSR"
                | "JMP"
                | "RTI"
                | "RTS"
                | "BRK"
                | "JAM"
                | "PHP"
                | "PLP"
                | "PHA"
                | "PLA"
                | "TAS"
                | "LAS"
                | "TXS"
        ) {
            return None;
        }
        note_writes(&mut bound, line);
        body.push(line);
        pc = pc.checked_add(u16::from(op.len))?;
    };
    let last = *body.last()?;
    let compare = opcode(last.bytes[0]);
    let compared = compare.mnemonic == cmp && compare.mode == Mode::Imm;
    let stop = if compared { operand(last) as u8 } else { 0 };
    let step = body.len().checked_sub(if compared { 2 } else { 1 })?;
    let delta = match opcode(body[step].bytes[0]).mnemonic {
        x if x == inc => 1u8,
        x if x == dec => 255u8,
        _ => return None,
    };
    if body[..step]
        .iter()
        .any(|l| opcode(l.bytes[0]).details().registers_written.contains(reg))
    {
        return None;
    }
    // Every interior branch is forward and rejoins by the unique
    // increment/decrement. No path may skip it or enter at the compare.
    let branches = body
        .iter()
        .map(|l| {
            let op = opcode(l.bytes[0]);
            if op.mode != Mode::Rel {
                return Some(None);
            }
            let target = dest(l);
            let index = body.binary_search_by_key(&target, |m| m.addr).ok()?;
            (index <= step).then_some(Some((index, op.timing(l.addr, operand(l), None))))
        })
        .collect::<Option<Vec<_>>>()?;
    let mut tail = vec![Window::default(); body.len() + 1];
    let mut x = operand(init) as u8;
    let b = opcode(branch.bytes[0]).timing(pc, operand(branch), None);
    for trips in 1..=256u16 {
        // Worst remaining cost to the latch for this particular counter
        // value. Separate taken and fallthrough costs include page changes.
        for (i, line) in body.iter().enumerate().rev() {
            let op = opcode(line.bytes[0]);
            let known = (op.mode.index() == Some(reg)).then_some(x);
            if img.may_remap_indexed(line, known) {
                return None;
            }
            tail[i] = if let Some((target, cost)) = &branches[i] {
                Window::delay(u64::from(cost.min))
                    .then(tail[i + 1])?
                    .either(Window::delay(u64::from(cost.max)).then(tail[*target])?)
            } else {
                Window::instruction(op, line.addr, operand(line), known).then(tail[i + 1])?
            }
        }
        bound.time = bound.time.then(tail[0])?;
        x = x.wrapping_add(delta);
        if x == stop {
            bound.time = bound.time.then(Window::delay(u64::from(b.min)))?;
            return Some(Counted {
                after: pc.checked_add(2)?,
                trips,
                bound,
            });
        }
        bound.time = bound.time.then(Window::delay(u64::from(b.max)))?;
    }
    None
}
struct StaticCall<'a> {
    target: &'a Contract,
    resume: u16,
}
type StaticCalls<'a> = BTreeMap<(usize, u16), StaticCall<'a>>;

/// Check actual linked addresses, including imported objects. The two
/// JMPs are an ABI pair. Neither pushes or pops the hardware stack.
fn static_calls<'a>(routines: &'a [Contract], img: &Image) -> R<StaticCalls<'a>> {
    let mut calls = StaticCalls::new();
    let targets = routines
        .iter()
        .filter(|r| r.attrs.contains_key("static_return"))
        .collect::<Vec<_>>();
    if targets.is_empty() {
        return Ok(calls);
    }
    let code = img
        .listing
        .iter()
        .filter(|l| l.code)
        .map(|l| ((l.bank, l.addr), l))
        .collect::<BTreeMap<_, _>>();
    let mut entries = BTreeMap::new();
    for target in targets {
        let name = &target.name;
        let invalid = || format!("E0238 invalid static call or continuation for {name}");
        let bank = *img.symbol_banks.get(name).ok_or_else(invalid)?;
        let symbol = |key: &str| -> R<u16> {
            if img.symbol_banks.get(key) != Some(&bank) {
                return Err(invalid().into());
            }
            Ok(*img.symbols.get(key).ok_or_else(invalid)?)
        };
        let start = symbol(name)?;
        let end = symbol(&format!("__end_{name}"))?;
        let call = symbol(&format!("__call_{name}"))?;
        let back = symbol(&format!("__return_{name}"))?;
        let resume = symbol(&format!("__resume_{name}"))?;
        let jumps = |from, to| {
            code.get(&(bank, from))
                .is_some_and(|l| l.bytes[0] == 0x4c && dest(l) == to)
        };
        if !jumps(call, start)
            || !jumps(back, resume)
            || !(start..end).contains(&back)
            || (start..end).contains(&resume)
            || !code.contains_key(&(bank, resume))
            || calls
                .insert((bank, call), StaticCall { target, resume })
                .is_some()
            || entries.insert((bank, start), call).is_some()
        {
            return Err(invalid().into());
        }
    }
    for ((bank, pc), l) in code {
        let op = opcode(l.bytes[0]);
        if (op.mode == Mode::Rel || matches!(l.bytes[0], 0x4c | 0x20))
            && let Some(&expected) = entries.get(&(bank, dest(l)))
            && pc != expected
        {
            return Err(
                format!("E0238 extra entry to a static-return routine at ${pc:04X}").into(),
            );
        }
    }
    Ok(calls)
}

struct Checker<'a> {
    loops: BTreeMap<String, Vec<Value>>,
    img: &'a Image,
    routines: &'a [Contract],
    computed: BTreeMap<String, Bound>,
    active: BTreeSet<String>,
    static_calls: StaticCalls<'a>,
}
impl Checker<'_> {
    fn compute(&mut self, r: &Contract) -> R<Bound> {
        if let Some(done) = self.computed.get(&r.name) {
            return Ok(done.clone());
        }
        if self.active.len() >= 64 || !self.active.insert(r.name.clone()) {
            return Err("recursive or deeply nested calls".into());
        }
        let first = *self.img.symbols.get(&r.name).ok_or("missing routine")?;
        let end = *self
            .img
            .symbols
            .get(&format!("__end_{}", r.name))
            .ok_or("missing end label")?;
        let bank = *self.img.symbol_banks.get(&r.name).ok_or("missing bank")?;
        let static_exit = r
            .attrs
            .contains_key("static_return")
            .then(|| self.img.symbols[&format!("__return_{}", r.name)]);
        if first >= end {
            return Err("empty or discontiguous routine".into());
        }
        let code = self
            .img
            .listing
            .iter()
            .filter(|l| l.code && l.bank == bank && (first..end).contains(&l.addr))
            .map(|l| (l.addr, l))
            .collect::<BTreeMap<_, _>>();
        // Machine layout need not follow the order in which blocks execute.
        // Visit only reached PCs, summarize recognized counted loops, then
        // topologically sort the remaining graph. A back jump can be a join.
        let mut pending = BTreeSet::from([first]);
        let mut incoming = BTreeMap::from([(first, 0_usize)]);
        let mut paths = BTreeMap::<u16, Bound>::new();
        let mut nexts = BTreeMap::new();
        let mut groups = BTreeMap::new();
        while let Some(pc) = pending.pop_first() {
            let l = *code.get(&pc).ok_or("unknown instruction target")?;
            let op = opcode(l.bytes[0]);
            let mut next = vec![];
            if let Some(group) = counted(self.img, &code, pc) {
                next.push(group.after);
                self.loops.entry(r.name.clone()).or_default().push(json!({"address":pc,"iterations":group.trips,"upper_instruction_cycles":group.bound.time.cycles}));
                groups.insert(pc, group.bound);
            } else {
                if self.img.may_remap(l) {
                    return Err(format!("store at ${pc:04X} may remap the executing bank").into());
                }
                match op.mnemonic {
                    "RTS" | "RTI" => {}
                    "BRK" | "JAM" => return Err("interrupt or halt".into()),
                    "JMP" if op.mode == Mode::Ind => return Err("indirect jump".into()),
                    "JMP" if static_exit == Some(pc) => {}
                    "JMP" => next.push(
                        self.static_calls
                            .get(&(bank, pc))
                            .map_or_else(|| dest(l), |call| call.resume),
                    ),
                    _ => {
                        next.push(pc.wrapping_add(u16::from(op.len)));
                        if op.mode == Mode::Rel {
                            next.push(dest(l))
                        }
                    }
                }
            }
            for &edge in &next {
                if !code.contains_key(&edge) {
                    return Err(format!("unknown target at 0x{pc:04X}").into());
                }
                *incoming.entry(edge).or_insert_with(|| {
                    pending.insert(edge);
                    0
                }) += 1;
            }
            nexts.insert(pc, next);
        }
        let mut order = Vec::with_capacity(incoming.len());
        if incoming[&first] == 0 {
            pending.insert(first);
        }
        while let Some(pc) = pending.pop_first() {
            order.push(pc);
            for edge in &nexts[&pc] {
                let count = incoming.get_mut(edge).ok_or("unknown predecessor")?;
                *count -= 1;
                if *count == 0 {
                    pending.insert(*edge);
                }
            }
        }
        if order.len() != incoming.len() {
            return Err(format!("unproven loop in {}", r.name).into());
        }
        for pc in order.into_iter().rev() {
            let l = *code.get(&pc).ok_or("routine has no code at entry")?;
            let op = opcode(l.bytes[0]);
            let n = op.mnemonic;
            let mut state = Bound::default();
            let next = &nexts[&pc];
            if let Some(group) = groups.remove(&pc) {
                let mut tail: Bound = paths.get(&next[0]).ok_or("invalid loop exit")?.clone();
                tail.time = group.time.then(tail.time).ok_or("cycle bound overflow")?;
                tail.changed.extend(group.changed);
                paths.insert(pc, tail);
                continue;
            }
            for (j, target) in next.iter().enumerate() {
                let succ: &Bound = paths.get(target).ok_or("invalid control flow")?;
                if j > 0 && state.depth != succ.depth {
                    return Err("different stack depth along branches".into());
                }
                state.depth = succ.depth;
                state.peak = state.peak.max(succ.peak);
                state.changed.extend(&succ.changed);
                let penalty = if op.mode == Mode::Rel {
                    if j == 0 {
                        0
                    } else {
                        1 + u64::from(pc.wrapping_add(2) & 0xff00 != target & 0xff00)
                    }
                } else {
                    0
                };
                state.time = state.time.either(
                    Window::delay(penalty)
                        .then(succ.time)
                        .ok_or("cycle bound overflow")?,
                );
            }
            let base = if op.mode == Mode::Rel {
                Window::delay(u64::from(op.cycles))
            } else {
                Window::instruction(op, pc, operand(l), None)
            };
            if let Some(call) = self.static_calls.get(&(bank, pc)) {
                let sub = self.compute(call.target)?;
                state.time = sub.time.then(state.time).ok_or("cycle bound overflow")?;
                state.peak = state.peak.max(sub.peak);
                state.changed.extend(sub.changed);
            } else if n == "JSR" {
                let target = dest(l);
                let choices = self
                    .routines
                    .iter()
                    .filter(|f| self.img.symbols.get(&f.name) == Some(&target))
                    .collect::<Vec<_>>();
                if choices.len() != 1 || choices[0].attrs.contains_key("static_return") {
                    return Err("unresolved or ambiguous call".into());
                }
                let sub = self.compute(choices[0])?;
                state.time = sub.time.then(state.time).ok_or("cycle bound overflow")?;
                state.peak = state.peak.max(2 + sub.peak);
                state.changed.extend(sub.changed);
            }
            state.time = base.then(state.time).ok_or("cycle bound overflow")?;
            note_writes(&mut state, l);
            let delta = match n {
                "PHA" | "PHP" => 1,
                "PLA" | "PLP" => -1,
                "TXS" | "TAS" | "LAS" => return Err("dynamic stack pointer".into()),
                _ => 0,
            };
            state.depth += delta;
            state.peak = 0.max(state.peak + delta);
            if state.depth > 0 {
                return Err("unmatched stack push".into());
            }
            paths.insert(pc, state);
        }
        let mut bound = paths.remove(&first).ok_or("missing entry")?;
        if bound.depth != 0 {
            return Err("unbalanced stack".into());
        }
        if r.attrs.contains_key("nmi") || r.attrs.contains_key("irq") {
            bound.time = Window::delay(7)
                .then(bound.time)
                .ok_or("cycle bound overflow")?;
            bound.peak += 3
        }
        if bound.peak > 256 {
            return Err("stack requirement exceeds one page".into());
        }
        self.active.remove(&r.name);
        self.computed.insert(r.name.clone(), bound.clone());
        Ok(bound)
    }
}
pub fn debug_vblank(debug: &mut Value, reports: &[Value]) {
    if let Some(v) = reports.iter().find_map(|r| r.get("ntsc_vblank")) {
        debug["ntsc_vblank"] = v.clone();
    }
}

pub fn analyze(routines: &[Contract], img: &Image, region: &str) -> R<Vec<Value>> {
    let mut reports = vec![];
    let mut checker = Checker {
        static_calls: static_calls(routines, img)?,
        loops: BTreeMap::new(),
        img,
        routines,
        computed: BTreeMap::new(),
        active: BTreeSet::new(),
    };
    for r in routines {
        let stack = forge_axiom::attr_num(&r.attrs, "stack", r.span)?;
        let ppu_by = forge_axiom::attr_num(&r.attrs, "ppu_by", r.span)?;
        let oam_by = forge_axiom::attr_num(&r.attrs, "oam_by", r.span)?;
        let reserve = forge_axiom::vblank_reserve(&r.attrs, region, r.span)?;
        let limit = forge_axiom::attr_num(&r.attrs, "budget", r.span)?
            .or(forge_axiom::attr_num(&r.attrs, "cycles", r.span)?);
        if stack.is_none()
            && limit.is_none()
            && ppu_by.is_none()
            && oam_by.is_none()
            && reserve.is_none()
            && !r.attrs.contains_key("clobber")
            && !r.attrs.contains_key("preserve")
        {
            continue;
        }
        let bound = checker
            .compute(r)
            .map_err(|e| format!("E0161 cannot certify {}: {e}", r.name))?;
        if let Some(max) = limit
            && bound.time.cycles > max.into()
        {
            return Err(format!(
                "E0162 {} conservative bound {} exceeds {max} cycles",
                r.name, bound.time.cycles
            )
            .into());
        }
        for (code, resource, deadline, latest) in [
            ("E0166", "OAM", oam_by, bound.time.oam),
            ("E0167", "PPU", ppu_by, bound.time.ppu),
        ] {
            if let (Some(max), Some(last)) = (deadline, latest)
                && last > u64::from(max)
            {
                return Err(format!(
                    "{code} {} last possible {resource} write at or before cycle {last} exceeds the {max}-cycle bound. Move video work earlier or reduce its cost",
                    r.name,
                ).into());
            }
        }
        if let Some(max) = stack
            && bound.peak > i32::from(max)
        {
            return Err(format!(
                "E0165 {} peak stack {} exceeds {max} bytes",
                r.name, bound.peak
            )
            .into());
        }
        for key in ["clobber", "preserve"] {
            if let Some(v) = r.attrs.get(key) {
                let mut names = v.split(',').collect::<BTreeSet<_>>();
                if names
                    .iter()
                    .any(|s| !matches!(*s, "a" | "x" | "y" | "flags" | "sp" | "carry"))
                {
                    return Err("E0163 unknown machine resource".into());
                }
                if names.contains("flags") {
                    names.insert("carry");
                }
                for item in &bound.changed {
                    if names.contains(item) == (key == "preserve") {
                        return Err(format!("E0164 {} may change {item}", r.name).into());
                    }
                }
            }
        }
        let mut report = json!({
            "name":r.name,
            "counted_loops":checker.loops.get(&r.name).map_or(&[][..],Vec::as_slice),
            "upper_instruction_cycles":bound.time.cycles,"limit":limit,
            "last_oam_write_upper":bound.time.oam,"oam_by":oam_by,
            "last_ppu_write_upper":bound.time.ppu,"ppu_by":ppu_by,
            "may_change":bound.changed,"peak_stack":bound.peak,"stack_limit":stack
        });
        if let Some(cycles) = reserve {
            // 241:1 to 261:1. The last whole cycle must finish before
            // pre-render dot 1. All intervals here are exact integers.
            let window = forge_emulator::NTSC_VBLANK_DOTS;
            let limit = (window - 1) / 3;
            let allowance = u64::from(cycles);
            if allowance > limit || bound.time.cycles > limit - allowance {
                return Err(format!(
                    "E0169 {} requires up to {} cycles plus {cycles} reserved. Only {limit} whole CPU cycles fit in NTSC VBlank. Shorten the handler or move work to the foreground",
                    r.name, bound.time.cycles,
                ).into());
            }
            report["ntsc_vblank"] = json!({
                "handler":r.name,
                "pc":img.symbols[&r.name],
                "window_dots":window,
                "reserve_cycles":cycles,
                "service_upper_cycles":bound.time.cycles,
                "headroom_dots":window - 3 * bound.time.cycles,
                "remaining_dots":window - 3 * (bound.time.cycles + allowance),
            });
        }
        reports.push(report);
    }
    Ok(reports)
}
