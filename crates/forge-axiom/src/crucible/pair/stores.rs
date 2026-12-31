//! Search two consecutive ordinary stores as a single two-result operation.
//! A trial updates M with a shift, rotate or increment, then combines the
//! modified byte and an independently chosen source into Q. The two original
//! assignments can occur in either order. M and Q must be distinct, but a
//! load can name either one. No externally visible memory or interrupt paths.
use super::*;
mod cpu;

const ABSENT: u16 = u16::MAX;
const PROBES: [[u8; 2]; 10] = [
    [0, 0],
    [0, 255],
    [255, 0],
    [255, 255],
    [1, 2],
    [2, 1],
    [127, 128],
    [128, 127],
    [85, 170],
    [170, 85],
];
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
enum Rule {
    ShiftOr,
    ShiftXor,
    RotateAnd(bool),
    RotateAdd(bool),
    IncrementSub(bool),
}
impl Rule {
    const ALL: [Rule; 8] = [
        Self::ShiftOr,
        Self::ShiftXor,
        Self::RotateAnd(false),
        Self::RotateAnd(true),
        Self::RotateAdd(false),
        Self::RotateAdd(true),
        Self::IncrementSub(false),
        Self::IncrementSub(true),
    ];
    fn apply(self, m: u8, a: u8) -> [u8; 2] {
        match self {
            Self::ShiftOr => [m << 1, a | (m << 1)],
            Self::ShiftXor => [m >> 1, a ^ (m >> 1)],
            Self::RotateAnd(c) => {
                let next = (m << 1) | u8::from(c);
                [next, a & next]
            }
            Self::RotateAdd(c) => {
                let next = (m >> 1) | (u8::from(c) << 7);
                // ADC consumes the old low bit, not the carry entering ROR.
                [next, a.wrapping_add(next).wrapping_add(m & 1)]
            }
            Self::IncrementSub(c) => {
                let next = m.wrapping_add(1);
                [next, a.wrapping_sub(next).wrapping_sub(u8::from(!c))]
            }
        }
    }
    fn native(self) -> (u8, Option<bool>, &'static str, &'static str) {
        match self {
            Self::ShiftOr => (0x07, None, "asl", "ora"),
            Self::ShiftXor => (0x47, None, "lsr", "eor"),
            Self::RotateAnd(c) => (0x27, Some(c), "rol", "and"),
            Self::RotateAdd(c) => (0x67, Some(c), "ror", "adc"),
            Self::IncrementSub(c) => (0xe7, Some(c), "inc", "sbc"),
        }
    }
}

struct Target {
    first: Spec,
    second: Spec,
    out: u16,
    update_first: bool,
}
impl Target {
    fn parse(a: &Action, b: &Action, ir: &Ir, update_first: bool) -> Option<Self> {
        let (Effect::Write(first, None, u), Effect::Write(second, None, v)) =
            (&a.effect, &b.effect)
        else {
            return None;
        };
        let ram = |s: &str| {
            let sym = ir.symbols.get(s)?;
            let addr = sym.addr?;
            (ir.private_ram(s)
                && sym.count.is_none()
                && sym.ty == Ty::U8
                && matches!(addr,0..=0xdf|0x200..=0x7ff))
            .then_some(addr)
        };
        let (update, out) = if update_first {
            (ram(first)?, ram(second)?)
        } else {
            (ram(second)?, ram(first)?)
        };
        if update == out {
            return None;
        }
        // Parse both expressions with the same input identities. In
        // particular, a previous store to source Right affects the next use.
        let mut first = Spec {
            inputs: [update, ABSENT],
            code: vec![],
        };
        first.append(u, &ram)?;
        let mut second = Spec {
            inputs: first.inputs,
            code: vec![],
        };
        second.append(v, &ram)?;
        first.inputs = second.inputs;
        if first.code.len() + second.code.len() > WINDOW
            || ![&first, &second]
                .into_iter()
                .all(|s| s.code.contains(&Token::Read(Source::Left)))
        {
            return None;
        }
        Some(Self {
            first,
            second,
            update_first,
            out,
        })
    }
    fn domain(&self) -> u32 {
        if self.first.inputs[1] == ABSENT {
            256
        } else {
            DOMAIN
        }
    }
    fn eval(&self, m: u8, x: u8) -> [u8; 2] {
        let a = self.first.eval(m, x);
        if self.update_first {
            [a, self.second.eval(a, x)]
        } else {
            let rhs = if self.out == self.first.inputs[1] {
                a
            } else {
                x
            };
            [self.second.eval(m, rhs), a]
        }
    }
    fn sources(&self) -> Vec<Source> {
        let mut list = vec![Source::Left];
        if self.first.inputs[1] != ABSENT {
            list.push(Source::Right)
        }
        let mut constants = BTreeSet::from([0, 1, 255]);
        for t in self.first.code.iter().chain(&self.second.code) {
            if let Token::Read(Source::Imm(k)) = t {
                constants.insert(*k);
            }
        }
        list.extend(constants.into_iter().map(Source::Imm));
        list
    }
}
#[derive(Debug, Clone, Copy, Serialize)]
struct Candidate {
    source: Source,
    rule: Rule,
    composite: bool,
}
impl Candidate {
    fn eval(self, m: u8, x: u8) -> [u8; 2] {
        self.rule.apply(m, self.source.read(m, x))
    }
    fn code(self, t: &Target, policy: Policy) -> Option<Vec<String>> {
        let inputs = t.first.inputs;
        let (mut byte, carry, first, op) = self.rule.native();
        if inputs[0] > 255 {
            byte += 8
        }
        let mut out = vec![Op::Lda(self.source).asm(inputs)];
        let at = Source::Left.operand(inputs);
        let push_carry = |out: &mut Vec<String>| {
            if let Some(c) = carry {
                out.push(if c { "sec" } else { "clc" }.into())
            }
        };
        if self.composite {
            if !policy.allows(byte, false, false, false) {
                return None;
            }
            push_carry(&mut out);
            out.push(format!(
                "{} {at}",
                forge_asm::opcode(byte).mnemonic.to_ascii_lowercase()
            ));
        } else {
            // With carry-in clear, a shift computes the identical byte and
            // carry-out without setting up C explicitly.
            let shift = match (first, carry) {
                ("rol", Some(false)) => "asl",
                ("ror", Some(false)) => "lsr",
                _ => {
                    push_carry(&mut out);
                    first
                }
            };
            out.push(format!("{shift} {at}"));
            out.push(format!("{op} {at}"));
        }
        out.push(format!("sta ${:02X}", t.out));
        Some(out)
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct Certificate {
    pub update: u16,
    pub result: u16,
    pub other_input: Option<u16>,
    pub update_first: bool,
    original: [Vec<Token>; 2],
    candidate: Candidate,
    pub replacement: Vec<String>,
    pub original_cost: Cost,
    pub replacement_cost: Cost,
    pub states: u32,
    pub cpu_cases: u32,
    pub candidates: usize,
    pub objective: Objective,
    pub verification: Verification,
    pub exhaustive: bool,
}
impl Engine {
    pub(crate) fn stores(
        &self,
        ir: &Ir,
        first: &Action,
        second: &Action,
        asm: &[String],
        policy: Policy,
        work: usize,
    ) -> Option<Certificate> {
        let limits = &self.limits;
        if work == 0
            || limits.length < 3
            || limits.max_ms == Some(0)
            || limits.max_states < 8
            || asm.len() > limits.window.min(WINDOW)
            || asm.len() < 4
        {
            return None;
        }
        let clock = Deadline::new(limits);
        let old = stream_cost(asm, true)?;
        let mut bound = old;
        let mut best = None;
        let mut spent = 0;
        'outer: for order in [true, false] {
            let Some(t) = Target::parse(first, second, ir, order) else {
                continue;
            };
            let hints = PROBES.map(|[m, x]| t.eval(m, x));
            let inputs = t.first.inputs;
            // Only the updated byte shape is common across each group. A
            // cheap rejection is never sufficient for accepting a rewrite.
            for rule in Rule::ALL {
                if !PROBES
                    .iter()
                    .zip(hints)
                    .all(|([m, _], z)| rule.apply(*m, 0)[0] == z[0])
                {
                    continue;
                }
                for source in t.sources() {
                    for composite in [true, false] {
                        let c = Candidate {
                            source,
                            rule,
                            composite,
                        };
                        let Some(code) = c.code(&t, policy) else {
                            continue;
                        };
                        if code.len() > limits.length {
                            continue;
                        }
                        if spent >= work.min(65536) {
                            if limits.exhaustive {
                                return None;
                            }
                            break 'outer;
                        }
                        if clock.expired() {
                            return None;
                        }
                        spent += 1;
                        if !PROBES
                            .iter()
                            .zip(hints)
                            .all(|([m, x], z)| c.eval(*m, *x) == z)
                        {
                            continue;
                        }
                        let price = cpu::price(&code, policy)?;
                        if !limits.objective.beats(price, old)
                            || limits.objective.rank(price) >= limits.objective.rank(bound)
                        {
                            continue;
                        }
                        let states = t.domain();
                        if !(0..states).all(|i| {
                            if i % 256 == 0 && clock.expired() {
                                return false;
                            }
                            let (m, x) = (i as u8, (i >> 8) as u8);
                            t.eval(m, x) == c.eval(m, x)
                        }) {
                            continue;
                        }
                        let cpu_cases = if limits.verification == Verification::Cpu {
                            if !cpu::check(&t, &code, price, policy, clock) {
                                return None;
                            }
                            states * 4
                        } else {
                            0
                        };
                        bound = price;
                        best = Some(Certificate {
                            update: inputs[0],
                            result: t.out,
                            other_input: (inputs[1] != ABSENT).then_some(inputs[1]),
                            update_first: order,
                            original: [t.first.code.clone(), t.second.code.clone()],
                            candidate: c,
                            replacement: code,
                            original_cost: old,
                            replacement_cost: price,
                            states,
                            cpu_cases,
                            candidates: spent,
                            objective: limits.objective,
                            verification: limits.verification,
                            exhaustive: limits.exhaustive,
                        });
                    }
                }
            }
        }
        let mut proof = best?;
        proof.candidates = spent;
        (!clock.expired()).then_some(proof)
    }
}
