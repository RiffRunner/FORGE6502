//! Keep measured profile samples separate from static estimates and assumptions.
pub mod brief;
mod hardware;
use super::*;
use forge_axiom::{Action, Effect, Node, Span, Value as Expr};
use project::Build;
use std::collections::BTreeSet;

pub fn attribute(profile: &mut Value, map: &Value) {
    let Some(lines) = map["instructions"].as_array() else {
        return;
    };
    let by_offset = lines
        .iter()
        .filter_map(|l| Some((l[0].as_u64()?, l)))
        .collect::<BTreeMap<_, _>>();
    let mut intervals = BTreeMap::new();
    let Some(names) = map["symbols"].as_object() else {
        return;
    };
    for (label, end) in names {
        let Some(name) = label.strip_prefix("__end_") else {
            continue;
        };
        if let (Some(bank), Some(start), Some(end)) = (
            map["banks"][name].as_u64(),
            map["symbols"][name].as_u64(),
            end.as_u64(),
        ) {
            intervals.insert((bank, start), (name, end));
        }
    }
    let mut stats = BTreeMap::<&str, (u64, u64)>::new();
    let mut unmatched = 0u64;
    if let Some(rows) = profile["hotspots"].as_array_mut() {
        for row in rows {
            let cost = row["cycles"].as_u64().unwrap_or(0);
            let Some(line) = row["offset"]
                .as_u64()
                .and_then(|n| n.checked_add(16))
                .and_then(|n| by_offset.get(&n))
            else {
                unmatched += cost;
                continue;
            };
            row["file"] = line[3].clone();
            row["line"] = line[4].clone();
            row["instruction"] = line[5].clone();
            row["bank"] = line[1].clone();
            if let (Some(bank), Some(pc)) = (line[1].as_u64(), line[2].as_u64())
                && let Some(((b, _), (name, end))) = intervals.range(..=(bank, pc)).next_back()
                && *b == bank
                && pc < *end
            {
                row["function"] = json!(name);
                let counts = stats.entry(name).or_default();
                counts.0 += cost;
                counts.1 += row["hits"].as_u64().unwrap_or(0);
            } else {
                unmatched += cost;
            }
        }
    }
    let mut sorted = stats.into_iter().collect::<Vec<_>>();
    sorted.sort_by_key(|(name, c)| (std::cmp::Reverse(c.0), *name));
    profile["functions"]=json!(sorted.into_iter().map(|(name,(cycles,hits))|json!({"function":name,"cycles":cycles,"instructions":hits})).collect::<Vec<_>>());
    profile["unattributed_instruction_cycles"] = json!(unmatched);
}

#[derive(Default)]
struct Access {
    reads: u8,
    writes: u8,
}
struct Walk<'a> {
    ir: &'a forge_axiom::Ir,
    ctx: u8,
    events: BTreeMap<String, Access>,
    warnings: Vec<Value>,
    warned: BTreeSet<(String, String)>,
    func: String,
}
type Defined = BTreeSet<String>;
impl Walk<'_> {
    fn warn(&mut self, code: &str, key: &str, span: Span, message: String, certainty: &str) {
        if self.warned.insert((code.to_string(), key.to_string())) {
            self.warnings.push(json!({"code":code,"certainty":certainty,"function":self.func,"span":span,"message":message}))
        }
    }
    fn read(&mut self, n: &str, span: Span, defined: &Defined) {
        let sym = &self.ir.symbols[n];
        self.events.entry(n.into()).or_default().reads |= self.ctx;
        if !defined.contains(n)
            && !defined.contains("*")
            && sym.init.is_empty()
            && sym.count.is_none()
            && matches!(sym.kind.as_str(), "zp" | "ram" | "field")
        {
            self.warn(
                "W1010",
                n,
                span,
                format!("{n} may be read before its first assignment on this reset path"),
                "potential",
            );
        }
        if sym.kind == "reg"
            && let Some(a) = sym.addr
            && ((0x2000..0x4000).contains(&a) && !matches!(a & 7, 2 | 4 | 7)
                || (0x4000..=0x4014).contains(&a))
        {
            self.warn(
                "W1011",
                n,
                span,
                format!("{n} reads a write-only register or open bus at ${a:04X}"),
                "potential",
            );
        }
    }
    fn expr(&mut self, x: &Expr, span: Span, defs: &mut Defined) {
        match &x.node {
            Node::Read(n, i) => {
                if let Some(i) = i {
                    self.expr(i, span, defs);
                }
                self.read(n, span, defs);
            }
            Node::Convert(_, v) => self.expr(v, span, defs),
            Node::Binary(_, l, r) | Node::Pair(l, r) => {
                self.expr(l, span, defs);
                self.expr(r, span, defs);
            }
            Node::Call(_, args) => {
                for a in args {
                    self.expr(a, span, defs);
                }
                defs.insert("*".into());
            }
            _ => {}
        }
    }
    fn body(&mut self, b: &[Action], defs: &mut Defined) {
        let mut dead = false;
        for a in b {
            let s = a.span;
            if dead && !matches!(a.effect, Effect::Label(_) | Effect::Raw(_)) {
                self.warn(
                    "W1012",
                    &format!("{}-{}", s.line, s.column),
                    s,
                    "no structured path reaches this statement".into(),
                    "warning",
                );
                break;
            }
            match &a.effect {
                Effect::Write(n, i, v) => {
                    if let Some(i) = i {
                        self.expr(i, s, defs);
                    }
                    self.expr(v, s, defs);
                    if i.is_some() && self.ir.symbols[n].ty == forge_axiom::Ty::Ptr8 {
                        self.read(n, s, defs);
                        defs.insert("*".into());
                    } else {
                        self.events.entry(n.clone()).or_default().writes |= self.ctx;
                        defs.insert(n.clone());
                    }
                }
                Effect::Call(_, args) => {
                    for a in args {
                        self.expr(a, s, defs);
                    }
                    defs.insert("*".into());
                }
                Effect::Check(value) => self.expr(value, s, defs),
                Effect::Broadcast(v, targets) => {
                    self.expr(v, s, defs);
                    for (n, index) in targets {
                        self.events.entry(n.clone()).or_default().writes |= self.ctx;
                        if index.is_none() {
                            defs.insert(n.clone());
                        }
                    }
                }
                Effect::Pack(n, i, values, _) => {
                    self.expr(i, s, defs);
                    for v in values {
                        self.expr(v, s, defs);
                    }
                    self.events.entry(n.clone()).or_default().writes |= self.ctx;
                    // A partial transfer does not establish that the rest
                    // of the array was initialized.
                }
                Effect::Unpack(p, i, dsts) => {
                    self.expr(i, s, defs);
                    self.read(p, s, defs);
                    for dst in dsts {
                        self.events.entry(dst.clone()).or_default().writes |= self.ctx;
                        defs.insert(dst.clone());
                    }
                }
                Effect::If(test, l, r) => {
                    self.expr(test, s, defs);
                    let mut other = defs.clone();
                    self.body(l, defs);
                    self.body(r, &mut other);
                    defs.retain(|d| other.contains(d));
                }
                Effect::Match(v, arms, other) => {
                    self.expr(v, s, defs);
                    let initial = defs.clone();
                    self.body(other, defs);
                    for (_, arm) in arms {
                        let mut branch = initial.clone();
                        self.body(arm, &mut branch);
                        defs.retain(|d| branch.contains(d));
                    }
                }
                Effect::Loop(test, b) => {
                    if let Some(t) = test {
                        self.expr(t, s, defs);
                    }
                    self.body(b, &mut defs.clone());
                }
                Effect::Return(v) => {
                    if let Some(x) = v {
                        self.expr(x, s, defs);
                    }
                    dead = true;
                }
                Effect::Break | Effect::Continue => dead = true,
                Effect::Raw(_) | Effect::Label(_) => {
                    dead = false;
                    defs.insert("*".into());
                }
            }
        }
    }
}
fn typed(b: &Build) -> Vec<Value> {
    let Some(o) = &b.ax else { return vec![] };
    let mut w = Walk {
        ir: &o.ir,
        ctx: 0,
        events: BTreeMap::new(),
        warnings: vec![],
        warned: BTreeSet::new(),
        func: String::new(),
    };
    for r in &o.ir.routines {
        w.func = r.name.clone();
        w.ctx = r.context;
        let mut defs = Defined::new();
        if !r.attrs.contains_key("reset") {
            defs.insert("*".into());
        }
        w.body(&r.body, &mut defs);
        if r.attrs.contains_key("nmi") {
            let limit = match o.ir.config.region.as_str() {
                "pal" => 7459,
                _ => 2273,
            };
            if let Some(x) = b.budgets.iter().find(|v| v["name"] == r.name) {
                if x["upper_instruction_cycles"]
                    .as_u64()
                    .is_some_and(|i| i > limit)
                {
                    w.warn("W1013",&r.name,r.span,format!("NMI upper bound exceeds the approximate {limit}-cycle VBlank interval. Measure PPU writes on the actual path."),"potential");
                }
                if o.ir.config.region == "pal"
                    && let Some(last) = x["last_oam_write_upper"].as_u64()
                    && last > 2557
                {
                    w.warn("W1026", &r.name, r.span,
                        format!("OAM write bound of {last} cycles can reach PAL refresh at scanline 265. Move OAM work earlier and check pal_oam_dma.overlaps and pal_oam_cpu.refresh_writes in a profile."),
                        "potential");
                }
            }
        }
    }
    for (name, e) in w.events {
        let sym = &o.ir.symbols[&name];
        if (e.reads | e.writes).count_ones() > 1
            && e.writes != 0
            && sym.ty.bytes() == 2
            && sym.kind != "reg"
        {
            w.warnings.push(json!({"code":"W1014","certainty":"potential","span":sym.span,"message":format!("interrupt and foreground accesses to {name} can observe different low and high bytes"),"symbol":name}));
        }
    }
    w.warnings
}

pub fn inspect(b: &Build) -> Vec<Value> {
    let mut warnings = typed(b);
    warnings.extend(b.unit.meta.assumptions().into_iter().map(|d| json!(d)));
    for l in b.image.listing.iter().filter(|l| l.code) {
        let op = forge_asm::opcode(l.bytes[0]);
        let mut warn = |code: &str, certainty: &str, msg: &str| {
            warnings.push(json!({"code":code,"certainty":certainty,"file":l.file,"line":l.line,"pc":l.addr,"bank":l.bank,"message":msg}))
        };
        if op.stability == forge_asm::Stability::Sensitive {
            warn("W1001", "unverified", "CPU-sensitive instruction");
        }
        if op.mode == forge_asm::Mode::Rel
            && l.addr.wrapping_add(2) >> 8
                != l.addr
                    .wrapping_add(2)
                    .wrapping_add_signed(l.bytes[1] as i8 as i16)
                    >> 8
        {
            warn("W1002", "performance", "taken branch crosses a page");
        }
    }
    hardware::inspect(b, &mut warnings);
    warnings
}

pub fn measure(b: &Build, frames: u32, limit: usize, v: &mut Value, args: &Args) -> R<()> {
    let mut machine = runtime::power_on(&b.image.rom, args)?;
    runtime::tag_timing(v, &machine);
    let mut profile = machine.profile(frames, &[])?;
    let mut debug = project::debug_map(&b.image);
    constraints::debug_vblank(&mut debug, &b.budgets);
    profile["phase"] = json!(machine.phase());
    runtime::ntsc::assess(&mut profile, &debug, false, 1)?;
    attribute(&mut profile, &debug);
    for key in ["pal_oam_dma", "pal_oam_cpu", "ntsc_vblank"] {
        if let Some(info) = profile.get_mut(key) {
            v[key] = info.take();
        }
    }
    for k in [
        "nmi",
        "total_cycles",
        "min_sp",
        "oam_dmas",
        "unattributed_instruction_cycles",
        "functions",
        "hotspots",
    ] {
        if let Some(rows) = profile[k].as_array_mut() {
            rows.truncate(limit);
        }
        v[k] = profile[k].take();
    }
    v["profile_frames"] = json!(frames);
    v["profile_input"] = json!("idle from reset");
    Ok(())
}
