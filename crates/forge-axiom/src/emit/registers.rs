//! Facts about generated instructions. A value retained in A is reusable
//! for a regular load only if N and Z still reflect that same byte.
//! Forward branch targets retain only what every predecessor establishes.
//! Loop headers, external labels, calls and opaque effects forget facts.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Ram(u16),
    Immediate(u8),
}

fn absolute(op: &str) -> Option<u16> {
    let addr = u16::from_str_radix(op.strip_prefix('$')?, 16).ok()?;
    (addr < 0x800 && !(0x100..0x200).contains(&addr)).then_some(addr)
}

fn source(op: &str) -> Option<Source> {
    if let Some(arg) = op.strip_prefix('#') {
        let n = arg.strip_prefix('$').map_or_else(
            || arg.parse::<u8>().ok(),
            |x| u8::from_str_radix(x, 16).ok(),
        )?;
        Some(Source::Immediate(n))
    } else {
        absolute(op).map(Source::Ram)
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct State {
    pub(super) held: Option<u16>,
    a: Option<Source>,
    nz_a: bool,
    carry: Option<bool>,
}

impl State {
    fn merge(&mut self, other: Self) {
        if self.held != other.held {
            self.held = None
        }
        if self.a != other.a {
            self.a = None
        }
        if self.carry != other.carry {
            self.carry = None
        }
        self.nz_a &= other.nz_a;
    }

    fn invalidate(&mut self, op: &str) {
        if self.held.is_some_and(|addr| !index::disjoint(addr, op)) {
            self.held = None;
        }
        if let Some(Source::Ram(addr)) = self.a
            && !index::disjoint(addr, op)
        {
            self.a = None;
        }
    }

    fn load(&mut self, a: Option<Source>) {
        self.a = a;
        self.nz_a = true;
    }

    fn step(&mut self, mnemonic: &str, op: &str) {
        match mnemonic {
            "lda" | "lax" => self.load(source(op)),
            "adc" | "sbc" | "alr" => {
                self.load(None);
                self.carry = None;
            }
            "and" | "ora" | "eor" | "txa" | "tya" | "pla" => self.load(None),
            "tax" => self.nz_a = true,
            "tay" => {
                self.held = None;
                self.nz_a = true;
            }
            "ldy" | "iny" | "dey" => {
                self.held = None;
                self.nz_a = false;
            }
            "ldx" | "inx" | "dex" | "bit" => self.nz_a = false,
            "clc" | "sec" => self.carry = Some(mnemonic == "sec"),
            "pha" | "php" | "sei" | "cli" | "cld" | "nop" => {}
            "plp" | "cmp" | "cpx" | "cpy" => {
                self.nz_a = false;
                self.carry = None;
            }
            "asl" | "lsr" | "rol" | "ror" => {
                self.carry = None;
                if op == "a" {
                    self.load(None)
                } else {
                    self.invalidate(op);
                    self.nz_a = false;
                }
            }
            "sta" | "stx" | "sty" | "inc" | "dec" => {
                self.invalidate(op);
                if mnemonic == "sta"
                    && let Some(addr) = absolute(op)
                {
                    self.a = Some(Source::Ram(addr))
                }
                if matches!(mnemonic, "inc" | "dec") {
                    self.nz_a = false;
                }
            }
            _ => *self = Self::default(),
        }
    }
}

// Only labels allocated by Gen::lab are eligible for forward propagation.
// A loop header has no earlier forward edge and always clears the state.
// A later back edge cannot open an already emitted block for optimization.
#[derive(Default)]
pub(super) struct Joins {
    incoming: BTreeMap<u32, State>,
    jumped: bool,
}
fn private(s: &str) -> Option<u32> {
    s.strip_prefix("__ax")?.parse().ok()
}

impl Joins {
    pub(super) fn emit(&mut self, state: &mut State, line: &str) {
        let jumped = std::mem::take(&mut self.jumped);
        let Some(code) = line.strip_prefix("    ") else {
            if let Some(k) = line.strip_suffix(':').and_then(private)
                && let Some(mut incoming) = self.incoming.remove(&k)
            {
                if !jumped {
                    incoming.merge(*state);
                }
                *state = incoming;
            } else {
                *state = State::default();
            }
            return;
        };
        let (mnemonic, op) = code.split_once(' ').unwrap_or((code, ""));
        if matches!(
            mnemonic,
            "beq" | "bne" | "bpl" | "bmi" | "bcc" | "bcs" | "bvs" | "bvc" | "jmp"
        ) {
            let mut taken = *state;
            if matches!(mnemonic, "bcc" | "bcs") {
                taken.carry = Some(mnemonic == "bcs");
                state.carry = Some(mnemonic == "bcc");
            }
            if let Some(k) = private(op) {
                self.incoming
                    .entry(k)
                    .and_modify(|s| s.merge(taken))
                    .or_insert(taken);
            }
            if mnemonic == "jmp" {
                self.jumped = true;
                *state = State::default();
            }
        } else {
            state.step(mnemonic, op)
        }
    }
}

impl Gen<'_> {
    pub(super) fn reuse_load(&mut self, operand: &str) -> bool {
        if !self.use_register_facts() || !self.index.state.nz_a {
            return false;
        }
        let Some(src) = source(operand) else {
            return false;
        };
        if self.index.state.a != Some(src) {
            return false;
        }
        let (cycles, bytes) = match src {
            Source::Immediate(_) => (2, 2),
            Source::Ram(addr) if self.index.interrupt_safe(addr) => {
                if addr < 256 {
                    (3, 2)
                } else {
                    (4, 3)
                }
            }
            _ => return false,
        };
        self.change("reuse accumulator with live N and Z", cycles, bytes);
        true
    }

    pub(super) fn reuse_carry(&mut self, op: &str) -> bool {
        if matches!(op, "clc" | "sec")
            && self.use_register_facts()
            && self.index.state.carry == Some(op == "sec")
        {
            self.change("reuse established carry", 2, 1);
            return true;
        }
        false
    }
}
