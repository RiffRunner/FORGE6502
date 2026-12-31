//! Synthesis over two ordinary bytes. No pointers, I/O, calls, indexed
//! loads, control flow, volatile memory or implicit changes to either input.
//! Full value verification is mandatory. CPU mode additionally executes
//! all input pairs with carry and decimal clear and set. N/Z/C/V are dead.
use super::*;
mod search;
pub mod stores;
mod verify;

const DOMAIN: u32 = 65536;
const WINDOW: usize = 128;
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Source {
    Left,
    Right,
    Imm(u8),
}
impl Source {
    fn read(self, x: u8, y: u8) -> u8 {
        match self {
            Self::Left => x,
            Self::Right => y,
            Self::Imm(v) => v,
        }
    }
    fn addr(self, inputs: [u16; 2]) -> Option<u16> {
        match self {
            Self::Left => Some(inputs[0]),
            Self::Right => Some(inputs[1]),
            Self::Imm(_) => None,
        }
    }
    fn operand(self, inputs: [u16; 2]) -> String {
        match self {
            Self::Imm(n) => format!("#${n:02X}"),
            _ => format!("${:02X}", self.addr(inputs).unwrap()),
        }
    }
    fn cost(self, inputs: [u16; 2]) -> Cost {
        match self.addr(inputs) {
            None => (2, 2),
            Some(0..=255) => (3, 2),
            _ => (4, 3),
        }
    }
}

// The original is a typed postfix program, using only total operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Token {
    Read(Source),
    Not,
    Shl(u8),
    Shr(u8),
    And,
    Or,
    Xor,
    Add,
    Sub,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Spec {
    inputs: [u16; 2],
    code: Vec<Token>,
}
impl Spec {
    pub(crate) fn parse(v: &Value, address: impl Fn(&str) -> Option<u16>) -> Option<Self> {
        if !matches!(v.node, Node::Binary(..) | Node::Convert(..)) {
            return None;
        }
        let mut spec = Self {
            inputs: [u16::MAX; 2],
            code: Vec::new(),
        };
        spec.append(v, &address)?;
        if spec.code.len() < 4 || spec.inputs.contains(&u16::MAX) {
            return None;
        }
        Some(spec)
    }

    fn append(&mut self, v: &Value, address: &impl Fn(&str) -> Option<u16>) -> Option<()> {
        if v.ty != Ty::U8 || self.code.len() >= WINDOW {
            return None;
        }
        let token = match &v.node {
            Node::Read(name, None) => {
                let at = address(name)?;
                let role = if self.inputs[0] == u16::MAX || at == self.inputs[0] {
                    self.inputs[0] = at;
                    Source::Left
                } else if self.inputs[1] == u16::MAX || at == self.inputs[1] {
                    self.inputs[1] = at;
                    Source::Right
                } else {
                    return None;
                };
                Token::Read(role)
            }
            Node::Imm(k) => Token::Read(Source::Imm(u8::try_from(*k).ok()?)),
            Node::Convert(op, a) if op == "~" => {
                self.append(a, address)?;
                Token::Not
            }
            Node::Binary(op, a, b) => {
                self.append(a, address)?;
                if matches!(op.as_str(), "<<" | ">>") {
                    let k = u8::try_from(b.imm()?).ok()?;
                    if k >= 8 {
                        return None;
                    }
                    if op == "<<" {
                        Token::Shl(k)
                    } else {
                        Token::Shr(k)
                    }
                } else {
                    self.append(b, address)?;
                    match op.as_str() {
                        "&" => Token::And,
                        "|" => Token::Or,
                        "^" => Token::Xor,
                        "+%" => Token::Add,
                        "-%" => Token::Sub,
                        _ => return None,
                    }
                }
            }
            _ => return None,
        };
        if self.code.len() >= WINDOW {
            return None;
        }
        self.code.push(token);
        Some(())
    }

    fn eval(&self, x: u8, y: u8) -> u8 {
        let mut stack = [0u8; WINDOW];
        let mut n = 0usize;
        for &token in &self.code {
            match token {
                Token::Read(r) => {
                    stack[n] = r.read(x, y);
                    n += 1;
                }
                Token::Not => stack[n - 1] = !stack[n - 1],
                Token::Shl(k) => stack[n - 1] <<= k,
                Token::Shr(k) => stack[n - 1] >>= k,
                binary => {
                    n -= 1;
                    let (a, b) = (stack[n - 1], stack[n]);
                    stack[n - 1] = match binary {
                        Token::And => a & b,
                        Token::Or => a | b,
                        Token::Xor => a ^ b,
                        Token::Add => ((u16::from(a) + u16::from(b)) & 255) as u8,
                        Token::Sub => ((256u16 + u16::from(a) - u16::from(b)) & 255) as u8,
                        _ => unreachable!(),
                    }
                }
            }
        }
        debug_assert_eq!(n, 1);
        stack[0]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Op {
    Lda(Source),
    And(Source),
    Or(Source),
    Xor(Source),
    Add(Source),
    Sub(Source),
    Shl,
    Shr,
    Alr(u8),
}
impl Op {
    fn eval(self, a: u8, x: u8, y: u8) -> u8 {
        match self {
            Self::Lda(s) => s.read(x, y),
            Self::And(s) => a & s.read(x, y),
            Self::Or(s) => a | s.read(x, y),
            Self::Xor(s) => a ^ s.read(x, y),
            Self::Add(s) => a.wrapping_add(s.read(x, y)),
            Self::Sub(s) => a.wrapping_sub(s.read(x, y)),
            Self::Shl => a << 1,
            Self::Shr => a >> 1,
            Self::Alr(k) => (a & k) >> 1,
        }
    }
    fn cost(self, inputs: [u16; 2]) -> Cost {
        match self {
            Self::Lda(s) | Self::And(s) | Self::Or(s) | Self::Xor(s) => s.cost(inputs),
            Self::Add(s) | Self::Sub(s) => {
                let (c, b) = s.cost(inputs);
                (c + 2, b + 1)
            }
            Self::Shl | Self::Shr => (2, 1),
            Self::Alr(_) => (2, 2),
        }
    }
    fn asm(self, inputs: [u16; 2]) -> String {
        let operand = |s: Source| s.operand(inputs);
        match self {
            Self::Lda(s) => format!("lda {}", operand(s)),
            Self::And(s) => format!("and {}", operand(s)),
            Self::Or(s) => format!("ora {}", operand(s)),
            Self::Xor(s) => format!("eor {}", operand(s)),
            Self::Add(s) => format!("clc\nadc {}", operand(s)),
            Self::Sub(s) => format!("sec\nsbc {}", operand(s)),
            Self::Shl => "asl a".into(),
            Self::Shr => "lsr a".into(),
            Self::Alr(k) => format!("alr #${k:02X}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Problem {
    spec: Spec,
    cost: Cost,
    alr: bool,
    work: usize,
}
impl Problem {
    fn path(&self, limits: &Limits) -> Option<PathBuf> {
        if limits.exhaustive || limits.cache.is_none() {
            return None;
        }
        let key = format!(
            "pair1:{self:?}:{}:{}:{}:{}:{:?}:{:?}",
            limits.length,
            limits.window,
            limits.max_states,
            limits.exhaustive,
            limits.verification,
            limits.objective
        );
        let hash = key.bytes().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100000001b3)
        });
        Some(
            limits
                .cache
                .as_ref()?
                .join(format!("pair-{hash:016x}.json")),
        )
    }
    fn price(&self, steps: &[Op]) -> Cost {
        steps
            .iter()
            .map(|s| s.cost(self.spec.inputs))
            .fold((0, 0), |(a, b), (c, d)| (a + c, b + d))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Certificate {
    pub inputs: [u16; 2],
    original: Vec<Token>,
    pub replacement: Vec<Op>,
    pub original_cost: Cost,
    pub replacement_cost: Cost,
    pub states: u32,
    pub candidates: usize,
    pub refinements: Vec<[u8; 2]>,
    pub verification: Verification,
    pub cpu_cases: u32,
    pub objective: Objective,
}
impl Certificate {
    pub fn assembly(&self) -> String {
        self.replacement
            .iter()
            .map(|op| op.asm(self.inputs))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Default)]
pub(super) struct Cache(BTreeMap<Problem, Option<Certificate>>);

impl Engine {
    pub(crate) fn pair(
        &mut self,
        spec: Spec,
        original: &[String],
        policy: Policy,
        work: usize,
    ) -> Option<Certificate> {
        let limits = &self.limits;
        if work == 0
            || limits.length == 0
            || limits.max_states < 4
            || limits.max_ms == Some(0)
            || original.len() > limits.window.min(WINDOW)
            || original.len() < 3
        {
            return None;
        }
        let cost = machine_cost(original)?;
        let p = Problem {
            spec,
            cost,
            work: work.min(65536),
            alr: policy.allows(0x4b, false, false, false),
        };
        if let Some(old) = self.pairs.0.get(&p) {
            self.hits += 1;
            return old.clone();
        }
        let clock = Deadline::new(limits);
        let file = p.path(limits);
        let proof = if let Some(f) = &file
            && let Some(saved) = cached::<Certificate>(f)
            && saved.valid(&p, limits, clock)
            && search::in_alphabet(&p, &saved.replacement)
        {
            if clock.expired() {
                return None;
            }
            self.hits += 1;
            Some(saved)
        } else {
            if clock.expired() {
                return None;
            }
            let proof = search::find(&p, limits, clock);
            if let (Some(path), Some(cert)) = (&file, &proof)
                && !clock.expired()
            {
                save(path, cert);
            }
            proof
        };
        if clock.expired() {
            return None;
        }
        if self.pairs.0.len() < 1024 {
            self.pairs.0.insert(p, proof.clone());
        }
        proof
    }
}

// Cost the actual fallback after prior optimizations. Restrict the window
// to accumulator arithmetic and balanced internal stack/scratch accesses.
fn machine_cost(asm: &[String]) -> Option<Cost> {
    stream_cost(asm, false)
}
fn stream_cost(asm: &[String], stores: bool) -> Option<Cost> {
    let mut stack = 0usize;
    let mut paired = false;
    let mut cost = (0, 0);
    for line in asm {
        let code = line.strip_prefix("    ")?;
        let (op, arg) = code.split_once(' ').unwrap_or((code, ""));
        let (cycles, bytes) = match op {
            "clc" | "sec" if arg.is_empty() => (2, 1),
            "asl" | "lsr" if arg == "a" => (2, 1),
            "pha" if arg.is_empty() => {
                stack += 1;
                paired = true;
                (3, 1)
            }
            "pla" if arg.is_empty() => {
                stack = stack.checked_sub(1)?;
                (4, 1)
            }
            "sta" if matches!(arg, "$E0" | "$F0" | "$F8") && stack != 0 => (3, 2),
            "sta" | "inc" | "dec" if stores && stack == 0 => {
                let direct = u16::from_str_radix(arg.strip_prefix('$')?, 16).ok()?;
                let (c, b) = match direct {
                    0..=0xdf => (3, 2),
                    0x200..=0x7ff => (4, 3),
                    _ => return None,
                };
                (c + if op == "sta" { 0 } else { 2 }, b)
            }
            "lda" | "and" | "ora" | "eor" | "adc" | "sbc" | "alr" if arg.starts_with('#') => (2, 2),
            "lda" | "and" | "ora" | "eor" | "adc" | "sbc" => {
                match u16::from_str_radix(arg.strip_prefix('$')?, 16).ok()? {
                    0..=255 => (3, 2),
                    0x200..=0x7ff => (4, 3),
                    _ => return None,
                }
            }
            _ => return None,
        };
        cost.0 += cycles;
        cost.1 += bytes;
    }
    (stack == 0 && (paired || stores)).then_some(cost)
}
