use super::*;
mod locals;
mod resources;
pub use locals::{Local, LocalSlot};
pub use resources::Resources;
#[derive(Clone, Debug, Serialize)]
pub struct Ir {
    pub locals: Vec<Local>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub register_locals: BTreeMap<String, BTreeMap<String, char>>,
    pub slots: Vec<LocalSlot>,
    pub imports: BTreeMap<String, Import>,
    pub resources: BTreeMap<String, Resources>,
    pub flow: flow::Flow,
    pub config: Config,
    pub limits: BTreeMap<String, usize>,
    pub symbols: BTreeMap<String, Symbol>,
    pub routines: Vec<Routine>,
    pub zp_free: u16,
    pub ram_free: u16,
    pub warnings: Vec<Diagnostic>,
    pub call_graph: BTreeMap<String, BTreeSet<String>>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Import {
    pub symbol: String,
    pub args: Vec<(String, Ty)>,
    pub ret: Option<Ty>,
    pub span: Span,
}
#[derive(Clone, Debug, Serialize)]
pub struct Symbol {
    pub stride: u16,
    pub ty: Ty,
    pub count: Option<u16>,
    pub kind: String,
    pub addr: Option<u16>,
    pub init: Vec<i32>,
    pub span: Span,
}
impl Symbol {
    pub(crate) fn window_count(&self, base: u16) -> u16 {
        (self.count.unwrap_or(256) - base).min(256 / self.stride)
    }
    pub(crate) fn split_index<'a>(&self, index: &'a Value) -> (u16, u16, &'a Value) {
        if let Node::Window(base, local) = &index.node {
            (base * self.stride, self.window_count(*base), local.as_ref())
        } else {
            (0, self.count.unwrap_or(256), index)
        }
    }
    pub(crate) fn ordinary(&self) -> bool {
        matches!(self.kind.as_str(), "zp" | "ram" | "param" | "local")
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct Routine {
    pub name: String,
    pub args: Vec<String>,
    pub ret: Option<Ty>,
    pub attrs: Attrs,
    pub span: Span,
    pub body: Vec<Action>,
    pub context: u8,
    pub opt: Opt,
}
#[derive(Clone, Debug, Serialize)]
pub struct Action {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub rare: bool,
    pub span: Span,
    pub effect: Effect,
}
#[derive(Clone, Debug, Serialize)]
pub enum Effect {
    Write(String, Option<Value>, Value),
    // One evaluation, followed by ordered stores to fixed global addresses.
    // A destination index is in elements, never bytes.
    Broadcast(Value, Vec<(String, Option<u16>)>),
    Call(String, Vec<Value>),
    If(Value, Vec<Action>, Vec<Action>),
    Loop(Option<Value>, Vec<Action>),
    Break,
    Continue,
    Return(Option<Value>),
    Raw(String),
    Label(String),
    Unpack(String, Value, Vec<String>),
    Pack(String, Value, Vec<Value>, u8),
    Check(Value),
    Match(Value, Vec<(i32, Vec<Action>)>, Vec<Action>),
}
#[derive(Clone, Debug, Serialize)]
pub struct Value {
    pub ty: Ty,
    pub node: Node,
}
#[derive(Clone, Debug, Serialize)]
pub enum Node {
    Imm(i32),
    Address(String),
    Pair(Box<Value>, Box<Value>),
    Read(String, Option<Box<Value>>),
    // Only as the index of a read or write. The base is in elements.
    Window(u16, Box<Value>),
    Convert(String, Box<Value>),
    Call(String, Vec<Value>),
    Binary(String, Box<Value>, Box<Value>),
}
impl Value {
    // A dynamic row keeps its original base index in Y. Restrict each
    // byte to total scalar operations whose lowering leaves Y unchanged.
    // A checked operation could fault after publishing a partial row.
    pub(crate) fn packable(&self) -> bool {
        self.ty == Ty::U8
            && match &self.node {
                Node::Imm(_) | Node::Read(_, None) => true,
                Node::Convert(op, a) => op == "~" && a.packable(),
                Node::Binary(op, a, b) => {
                    matches!(
                        op.as_str(),
                        "&" | "|" | "^" | "+%" | "-%" | "+|" | "-|" | "<<" | ">>"
                    ) && a.packable()
                        && b.packable()
                }
                _ => false,
            }
    }

    pub fn imm(&self) -> Option<i32> {
        if let Node::Imm(n) = self.node {
            Some(n)
        } else {
            None
        }
    }
    fn val(ty: Ty, v: i32) -> Self {
        Self {
            ty,
            node: Node::Imm(v),
        }
    }
}
pub const MEMORY_RESOURCES: [&str; 7] = ["zp", "ram", "sram", "prg", "chr", "prg_bank", "chr_bank"];
fn settings(
    target: &BTreeMap<String, String>,
    options: &Options,
) -> Result<(Config, BTreeMap<String, usize>)> {
    let mut cfg = Config::default();
    let mut limits = BTreeMap::new();
    let sp = Span {
        line: 1,
        column: 1,
        ..Default::default()
    };
    for (k, v) in target {
        let bad = || diag(sp, "E0100", format!("unsupported setting {k} = {v}"));
        match k.as_str() {
            "mapper" => {
                cfg.mapper = forge_asm::MAPPERS
                    .iter()
                    .find(|m| m.name == v)
                    .ok_or_else(bad)?
                    .id;
            }
            "submapper" => cfg.submapper = v.parse().map_err(|_| bad())?,
            "prg" | "chr" => {
                let n = v
                    .strip_suffix("KiB")
                    .unwrap_or(v)
                    .parse::<usize>()
                    .map_err(|_| bad())?;
                if n > 4096 {
                    return Err(bad());
                }
                if k == "prg" {
                    cfg.prg_kib = n
                } else {
                    cfg.chr_kib = n
                }
            }
            "region" => cfg.region = v.clone(),
            "mirroring" => cfg.mirroring = v.clone(),
            "battery" => cfg.battery = v.parse().map_err(|_| bad())?,
            "nes2" => cfg.nes2 = v.parse().map_err(|_| bad())?,
            "opcodes" => cfg.policy = v.parse().map_err(|_| bad())?,
            key if key.starts_with("max_") => {
                let resource = &key[4..];
                if !MEMORY_RESOURCES.contains(&resource) {
                    return Err(bad());
                }
                let size = if let Some(k) = v.strip_suffix("KiB") {
                    k.parse::<usize>().ok().and_then(|n| n.checked_mul(1024))
                } else {
                    number(v).and_then(|x| usize::try_from(x).ok())
                }
                .ok_or_else(bad)?;
                limits.insert(resource.to_owned(), size);
            }
            _ => return Err(bad()),
        }
    }
    if let Some(policy) = options.policy {
        cfg.policy = policy
    }
    if cfg.submapper != 0
        && (!cfg.nes2
            || !forge_asm::mapper(cfg.mapper).is_some_and(|m| m.accepts_submapper(cfg.submapper)))
    {
        return err(
            sp,
            "E0239",
            "use NES 2.0 for submapper 1 on VRC4a or 1/2 on UxROM, CNROM and AxROM. Other targets require 0",
        );
    }
    if matches!(cfg.mapper, 5 | 12 | 21) {
        cfg.validate()
            .map_err(|message| diag(sp, "E0100", message))?;
    }
    Ok((cfg, limits))
}
fn attrs(a: &Attrs, keys: &[&str], s: Span) -> Result<()> {
    for (k, v) in a {
        if keys.contains(&k.as_str()) && matches!(k.as_str(), "reads" | "writes") {
            continue;
        }
        if !keys.contains(&k.as_str())
            || matches!(
                k.as_str(),
                "reset"
                    | "nmi"
                    | "irq"
                    | "page"
                    | "noinline"
                    | "mask_irq"
                    | "columns"
                    | "static_return"
            ) != v.is_empty()
        {
            return err(s, "E0101", format!("invalid attribute @{k}({v})"));
        }
    }
    Ok(())
}
/// A slide replaces the routine's fixed origin, in one explicit PRG bank.
/// CPU windows are checked by the linker against the final cartridge.
pub(crate) fn origin_range(a: &Attrs, sp: Span) -> Result<Option<(u16, u16)>> {
    let Some(range) = a.get("slide") else {
        return Ok(None);
    };
    let parse = |s: &str| number(s).and_then(|n| u16::try_from(n).ok());
    if a.contains_key("bank")
        && !a.contains_key("at")
        && !a.contains_key("align")
        && let Some((lo, hi)) = range.split_once(',')
        && let (Some(first), Some(last)) = (parse(lo), parse(hi))
        && first >= 0x8000
        && first < last
        && last - first <= 255
    {
        return Ok(Some((first, last)));
    }
    err(
        sp,
        "E0240",
        "use @bank(n) @slide(first,last) with 2 to 256 consecutive PRG addresses. Omit @at and @align",
    )
}

/// Whole CPU cycles to keep free for interrupt latency and external stalls.
/// The caller requests headroom. It is not an assertion about the CPU phase.
pub fn vblank_reserve(a: &Attrs, region: &str, sp: Span) -> Result<Option<u16>> {
    let Some(value) = a.get("vblank") else {
        return Ok(None);
    };
    if region != "ntsc" || !a.contains_key("nmi") {
        return err(
            sp,
            "E0168",
            "use @vblank(reserve=N) on an NTSC @nmi handler",
        );
    }
    let amount = value
        .strip_prefix("reserve=")
        .and_then(number)
        .and_then(|n| u16::try_from(n).ok())
        .ok_or_else(|| {
            diag(
                sp,
                "E0168",
                "set @vblank(reserve=N) to a nonnegative CPU cycle count",
            )
        })?;
    Ok(Some(amount))
}

pub fn attr_num(a: &Attrs, key: &str, sp: Span) -> Result<Option<u16>> {
    a.get(key)
        .map(|v| {
            number(
                v.strip_prefix("max=")
                    .or_else(|| v.strip_prefix("cycles="))
                    .unwrap_or(v),
            )
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| diag(sp, "E0102", format!("invalid @{key} value")))
        })
        .transpose()
}
struct Lower<'a> {
    ir: Ir,
    fns: BTreeMap<String, &'a Function>,
    params: BTreeMap<String, String>,
    current: String,
    ram: Vec<bool>,
    depth: u16,
    steps: usize,
    table_index: Option<(String, u8)>,
    table_work: usize,
    labels: BTreeSet<String>,
    banks: BTreeMap<String, u16>,
    rom_at: BTreeMap<String, u16>,
}
impl Lower<'_> {
    fn allocate(&mut self, k: &str, len: u16, a: &Attrs, s: Span) -> Result<u16> {
        let (lo, hi) = match k {
            "zp" => (0, 0xe0),
            "sram" => (0x6000, 0x8000),
            _ => (0x200, 0x800),
        };
        let fixed = attr_num(a, "at", s)?;
        let align = attr_num(a, "align", s)?.unwrap_or(1);
        if !align.is_power_of_two() {
            return err(s, "E0103", "alignment must be a power of two");
        }
        if len == 0 || len > hi - lo {
            return err(s, "E0104", format!("{k} allocation too large or empty"));
        }
        for i in lo..=hi - len {
            if fixed.is_some_and(|x| i != x)
                || i % align != 0
                || (a.contains_key("page") && i / 256 != (i + len - 1) / 256)
            {
                continue;
            }
            let region = &mut self.ram[i as usize..(i + len) as usize];
            if !region.iter().any(|x| *x) {
                region.fill(true);
                return Ok(i);
            }
        }
        err(
            s,
            "E0105",
            format!("no available {k} placement for {len} bytes with {a:?}"),
        )
    }
    fn name(&self, n: &str) -> String {
        self.params.get(n).cloned().unwrap_or_else(|| n.into())
    }
    fn symbol(&self, n: &str, s: Span) -> Result<&Symbol> {
        self.ir
            .symbols
            .get(n)
            .filter(|v| {
                !matches!(v.kind.as_str(), "param" | "local")
                    || self.params.values().any(|name| name == n)
            })
            .ok_or_else(|| diag(s, "E0106", format!("unknown value '{n}'")))
    }
    fn hint(&self, e: &Expr) -> Option<Ty> {
        match &e.kind {
            Kind::Var(n) if n == "true" || n == "false" => Some(Ty::Bool),
            Kind::Var(n) | Kind::Index(n, _) | Kind::Window(n, _, _) => {
                self.ir.symbols.get(&self.name(n)).map(|x| {
                    if x.ty == Ty::Ptr8 && matches!(e.kind, Kind::Index(..)) {
                        Ty::U8
                    } else {
                        x.ty
                    }
                })
            }
            Kind::Invoke(n, _) => match n.as_str() {
                "hi" | "u8" => Some(Ty::U8),
                "u16" | "len" | "target_prg_kib" | "target_chr_kib" | "target_mapper" => {
                    Some(Ty::U16)
                }
                "bankof" => Some(Ty::U8),
                "q4" => Some(Ty::Q4),
                "q8" => Some(Ty::Q8),
                "ptr8" | "addr" => Some(Ty::Ptr8),
                "i8" => Some(Ty::I8),
                "i16" => Some(Ty::I16),
                _ => self.fns.get(n).and_then(|f| f.ret),
            },
            Kind::Binary(op, a, b) => {
                if compare(op) || op == "&&" || op == "||" {
                    Some(Ty::Bool)
                } else {
                    self.hint(a).or_else(|| self.hint(b))
                }
            }
            Kind::Unary(op, a) => {
                if op == "!" {
                    Some(Ty::Bool)
                } else {
                    self.hint(a)
                }
            }
            _ => None,
        }
    }
    fn invoke(&mut self, n: &str, args: &[Expr], s: Span) -> Result<(Option<Ty>, Vec<Value>)> {
        let f = *self
            .fns
            .get(n)
            .ok_or_else(|| diag(s, "E0107", format!("unknown function {n}")))?;
        if args.len() != f.args.len()
            || ["reset", "nmi", "irq"]
                .iter()
                .any(|k| f.attrs.contains_key(*k))
        {
            return err(
                s,
                "E0108",
                format!(
                    "invalid call to {n}, expected {} arguments and ordinary function",
                    f.args.len()
                ),
            );
        }
        self.ir
            .call_graph
            .entry(self.current.clone())
            .or_default()
            .insert(n.into());
        Ok((
            f.ret,
            args.iter()
                .zip(&f.args)
                .map(|(e, (_, t))| self.value(e, Some(*t)))
                .collect::<Result<_>>()?,
        ))
    }
    fn index(&mut self, n: &str, access: &Expr, s: Span) -> Result<Option<Box<Value>>> {
        let sym = self.symbol(n, s)?;
        if sym.kind == "packed" {
            return err(s, "E0170", "use a named field to access packed storage");
        }
        let pointer = sym.ty == Ty::Ptr8;
        let count = sym.count;
        let i = match &access.kind {
            Kind::Window(_, base, offset) => {
                let Some(total) =
                    count.filter(|_| !pointer && sym.stride != 0 && sym.stride <= 256)
                else {
                    return err(
                        s,
                        "E0214",
                        "two-part indexing requires an array with a stride of 1..256 bytes",
                    );
                };
                let Some(k) = self.value(base, Some(Ty::U16))?.imm() else {
                    return err(
                        base.span,
                        "E0214",
                        "window base must be a compile-time u16 element index",
                    );
                };
                if k < 0 || k >= i32::from(total) {
                    return err(base.span, "E0110", "window starts outside the array");
                }
                let base = k as u16;
                let bound = self.ir.symbols[n].window_count(base);
                let local = self.value(offset, Some(Ty::U8))?;
                let v = if let Some(j) = local.imm() {
                    if j < 0 || j >= i32::from(bound) {
                        return err(
                            offset.span,
                            "E0110",
                            format!("window starting at {base} has {bound} elements"),
                        );
                    }
                    Value::val(Ty::U16, k + j)
                } else {
                    Value {
                        ty: Ty::U16,
                        node: Node::Window(base, Box::new(local)),
                    }
                };
                return Ok(Some(Box::new(v)));
            }
            Kind::Index(_, i) => Some(i.as_ref()),
            _ => None,
        };
        if pointer && let Some(index) = i {
            return self.value(index, Some(Ty::U8)).map(|x| Some(Box::new(x)));
        }
        if i.is_some() != count.is_some() {
            return err(
                s,
                "E0109",
                "array access requires one index and scalar access none",
            );
        }
        if let Some(e) = i {
            let v = self.value(e, Some(Ty::U8))?;
            if v.imm().is_none()
                && u32::from(count.unwrap()) * u32::from(self.ir.symbols[n].stride) > 256
            {
                return err(
                    e.span,
                    "E0171",
                    "dynamic index spans more than 256 bytes, use array[constant_base, index]",
                );
            }
            if v.imm().is_some_and(|x| x >= count.unwrap() as i32) {
                return err(e.span, "E0110", "index outside array");
            }
            Ok(Some(Box::new(v)))
        } else {
            Ok(None)
        }
    }
    fn value(&mut self, e: &Expr, want: Option<Ty>) -> Result<Value> {
        let s = e.span;
        if self.table_index.is_some() {
            self.table_work += 1;
            if self.table_work > 1_048_576 {
                return err(
                    s,
                    "E0213",
                    "constant table evaluation exceeds 1,048,576 expression nodes",
                );
            }
        }
        let val = match &e.kind {
            Kind::EnumValue(t, v) => Value::val(*t, *v),
            Kind::Num(x) => {
                let t = want.unwrap_or(if *x > 255 { Ty::U16 } else { Ty::U8 });
                if !t.fits(*x) || matches!(t, Ty::Bool | Ty::Enum(_) | Ty::Q4 | Ty::Q8 | Ty::Ptr8) {
                    return err(s, "E0111", format!("literal {x} invalid for {t:?}"));
                }
                Value::val(t, *x)
            }
            Kind::Var(n) if n == "true" || n == "false" => {
                Value::val(Ty::Bool, (n == "true") as i32)
            }
            Kind::Var(n) if self.table_index.as_ref().is_some_and(|(var, _)| var == n) => {
                Value::val(Ty::U8, i32::from(self.table_index.as_ref().unwrap().1))
            }
            Kind::Var(n) | Kind::Index(n, _) | Kind::Window(n, _, _) => {
                let name = self.name(n);
                let idx = self.index(&name, e, s)?;
                let sym = self.symbol(&name, s)?;
                if sym.kind == "const" && sym.count.is_none() {
                    Value::val(sym.ty, sym.init[0])
                } else if sym.kind == "const"
                    && self.table_index.is_some()
                    && let Some(i) = idx.as_ref().and_then(|v| v.imm())
                    && let Some(&x) = sym.init.get(i as usize)
                {
                    Value::val(sym.ty, x)
                } else {
                    Value {
                        ty: if sym.ty == Ty::Ptr8 && idx.is_some() {
                            Ty::U8
                        } else {
                            sym.ty
                        },
                        node: Node::Read(name, idx),
                    }
                }
            }
            Kind::Invoke(n, args)
                if matches!(
                    n.as_str(),
                    "target_mapper" | "target_prg_kib" | "target_chr_kib"
                ) =>
            {
                if !args.is_empty() {
                    return err(s, "E0243", format!("{n}() takes no arguments"));
                }
                let cfg = &self.ir.config;
                let value = match n.as_str() {
                    "target_mapper" => usize::from(cfg.mapper),
                    "target_prg_kib" => cfg.prg_kib,
                    _ => cfg.chr_kib,
                };
                let units = u16::try_from(value)
                    .map_err(|_| diag(s, "E0243", "target metadata exceeds u16"))?;
                Value::val(Ty::U16, i32::from(units))
            }
            Kind::Invoke(n, args) if matches!(n.as_str(), "addr" | "len" | "bankof") => {
                let [
                    Expr {
                        kind: Kind::Var(k), ..
                    },
                ] = args.as_slice()
                else {
                    return err(s, "E0172", format!("{n} requires one storage name"));
                };
                let name = self.name(k);
                let sym = self.symbol(&name, s)?;
                if sym.kind == "local" {
                    return err(
                        s,
                        "E0220",
                        "a local cannot escape its block or expose a physical address",
                    );
                }
                if n == "len" {
                    Value::val(
                        Ty::U16,
                        i32::from(
                            sym.count
                                .ok_or_else(|| diag(s, "E0172", "len requires an array"))?,
                        ),
                    )
                } else if n == "bankof" {
                    let bank = self
                        .banks
                        .get(&name)
                        .filter(|b| **b <= 255)
                        .ok_or_else(|| {
                            diag(
                                s,
                                "E0172",
                                "bankof requires ROM data with a bank number in 0..255",
                            )
                        })?;
                    Value::val(Ty::U8, i32::from(*bank))
                } else if let Some(addr) = sym.addr.or_else(|| self.rom_at.get(&name).copied()) {
                    Value::val(Ty::Ptr8, addr as i32)
                } else if self.banks.contains_key(&name) {
                    Value {
                        ty: Ty::Ptr8,
                        node: Node::Address(name),
                    }
                } else {
                    return err(s, "E0172", "constant has no storage address");
                }
            }
            Kind::Invoke(n, args) if n == "ptr8" && args.len() == 2 => {
                let lo = self.value(&args[0], Some(Ty::U8))?;
                let hi = self.value(&args[1], Some(Ty::U8))?;
                match (lo.imm(), hi.imm()) {
                    (Some(l), Some(h)) => Value::val(Ty::Ptr8, l + h * 256),
                    _ => Value {
                        ty: Ty::Ptr8,
                        node: Node::Pair(Box::new(lo), Box::new(hi)),
                    },
                }
            }
            Kind::Invoke(n, args) if n == "q4" || n == "q8" => {
                let [whole, part] = args.as_slice() else {
                    return err(
                        s,
                        "E0173",
                        "fixed constructor requires whole and fractional components",
                    );
                };
                let w = self.value(whole, Some(Ty::U8))?.imm();
                let f = self.value(part, Some(Ty::U8))?.imm();
                let scale = if n == "q4" { 16 } else { 256 };
                if !w.is_some_and(|v| v < scale) || !f.is_some_and(|v| v < scale) {
                    return err(s, "E0173", "invalid fixed-point constant");
                }
                Value::val(self.hint(e).unwrap(), w.unwrap() * scale + f.unwrap())
            }
            Kind::Invoke(n, args)
                if matches!(n.as_str(), "hi" | "u8" | "u16" | "i8" | "i16" | "ptr8") =>
            {
                if args.len() != 1 {
                    return err(s, "E0112", "conversion takes one argument");
                }
                let a = self.value(&args[0], None)?;
                let ty = self.hint(e).unwrap();
                if let Some(x) = a.imm() {
                    Value::val(
                        ty,
                        ty.wrap(if n == "hi" { (x & a.ty.mask()) >> 8 } else { x }),
                    )
                } else {
                    Value {
                        ty,
                        node: Node::Convert(n.clone(), Box::new(a)),
                    }
                }
            }
            Kind::Invoke(n, args) => {
                let (ret, vs) = self.invoke(n, args, s)?;
                Value {
                    ty: ret.ok_or_else(|| diag(s, "E0113", "void function used as a value"))?,
                    node: Node::Call(n.clone(), vs),
                }
            }
            Kind::Unary(op, a) => {
                if op == "-" {
                    if let Kind::Num(n) = a.kind {
                        let t = want.unwrap_or(if n > 128 { Ty::I16 } else { Ty::I8 });
                        if t.signed() && t.fits(-n) {
                            return Ok(Value::val(t, -n));
                        }
                    }
                    return err(s, "E0114", "use 0 -% value for runtime negation");
                }
                let v = self.value(a, if op == "!" { Some(Ty::Bool) } else { want })?;
                if op == "~" && matches!(v.ty, Ty::Bool | Ty::Enum(_) | Ty::Ptr8) {
                    return err(s, "E0115", "bitwise complement requires a numeric type");
                }
                let mask = if op == "!" { 1 } else { v.ty.mask() };
                if let Some(x) = v.imm() {
                    Value::val(v.ty, v.ty.wrap(x ^ mask))
                } else {
                    Value {
                        ty: v.ty,
                        node: Node::Convert(op.clone(), Box::new(v)),
                    }
                }
            }
            Kind::Binary(op, a, b) => {
                let logical = op == "&&" || op == "||";
                let cmp = compare(op);
                let shift = op == "<<" || op == ">>";
                let hint = if logical {
                    Some(Ty::Bool)
                } else {
                    self.hint(a)
                        .or_else(|| if shift { None } else { self.hint(b) })
                        .or(if cmp { None } else { want })
                };
                let l = self.value(a, hint)?;
                let t = l.ty;
                let offset = t == Ty::Ptr8 && matches!(op.as_str(), "+%" | "-%");
                let r = self.value(
                    b,
                    Some(if shift {
                        Ty::U8
                    } else if offset {
                        Ty::U16
                    } else {
                        t
                    }),
                )?;
                if matches!(t, Ty::Bool | Ty::Enum(_) | Ty::Ptr8)
                    && !logical
                    && !offset
                    && !matches!(op.as_str(), "==" | "!=")
                {
                    return err(s, "E0116", "arithmetic not supported on bool, enum or ptr8");
                }
                if shift
                    && !r
                        .imm()
                        .is_some_and(|x| x >= 0 && x < i32::from(t.bytes()) * 8)
                {
                    return err(
                        s,
                        "E0117",
                        "shift must be a constant smaller than the type width",
                    );
                }
                let ty = if cmp || logical { Ty::Bool } else { t };
                if let (Some(x), Some(y)) = (l.imm(), r.imm()) {
                    Value::val(ty, fold(t, op, x, y, s)?)
                } else {
                    if matches!(op.as_str(), "+" | "-" | "*") {
                        return err(
                            s,
                            "E0118",
                            "runtime arithmetic requires explicit wrapping (%), checked (?) or saturating (|) operator",
                        );
                    }
                    Value {
                        ty,
                        node: Node::Binary(op.clone(), Box::new(l), Box::new(r)),
                    }
                }
            }
        };
        if let Some(t) = want
            && t != val.ty
        {
            return err(
                s,
                "E0120",
                format!(
                    "expected {t:?}, found {:?}, use explicit conversion",
                    val.ty
                ),
            );
        }
        Ok(val)
    }
    fn actions(&mut self, b: &[Stmt], ret: Option<Ty>) -> Result<Vec<Action>> {
        let mut out = vec![];
        let mut scope = vec![];
        for st in b {
            let s = st.span;
            self.steps += 1;
            if self.steps > 65536 {
                return err(s, "E0121", "expanded program exceeds 65536 statements");
            }
            let effect = match &st.op {
                Op::Local(storage, name, ty, init) => {
                    let i = self.ir.locals.len();
                    if i >= 4096 {
                        return err(s, "E0221", "more than 4096 expanded locals");
                    }
                    if name.starts_with("__")
                        || matches!(name.as_str(), "true" | "false" | "local" | "ram" | "zp")
                        || self.params.contains_key(name)
                        || self.ir.symbols.contains_key(name)
                        || self.fns.contains_key(name)
                        || self.labels.contains(name)
                    {
                        return err(
                            s,
                            "E0222",
                            format!("local {name} is reserved or shadows a visible name"),
                        );
                    }
                    if *ty == Ty::Ptr8 && *storage == Placement::Ram {
                        return err(s, "E0223", "local ptr8 needs a zero-page slot");
                    }
                    let value = self.value(init, Some(*ty))?;
                    let sym = format!("__local_{i}_{}", self.current);
                    self.params.insert(name.clone(), sym.clone());
                    self.ir.symbols.insert(
                        sym.clone(),
                        Symbol {
                            stride: ty.bytes(),
                            ty: *ty,
                            kind: "local".into(),
                            addr: None,
                            count: None,
                            init: vec![],
                            span: s,
                        },
                    );
                    self.ir.locals.push(Local {
                        owner: self.current.clone(),
                        name: name.clone(),
                        symbol: sym.clone(),
                        placement: *storage,
                        first: self.steps,
                        last: self.steps,
                    });
                    scope.push(i);
                    Effect::Write(sym, None, value)
                }
                Op::Set(lhs, op, rhs) => {
                    let n = match &lhs.kind {
                        Kind::Var(n) | Kind::Index(n, _) | Kind::Window(n, _, _) => self.name(n),
                        _ => return err(s, "E0122", "invalid assignment target"),
                    };
                    let sym = self.symbol(&n, s)?;
                    if sym.kind == "const" || sym.kind == "rom" {
                        return err(s, "E0123", "write to read-only storage");
                    }
                    let ty = if sym.ty == Ty::Ptr8 && matches!(&lhs.kind, Kind::Index(..)) {
                        Ty::U8
                    } else {
                        sym.ty
                    };
                    let index = self.index(&n, lhs, s)?.map(|b| *b);
                    let v = if op == "=" {
                        self.value(rhs, Some(ty))?
                    } else {
                        if index.is_some() {
                            return err(
                                s,
                                "E0124",
                                "use explicit indexed read and write for arrays",
                            );
                        }
                        self.value(
                            &Expr {
                                span: s,
                                kind: Kind::Binary(
                                    op[..op.len() - 1].into(),
                                    Box::new(lhs.clone()),
                                    Box::new(rhs.clone()),
                                ),
                            },
                            Some(ty),
                        )?
                    };
                    Effect::Write(n, index, v)
                }
                Op::Call(e) => {
                    let Kind::Invoke(n, a) = &e.kind else {
                        unreachable!()
                    };
                    if n == "broadcast" {
                        let invalid = |span| {
                            diag(
                                span,
                                "E0233",
                                "broadcast(value, dst, dst, ...) needs one u8 value and 2–256 writable global u8 targets with constant indices",
                            )
                        };
                        if !(3..=257).contains(&a.len()) {
                            return Err(invalid(s));
                        }
                        let value = self.value(&a[0], Some(Ty::U8))?;
                        let mut destinations = Vec::with_capacity(a.len() - 1);
                        for target in &a[1..] {
                            let name = match &target.kind {
                                Kind::Var(n) | Kind::Index(n, _) | Kind::Window(n, _, _) => {
                                    self.name(n)
                                }
                                _ => return Err(invalid(target.span)),
                            };
                            let sym = self.symbol(&name, target.span)?;
                            if sym.ty != Ty::U8
                                || !matches!(
                                    sym.kind.as_str(),
                                    "reg" | "ram" | "zp" | "sram" | "view" | "field"
                                )
                            {
                                return Err(invalid(target.span));
                            }
                            let index = self
                                .index(&name, target, target.span)?
                                .map(|i| {
                                    i.imm()
                                        .and_then(|v| u16::try_from(v).ok())
                                        .ok_or_else(|| invalid(target.span))
                                })
                                .transpose()?;
                            destinations.push((name, index));
                        }
                        Effect::Broadcast(value, destinations)
                    } else if n == "pack" || n == "pack_stride" {
                        let first = if n == "pack" { 2 } else { 3 };
                        let invalid = || {
                            diag(
                                s,
                                "E0199",
                                "pack(buffer, offset, bytes...) needs a 1..256 byte RAM array, one u8 offset and scalar u8 sources",
                            )
                        };
                        if !(first + 1..=first + 256).contains(&a.len()) {
                            return Err(invalid());
                        }
                        let Kind::Var(k) = &a[0].kind else {
                            return Err(invalid());
                        };
                        let dest = self.name(k);
                        let sym = self.symbol(&dest, s)?;
                        let len = sym.count.ok_or_else(invalid)?;
                        if sym.kind != "ram" || sym.ty != Ty::U8 || sym.stride != 1 || len > 256 {
                            return Err(invalid());
                        }
                        let bytes = &a[first..];
                        let idx = self.value(&a[1], Some(Ty::U8))?;
                        let stride = if first == 2 {
                            1
                        } else {
                            self.value(&a[2], Some(Ty::U8))?
                                .imm()
                                .and_then(|k| u8::try_from(k).ok())
                                .filter(|k| *k != 0)
                                .ok_or_else(|| {
                                    diag(
                                        a[2].span,
                                        "E0199",
                                        "pack_stride needs a constant byte distance from 1 to 255",
                                    )
                                })?
                        };
                        let width = 1 + (bytes.len() - 1) * usize::from(stride);
                        if width > usize::from(len)
                            || idx
                                .imm()
                                .is_some_and(|i| i as usize + width > usize::from(len))
                        {
                            return err(a[1].span, "E0110", "packed write extends past the array");
                        }
                        let mut values = Vec::with_capacity(bytes.len());
                        for e in bytes {
                            let v = self.value(e, Some(Ty::U8))?;
                            if !v.packable() {
                                return err(
                                    e.span,
                                    "E0199",
                                    "pack needs a scalar u8 expression with bit operations, wrapping or saturating addition or subtraction. Assign other values to locals first",
                                );
                            }
                            values.push(v);
                        }
                        Effect::Pack(dest, idx, values, stride)
                    } else if n == "unpack" {
                        let invalid = || {
                            diag(
                                s,
                                "E0192",
                                "unpack(ptr8, u8 offset, one or more u8 storage names) reads up to 256 consecutive bytes",
                            )
                        };
                        if !(3..=258).contains(&a.len()) {
                            return Err(invalid());
                        }
                        let Kind::Var(k) = &a[0].kind else {
                            return Err(invalid());
                        };
                        let ptr = self.name(k);
                        if self.symbol(&ptr, s)?.ty != Ty::Ptr8 {
                            return Err(invalid());
                        }
                        let index = self.value(&a[1], Some(Ty::U8))?;
                        let mut dst = vec![];
                        for e in &a[2..] {
                            let Kind::Var(d) = &e.kind else {
                                return Err(invalid());
                            };
                            let d = self.name(d);
                            let sym = self.symbol(&d, s)?;
                            if sym.ty != Ty::U8
                                || sym.count.is_some()
                                || sym.addr.is_none() && sym.kind != "local"
                                || sym.kind == "packed"
                            {
                                return Err(invalid());
                            }
                            dst.push(d);
                        }
                        Effect::Unpack(ptr, index, dst)
                    } else {
                        Effect::Call(n.clone(), self.invoke(n, a, s)?.1)
                    }
                }
                Op::Match(sel, arms, otherwise) => {
                    let v = self.value(sel, None)?;
                    if v.ty.bytes() != 1 {
                        return err(s, "E0174", "match requires a byte selector");
                    }
                    let mut seen = BTreeSet::new();
                    let mut branches = vec![];
                    for (k, body) in arms {
                        let val = self
                            .value(k, Some(v.ty))?
                            .imm()
                            .ok_or_else(|| diag(k.span, "E0175", "expected constant case"))?;
                        if !seen.insert(val) {
                            return err(k.span, "E0176", "duplicate case");
                        }
                        branches.push((val, self.actions(body, ret)?));
                    }
                    Effect::Match(v, branches, self.actions(otherwise, ret)?)
                }
                Op::If(c, a, b) => Effect::If(
                    self.value(c, Some(Ty::Bool))?,
                    self.actions(a, ret)?,
                    self.actions(b, ret)?,
                ),
                Op::While(c, body) => {
                    self.depth += 1;
                    let b = self.actions(body, ret)?;
                    self.depth -= 1;
                    Effect::Loop(
                        c.as_ref()
                            .map(|e| self.value(e, Some(Ty::Bool)))
                            .transpose()?,
                        b,
                    )
                }
                Op::Repeat(n, b) | Op::IndexedRepeat(n, _, b) => {
                    if *n == 0 || *n > 256 || b.is_empty() {
                        return err(
                            s,
                            "E0125",
                            "repeat requires 1..256 iterations and a nonempty body",
                        );
                    }
                    let binding = if let Op::IndexedRepeat(_, name, _) = &st.op {
                        if name.starts_with("__")
                            || name.contains('.')
                            || matches!(name.as_str(), "true" | "false")
                            || self.params.contains_key(name)
                            || self.ir.symbols.contains_key(name)
                            || self.fns.contains_key(name)
                            || self.labels.contains(name)
                        {
                            return err(
                                s,
                                "E0212",
                                format!("repeat index '{name}' must be a fresh identifier"),
                            );
                        }
                        self.ir.symbols.insert(
                            name.clone(),
                            Symbol {
                                stride: 1,
                                ty: Ty::U8,
                                count: None,
                                kind: "const".into(),
                                addr: None,
                                init: vec![0],
                                span: s,
                            },
                        );
                        Some(name)
                    } else {
                        None
                    };
                    for i in 0..*n {
                        if let Some(name) = binding {
                            self.ir.symbols.get_mut(name).unwrap().init[0] = i32::from(i);
                        }
                        out.extend(self.actions(b, ret).map_err(|mut e| {
                            if let Some(name) = binding {
                                e.message = format!("repeat {name}={i}: {}", e.message);
                            }
                            e
                        })?);
                    }
                    if let Some(name) = binding {
                        self.ir.symbols.remove(name);
                    }
                    continue;
                }
                Op::Break | Op::Continue => {
                    if self.depth == 0 {
                        return err(s, "E0126", "loop control outside loop");
                    }
                    if matches!(st.op, Op::Break) {
                        Effect::Break
                    } else {
                        Effect::Continue
                    }
                }
                Op::Return(v) => {
                    if ret.is_some() != v.is_some() {
                        return err(s, "E0127", "return value does not match signature");
                    }
                    Effect::Return(v.as_ref().map(|e| self.value(e, ret)).transpose()?)
                }
                Op::Asm(a) => Effect::Raw(a.clone()),
                Op::Label(n) => {
                    if n.starts_with("__")
                        || !self.labels.insert(n.clone())
                        || self.ir.symbols.contains_key(n)
                        || self.fns.contains_key(n)
                    {
                        return err(s, "E0191", "reserved or duplicate source label");
                    }
                    Effect::Label(n.clone())
                }
                Op::Assert(c) => Effect::Check(self.value(c, Some(Ty::Bool))?),
            };
            out.push(Action {
                span: s,
                effect,
                rare: st.rare,
            })
        }
        for index in scope {
            let binding = &mut self.ir.locals[index];
            binding.last = self.steps;
            self.params.remove(&binding.name);
        }
        Ok(out)
    }
}
pub(super) fn compare(op: &str) -> bool {
    matches!(op, "==" | "!=" | "<" | "<=" | ">" | ">=")
}
pub(super) fn fold(t: Ty, op: &str, x: i32, y: i32, s: Span) -> Result<i32> {
    let z = match op {
        "==" => (x == y) as i32,
        "!=" => (x != y) as i32,
        "<" => (x < y) as i32,
        ">" => (x > y) as i32,
        "<=" => (x <= y) as i32,
        ">=" => (x >= y) as i32,
        "&&" | "&" => x & y,
        "||" | "|" => x | y,
        "^" => x ^ y,
        "<<" => t.wrap(x << y),
        ">>" => x >> y,
        "+%" | "+?" | "+|" | "+" => x + y,
        "-%" | "-?" | "-|" | "-" => x - y,
        "*%" | "*|" | "*?" | "*" => {
            let product = (i64::from(x) * i64::from(y)) >> t.fraction();
            return match op {
                "*%" => Ok(t.wrap(product as i32)),
                "*|" => Ok(product.clamp(i64::from(t.min()), i64::from(t.max())) as i32),
                _ if product < i64::from(t.min()) || product > i64::from(t.max()) => {
                    err(s, "E0130", "constant overflow")
                }
                _ => Ok(product as i32),
            };
        }
        "/" | "%" => {
            if y == 0 {
                return err(s, "E0131", "division by zero");
            }
            if op == "/" {
                (x << t.fraction()) / y
            } else {
                x % y
            }
        }
        _ => return err(s, "E0132", "invalid operator"),
    };
    if op.ends_with('%') && op != "%" {
        Ok(t.wrap(z))
    } else if op == "+|" || op == "-|" {
        Ok(z.clamp(t.min(), t.max()))
    } else if !t.fits(z) {
        err(s, "E0130", "constant overflow")
    } else {
        Ok(z)
    }
}

fn returns(b: &[Action]) -> bool {
    b.iter().any(|a| match &a.effect {
        Effect::Return(_) => true,
        Effect::If(_, a, b) => returns(a) && returns(b),
        Effect::Match(_, arms, other) => {
            arms.iter().all(|(_, body)| returns(body)) && returns(other)
        }
        _ => false,
    })
}
pub fn lower(p: &Program, options: &Options) -> Result<Ir> {
    lower_with_limits(p, options, &BTreeMap::new())
}
pub fn lower_with_limits(
    p: &Program,
    options: &Options,
    extra: &BTreeMap<String, usize>,
) -> Result<Ir> {
    lower_configured(p, options, extra, &p.target)
}

/// Check immutable syntax against the current manifest and CLI settings.
pub fn lower_configured(
    p: &Program,
    options: &Options,
    extra: &BTreeMap<String, usize>,
    target: &BTreeMap<String, String>,
) -> Result<Ir> {
    let (config, mut limits) = settings(target, options)?;
    if let Some(asset) = p.graphics.first() {
        let Some(board) = forge_asm::mapper(config.mapper) else {
            return err(
                asset.span,
                "E0242",
                "select a supported mapper before placing CHR assets",
            );
        };
        let unit = board.chr_bank_kib * 1024;
        let mut starts = BTreeSet::new();
        for asset in &p.graphics {
            if usize::from(asset.offset) >= unit
                || usize::from(asset.bank) * unit >= config.chr_kib * 1024
                || !starts.insert((asset.bank, asset.offset))
            {
                return err(
                    asset.span,
                    "E0242",
                    format!(
                        "choose a distinct CHR ROM bank and byte offset within a {unit}-byte bank on {}",
                        board.name
                    ),
                );
            }
        }
    }
    for (name, &size) in extra {
        limits
            .entry(name.clone())
            .and_modify(|n| *n = (*n).min(size))
            .or_insert(size);
    }
    let mut l = Lower {
        ir: Ir {
            locals: Vec::new(),
            register_locals: BTreeMap::new(),
            slots: Vec::new(),
            imports: BTreeMap::new(),
            resources: BTreeMap::new(),
            flow: flow::Flow::default(),
            config,
            limits,
            symbols: BTreeMap::new(),
            routines: vec![],
            warnings: vec![],
            zp_free: 0,
            ram_free: 0,
            call_graph: BTreeMap::new(),
        },
        fns: BTreeMap::new(),
        params: BTreeMap::new(),
        current: String::new(),
        ram: vec![false; 32768],
        depth: 0,
        steps: 0,
        table_index: None,
        table_work: 0,
        labels: BTreeSet::new(),
        banks: BTreeMap::new(),
        rom_at: BTreeMap::new(),
    };
    let mut names = BTreeSet::new();
    let mut handlers = BTreeSet::new();
    let custom = p
        .vectors
        .as_deref()
        .map(|s| s.split(',').collect::<Vec<_>>());
    for (n, s) in p
        .globals
        .iter()
        .map(|g| (&g.name, g.span))
        .chain(p.functions.iter().map(|f| (&f.name, f.span)))
    {
        if n.starts_with("__")
            || matches!(
                n.as_str(),
                "true"
                    | "false"
                    | "u8"
                    | "u16"
                    | "i8"
                    | "i16"
                    | "hi"
                    | "q4"
                    | "q8"
                    | "ptr8"
                    | "addr"
                    | "bankof"
                    | "target_mapper"
                    | "target_prg_kib"
                    | "target_chr_kib"
                    | "len"
                    | "unpack"
                    | "pack"
                    | "pack_stride"
                    | "broadcast"
                    | "local"
            )
            || !names.insert(n.clone())
        {
            return err(s, "E0133", format!("reserved or duplicate name {n}"));
        }
    }
    for f in &p.functions {
        if f.native {
            attrs(&f.attrs, &["link"], f.span)?;
            let target = f.attrs.get("link").unwrap_or(&f.name);
            let mut arg_names = BTreeSet::new();
            if f.args.len() > 3
                || f.args.iter().map(|(_, t)| t.bytes()).sum::<u16>() > 3
                || !target.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                || !target
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'.')
                || f.args.iter().any(|(n, _)| !arg_names.insert(n))
            {
                return err(
                    f.span,
                    "E0190",
                    "native ABI accepts a symbol name and up to three unique argument bytes in A,X,Y",
                );
            }
            l.ir.imports.insert(
                f.name.clone(),
                Import {
                    symbol: target.clone(),
                    args: f.args.clone(),
                    ret: f.ret,
                    span: f.span,
                },
            );
            l.fns.insert(f.name.clone(), f);
            l.ir.call_graph.insert(f.name.clone(), BTreeSet::new());
            continue;
        }
        // A JSR-callable AXIOM routine must never be entered through an
        // interrupt vector. Only explicitly bound handlers end in RTI.
        if let Some(v) = &custom {
            for (label, kind) in v.iter().zip(["nmi", "reset", "irq"]) {
                if *label == f.name && (kind == "reset" || !f.attrs.contains_key(kind)) {
                    return err(
                        f.span,
                        "E0134",
                        format!(
                            "{} is the custom {kind} entry. Use a native reset and a matching @nmi or @irq handler",
                            f.name
                        ),
                    );
                }
            }
        }
        attrs(
            &f.attrs,
            &[
                "reset",
                "nmi",
                "irq",
                "bank",
                "at",
                "slide",
                "align",
                "opt",
                "budget",
                "cycles",
                "ppu_by",
                "oam_by",
                "vblank",
                "noinline",
                "static_return",
                "opcodes",
                "clobber",
                "preserve",
                "mask_irq",
                "switch",
                "stack",
                "only",
                "registers",
                "assume",
                "reads",
                "writes",
                "noalias",
            ],
            f.span,
        )?;
        let mut count = 0;
        for h in ["reset", "nmi", "irq"] {
            if f.attrs.contains_key(h) {
                count += 1;
                if !handlers.insert(h)
                    || !f.args.is_empty()
                    || f.ret.is_some()
                    || count > 1
                    || custom.as_ref().is_some_and(|v| {
                        h == "reset"
                            || v.get(if h == "nmi" { 0 } else { 2 }).copied()
                                != Some(f.name.as_str())
                    })
                {
                    return err(
                        f.span,
                        "E0134",
                        "invalid or duplicate handler. Custom vectors require a native reset and matching @nmi or @irq names",
                    );
                }
            }
        }
        for key in [
            "bank", "at", "align", "budget", "cycles", "stack", "ppu_by", "oam_by",
        ] {
            attr_num(&f.attrs, key, f.span)?;
        }
        origin_range(&f.attrs, f.span)?;
        vblank_reserve(&f.attrs, &l.ir.config.region, f.span)?;
        if f.attrs.contains_key("budget") && f.attrs.contains_key("cycles") {
            return err(f.span, "E0135", "specify one cycle budget");
        }
        if f.attrs.contains_key("mask_irq") && count != 0 {
            return err(
                f.span,
                "E0182",
                "@mask_irq is only valid on regular functions",
            );
        }
        if let (Some(c), Some(p)) = (f.attrs.get("clobber"), f.attrs.get("preserve"))
            && c.split(',').any(|x| {
                p.split(',')
                    .any(|y| x == y || matches!((x, y), ("flags", "carry") | ("carry", "flags")))
            })
        {
            return err(f.span, "E0183", "conflicting @clobber and @preserve");
        }
        if let (Some(a), Some(b)) = (
            attr_num(&f.attrs, "at", f.span)?,
            attr_num(&f.attrs, "align", f.span)?,
        ) && (!b.is_power_of_two() || a % b != 0)
        {
            return err(f.span, "E0184", "@at does not satisfy @align");
        }
        l.fns.insert(f.name.clone(), f);
        l.ir.call_graph.insert(f.name.clone(), BTreeSet::new());
    }
    let mut fixed = BTreeMap::new();
    for g in &p.globals {
        let s = g.span;
        let k = g.kind.as_str();
        let len =
            g.ty.bytes()
                .checked_mul(g.count.unwrap_or(1))
                .ok_or_else(|| diag(s, "E0136", "allocation overflow"))?;
        if g.ty == Ty::Ptr8 && (k != "zp" || g.count.is_some()) {
            return err(s, "E0177", "ptr8 requires a zero page scalar");
        }
        if len == 0 {
            return err(s, "E0136", "array must be nonempty");
        }
        match k {
            "reg" => {
                attrs(&g.attrs, &["access", "assume"], s)?;
                if let Some(mode) = g.attrs.get("access")
                    && !matches!(mode.as_str(), "read" | "write" | "rw")
                {
                    return err(
                        s,
                        "E0226",
                        "use @access(read), @access(write) or @access(rw) on a register view",
                    );
                }
            }
            "const" if g.count.is_none() => attrs(&g.attrs, &[], s)?,
            "rom" | "const" => {
                attrs(&g.attrs, &["bank", "align", "page", "at", "incbin"], s)?;
                if let Some(al) = attr_num(&g.attrs, "align", s)?
                    && (!al.is_power_of_two()
                        || attr_num(&g.attrs, "at", s)?.is_some_and(|a| a % al != 0))
                {
                    return err(
                        s,
                        "E0184",
                        "ROM placement must satisfy a power-of-two alignment",
                    );
                }
                let bank = attr_num(&g.attrs, "bank", s)?
                    .unwrap_or(emit::default_bank(&l.ir.config) as u16);
                l.banks.insert(g.name.clone(), bank);
                if let Some(at) = attr_num(&g.attrs, "at", s)? {
                    l.rom_at.insert(g.name.clone(), at);
                }
            }
            "zp" | "ram" if g.attrs.contains_key("view") => {
                attrs(&g.attrs, &["view"], s)?;
                if !g.init.is_empty()
                    || g.table.is_some()
                    || p.packed.contains_key(&g.name)
                    || g.ty == Ty::Bool
                {
                    return err(
                        s,
                        "E0232",
                        "a RAM view requires an uninitialized integer, fixed-point value or zero-page pointer",
                    );
                }
            }
            _ if p.packed.get(&g.name).is_some_and(|(_, n)| n.is_some()) => {
                attrs(&g.attrs, &["at", "align", "page", "columns"], s)?
            }
            _ => attrs(&g.attrs, &["at", "align", "page", "range"], s)?,
        }
        if g.attrs.contains_key("at") && matches!(k, "ram" | "zp" | "sram") {
            fixed.insert(g.name.clone(), l.allocate(k, len, &g.attrs, s)?);
        }
    }
    for g in &p.globals {
        let s = g.span;
        let k = g.kind.as_str();
        let len = g.ty.bytes() * g.count.unwrap_or(1);
        let mut init = vec![];
        if let Some(table) = &g.table {
            let index = &table.index;
            if !matches!(k, "const" | "rom")
                || !matches!(g.count, Some(1..=256))
                || !g.init.is_empty()
                || g.attrs.contains_key("incbin")
            {
                return err(
                    s,
                    "E0212",
                    "table(index, expression) requires a const or rom array with 1..256 entries",
                );
            }
            if names.contains(index)
                || index.starts_with("__")
                || index.contains('.')
                || matches!(index.as_str(), "true" | "false")
            {
                return err(
                    s,
                    "E0212",
                    format!("table index '{index}' must be a fresh identifier"),
                );
            }
            for i in 0..g.count.unwrap() {
                l.table_index = Some((index.clone(), i as u8));
                let v = l.value(&table.expression, Some(g.ty)).map_err(|mut e| {
                    e.message = format!("{}[{i}]: {}", g.name, e.message);
                    e
                })?;
                init.push(v.imm().ok_or_else(|| {
                    diag(
                        table.expression.span,
                        "E0137",
                        format!("{}[{i}] must evaluate to a compile-time constant", g.name),
                    )
                })?);
            }
            l.table_index = None;
        }
        for e in &g.init {
            let v = l.value(e, Some(if k == "reg" { Ty::U16 } else { g.ty }))?;
            init.push(
                v.imm()
                    .ok_or_else(|| diag(e.span, "E0137", "initializer must be constant"))?,
            )
        }
        if !g.attrs.contains_key("incbin")
            && (matches!(k, "const" | "rom" | "reg") || !init.is_empty())
            && init.len()
                != if k == "reg" {
                    1
                } else {
                    g.count.unwrap_or(1) as usize
                }
        {
            return err(
                s,
                "E0138",
                format!("wrong initializer length for {}", g.name),
            );
        }
        if k == "sram" && !l.ir.config.battery && !matches!(l.ir.config.mapper, 1 | 4) {
            return err(
                s,
                "E0185",
                "SRAM requires a cartridge configured for PRG RAM",
            );
        }
        if k == "reg"
            && let Some(assumption) = g.attrs.get("assume")
        {
            if assumption != "stack_reserved"
                || custom.is_none()
                || init[0] < 0x100
                || init[0] + i32::from(len) > 0x200
            {
                return err(
                    s,
                    "E0231",
                    "@assume(stack_reserved) requires custom vectors and a volatile view wholly within $0100–$01FF",
                );
            }
            l.ir.warnings
                .push(stack_reserved_warning(&g.name, init[0] as u16, len, s));
        } else if k == "reg" && init[0] < 0x2000 {
            return err(
                s,
                "E0186",
                "use @at on zp or ram for internal RAM, including its mirrors",
            );
        }
        // A view is a name for owned bytes. Its placement consumes exactly
        // the owner's storage and bypasses the first-fit allocator.
        let mut kind = k;
        let addr = match k {
            "reg" => {
                if init[0] + i32::from(len) > 65536 {
                    return err(s, "E0139", "register crosses address limit");
                }
                Some(init[0] as u16)
            }
            "const" | "rom" => None,
            "zp" | "ram" if g.attrs.contains_key("view") => {
                let invalid = || {
                    diag(
                        s,
                        "E0232",
                        "use @view(owner,byte_offset) within a preceding [u8;N] allocation in the same zp or ram region",
                    )
                };
                let (base, raw) = g.attrs["view"].split_once(',').ok_or_else(invalid)?;
                let off = number(raw)
                    .and_then(|x| u16::try_from(x).ok())
                    .ok_or_else(invalid)?;
                let owner = l.ir.symbols.get(base).ok_or_else(invalid)?;
                if owner.kind != k
                    || owner.ty != Ty::U8
                    || p.packed.contains_key(base)
                    || u32::from(off) + u32::from(len) > u32::from(owner.count.unwrap_or(0))
                {
                    return Err(invalid());
                }
                kind = "view";
                Some(owner.addr.ok_or_else(invalid)? + off)
            }
            _ => Some(if let Some(a) = fixed.get(&g.name) {
                *a
            } else {
                l.allocate(k, len, &g.attrs, s)?
            }),
        };
        if p.vectors.is_some() && matches!(k, "ram" | "zp" | "sram") && !init.is_empty() {
            return err(s, "E0140", "explicit initializers require @reset");
        }
        l.ir.symbols.insert(
            g.name.clone(),
            Symbol {
                stride: g.ty.bytes(),
                ty: g.ty,
                count: g.count,
                kind: kind.into(),
                addr,
                init,
                span: s,
            },
        );
    }
    for (base, (layout, count)) in &p.packed {
        let columns = p
            .globals
            .iter()
            .find(|g| g.name == *base)
            .unwrap()
            .attrs
            .contains_key("columns");
        let sym = l.ir.symbols.get_mut(base).unwrap();
        let span = sym.span;
        let mut addr = sym.addr.unwrap();
        sym.kind = "packed".into();
        let records = count.unwrap_or(1);
        let stride = sym.count.unwrap() / records;
        sym.stride = stride;
        sym.count = *count;
        for (field, ty) in &p.layouts[layout] {
            let name = format!("{base}.{field}");
            if *ty == Ty::Ptr8 || !names.insert(name.clone()) {
                return err(span, "E0178", "invalid or duplicate packed field");
            }
            l.ir.symbols.insert(
                name,
                Symbol {
                    stride: if columns { ty.bytes() } else { stride },
                    ty: *ty,
                    count: *count,
                    kind: "field".into(),
                    addr: Some(addr),
                    init: vec![],
                    span,
                },
            );
            addr += ty.bytes() * if columns { records } else { 1 };
        }
    }
    for e in &p.assertions {
        if l.value(e, Some(Ty::Bool))?.imm() != Some(1) {
            return err(
                e.span,
                "E0141",
                "compile-time assertion failed or is not constant",
            );
        }
    }
    for f in &p.functions {
        if f.native {
            continue;
        }
        if let Some(shadow) = f.attrs.get("switch")
            && (!matches!(l.ir.config.mapper, 1 | 2 | 4 | 12 | 21)
                || f.ret.is_some()
                || !f.attrs.contains_key("bank")
                || !l
                    .ir
                    .symbols
                    .get(shadow)
                    .is_some_and(|sym| sym.ty == Ty::U8 && sym.count.is_none() && sym.kind == "zp"))
        {
            return err(
                f.span,
                "E0187",
                "@switch requires a void @bank function and u8 zero-page bank shadow on MMC1, UxROM, MMC3, SL-5020B or VRC4a",
            );
        }
        l.params.clear();
        l.current = f.name.clone();
        let mut slot = attr_num(&f.attrs, "registers", f.span)?;
        if let Some(start) = slot
            && (f.args.is_empty()
                || f.args.len() > 3
                || f.args.iter().map(|p| p.1.bytes()).sum::<u16>() > 3
                || start >= 0xe0
                || f.attrs.contains_key("switch"))
        {
            return err(
                f.span,
                "E0195",
                "@registers(zp_base) requires 1..3 argument bytes, a zero-page base and a direct call",
            );
        }
        let mut args = vec![];
        for (n, t) in &f.args {
            let sym = format!("{}_{}", f.name, n);
            if !names.insert(sym.clone())
                || names.contains(n)
                || l.params.insert(n.clone(), sym.clone()).is_some()
            {
                return err(
                    f.span,
                    "E0142",
                    format!("duplicate or shadowing parameter {n}"),
                );
            }
            let placement = if let Some(x) = slot {
                slot = Some(x + t.bytes());
                Attrs::from([("at".into(), x.to_string())])
            } else {
                Attrs::new()
            };
            let addr = l.allocate("zp", t.bytes(), &placement, f.span)?;
            l.ir.symbols.insert(
                sym.clone(),
                Symbol {
                    stride: t.bytes(),
                    ty: *t,
                    kind: "param".into(),
                    addr: Some(addr),
                    count: None,
                    init: vec![],
                    span: f.span,
                },
            );
            args.push(sym)
        }
        let body = l.actions(&f.body, f.ret)?;
        if f.ret.is_some() && !returns(&body) {
            return err(f.span, "E0143", "missing return on at least one path");
        }
        let opt = match f.attrs.get("opt").map(String::as_str) {
            Some("speed") => Opt::O3,
            Some("size") => Opt::Os,
            Some("super") => Opt::Omax,
            Some("exact") => Opt::O0,
            None => options.opt,
            _ => return err(f.span, "E0144", "unknown optimization intent"),
        };
        l.ir.routines.push(Routine {
            name: f.name.clone(),
            args,
            ret: f.ret,
            attrs: f.attrs.clone(),
            span: f.span,
            body,
            context: 0,
            opt,
        });
    }
    let mut contexts = BTreeMap::<String, u8>::new();
    for f in &p.functions {
        let root = if f.attrs.contains_key("nmi") {
            2
        } else if f.attrs.contains_key("irq") {
            4
        } else if f.attrs.contains_key("reset")
            || !l.ir.call_graph.values().any(|d| d.contains(&f.name))
        {
            1
        } else {
            0
        };
        let mut todo = vec![f.name.clone()];
        let mut seen = BTreeSet::new();
        while let Some(n) = todo.pop() {
            if !seen.insert(n.clone()) {
                continue;
            }
            *contexts.entry(n.clone()).or_default() |= root;
            for child in &l.ir.call_graph[&n] {
                if child == &f.name {
                    return err(f.span, "E0145", "recursive call graph is unsupported");
                }
                todo.push(child.clone())
            }
        }
    }
    for r in &mut l.ir.routines {
        r.context = contexts[&r.name];
        if let Some(value) = r.attrs.get("assume") {
            if value != "private_locals"
                || r.context != 1
                || !r.attrs.get("only").is_some_and(|n| n == "foreground")
                || flow::raw(&r.body)
                || !l.ir.locals.iter().any(|local| local.owner == r.name)
            {
                return err(
                    r.span,
                    "E0224",
                    "@assume(private_locals) needs @only(foreground), local bindings and no inline assembly in this function",
                );
            }
            l.ir.warnings.push(private_locals_warning(&r.name, r.span));
        }
        if let Some(required) = r.attrs.get("only")
            && !matches!(
                (required.as_str(), r.context),
                ("foreground", 1) | ("nmi", 2) | ("irq", 4)
            )
        {
            return err(
                r.span,
                "E0194",
                format!("{} cannot be proven to run only in {required}", r.name),
            );
        }
        if r.context != 1 && r.attrs.contains_key("switch") {
            return err(
                r.span,
                "E0188",
                "automatic bank switching is unsafe in an interrupt context",
            );
        }
        if r.context.count_ones() > 1 {
            return err(
                r.span,
                "E0146",
                format!(
                    "non-reentrant routine {} shared by interrupt contexts",
                    r.name
                ),
            );
        }
    }
    l.allocate_locals(p)?;
    resources::check(&mut l.ir, p)?;
    l.ir.zp_free = l.ram[..0xe0].iter().filter(|x| !**x).count() as u16;
    l.ir.ram_free = l.ram[0x200..0x800].iter().filter(|x| !**x).count() as u16;
    Ok(l.ir)
}
