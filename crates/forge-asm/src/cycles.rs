//! Linked path analysis for native .budget regions. Forward branches have
//! both successors. A loop can re-enter its body only on proven flags.
use super::{Line, Mode, Opcode, opcode};
use forge_isa::Timing;
use serde::Serialize;
use std::collections::BTreeMap;

// Charge even unreachable slots and gate interiors on a repeated pass.
const REGION_WORK: usize = 1 << 20;
pub(crate) const LINK_WORK: usize = 4 * REGION_WORK;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct CycleBounds {
    /// Lower bound in nominal instruction cycles.
    pub min: u32,
    /// Upper bound including possible OAM DMA. No DMC or asynchronous IRQs.
    pub max: u32,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct KnownBits {
    ones: u8,
    zeros: u8,
}

use KnownBits as Bits;
impl KnownBits {
    /// A mask yields a value only when every selected bit is known.
    pub fn masked(self, mask: u8) -> Option<u8> {
        ((self.ones | self.zeros) & mask == mask).then_some(self.ones & mask)
    }
    pub fn and(self, other: Self) -> Self {
        Self {
            ones: self.ones & other.ones,
            zeros: self.zeros | other.zeros,
        }
    }
    pub(super) fn exact(v: u8) -> Self {
        Self { ones: v, zeros: !v }
    }
    pub(super) fn join(&mut self, other: Self) {
        self.ones &= other.ones;
        self.zeros &= other.zeros;
    }
    fn map(self, f: impl FnOnce(u8) -> u8) -> Self {
        if self.ones == !self.zeros {
            Self::exact(f(self.ones))
        } else {
            Self::default()
        }
    }
}

#[derive(Clone, Copy, Default)]
struct State {
    // A caller can repeat a long leaf. Each of at most REGION_WORK visits
    // contributes at most a u32. Narrow only the final accepted interval.
    min: u64,
    max: u64,
    regs: RegisterFacts,
    test: Option<CounterFlags>,
}

/// Carry is unavailable after an increment or decrement. The condition is
/// discarded at the next instruction. This also prevents an incoming branch
/// that skips the counter operation from inheriting another path's proof.
#[derive(Clone, Copy, PartialEq, Eq)]
struct CounterFlags {
    result: u8,
    carry: Option<bool>,
}

impl CounterFlags {
    fn after(op: Opcode, value: u8, regs: RegisterFacts) -> Option<Self> {
        let register = match (op.mnemonic, op.mode) {
            ("INX" | "DEX", Mode::Imp) | ("CPX", Mode::Imm) => regs.x,
            ("INY" | "DEY", Mode::Imp) | ("CPY", Mode::Imm) => regs.y,
            ("CMP", Mode::Imm) => regs.a,
            _ => return None,
        };
        let exact = register.masked(0xff)?;
        if op.mode == Mode::Imm {
            Some(Self {
                result: exact.wrapping_sub(value),
                carry: Some(exact >= value),
            })
        } else {
            Some(Self {
                result: exact,
                carry: None,
            })
        }
    }
    fn taken(self, op: Opcode) -> Option<bool> {
        match op.mnemonic {
            "BEQ" => Some(self.result == 0),
            "BNE" => Some(self.result != 0),
            "BPL" => Some(self.result < 128),
            "BMI" => Some(self.result >= 128),
            "BCC" => self.carry.map(|carry| !carry),
            "BCS" => self.carry,
            _ => None,
        }
    }
}

/// Conservative known-bit lattice shared by native timing and hardware lint.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct RegisterFacts {
    pub a: KnownBits,
    pub x: KnownBits,
    pub y: KnownBits,
}

/// Decoding and address-independent facts are invariant across loop trips.
/// Allocate only on the first proven backward transfer. Dynamic index and
/// register facts always come from the actual iteration, never this cache.
struct Instruction {
    op: &'static Opcode,
    operand: u16,
    timing: Timing,
    may_switch: bool,
    writes: &'static str,
}
impl Instruction {
    fn read(line: &Line, mapper: u16, last: usize) -> Self {
        let op = opcode(line.bytes[0]);
        let operand = u16::from_le_bytes([
            line.bytes.get(1).copied().unwrap_or(0),
            line.bytes.get(2).copied().unwrap_or(0),
        ]);
        Self {
            op,
            operand,
            timing: op.timing(line.addr, operand, None),
            may_switch: mapper != 0 && super::verify::remap(mapper, last, line).is_some(),
            writes: op.registers_written(),
        }
    }
    fn cost(&self, pc: u16, index: Bits) -> (u8, u16) {
        let base = self.timing;
        if !matches!(self.op.mode, Mode::AbsX | Mode::AbsY | Mode::IndY)
            || (base.min == base.max && !base.may_oam_dma)
            || (index.ones == 0 && index.zeros == 0)
        {
            return (base.min, base.worst_case());
        }
        let low = self.op.timing(pc, self.operand, Some(index.ones)).min;
        let mut high = self.op.timing(pc, self.operand, Some(!index.zeros));
        // Check indices between the extrema for OAM DMA too. Unknown
        // indirect pointers and unstable stores stay conservative.
        if matches!(self.op.mode, Mode::AbsX | Mode::AbsY) && base.may_oam_dma {
            let offset = 0x4014u16.wrapping_sub(self.operand) as u8;
            high.may_oam_dma |= offset & index.ones == index.ones && offset & index.zeros == 0;
        }
        (low, high.worst_case())
    }
}
impl State {
    fn send(mut self, dest: &mut Option<Self>, min: u8, max: u16) {
        self.min += u64::from(min);
        self.max += u64::from(max);
        if let Some(prev) = dest {
            prev.min = prev.min.min(self.min);
            prev.max = prev.max.max(self.max);
            prev.regs.join(self.regs);
            if prev.test != self.test {
                prev.test = None;
            }
        } else {
            *dest = Some(self);
        }
    }

    fn index(self, op: Opcode) -> Bits {
        match op.mode {
            Mode::AbsX => self.regs.x,
            Mode::AbsY | Mode::IndY => self.regs.y,
            _ => Bits::default(),
        }
    }
}
impl RegisterFacts {
    pub fn join(&mut self, other: Self) {
        self.a.join(other.a);
        self.x.join(other.x);
        self.y.join(other.y);
    }
    pub fn apply(&mut self, op: Opcode, value: u8) {
        self.apply_writes(op, value, op.registers_written());
    }
    pub(super) fn apply_writes(&mut self, op: Opcode, value: u8, writes: &str) {
        if writes.is_empty() {
            return;
        }
        let old = *self;
        if writes.contains('A') {
            self.a = Bits::default()
        }
        if writes.contains('X') {
            self.x = Bits::default()
        }
        if writes.contains('Y') {
            self.y = Bits::default()
        }
        match (op.mnemonic, op.mode) {
            ("LDA", Mode::Imm) => self.a = Bits::exact(value),
            ("LDX", Mode::Imm) => self.x = Bits::exact(value),
            ("LDY", Mode::Imm) => self.y = Bits::exact(value),
            ("TAX", _) => self.x = old.a,
            ("TAY", _) => self.y = old.a,
            ("TXA", _) => self.a = old.x,
            ("TYA", _) => self.a = old.y,
            ("INX", _) => self.x = old.x.map(|x| x.wrapping_add(1)),
            ("DEX", _) => self.x = old.x.map(|x| x.wrapping_sub(1)),
            ("INY", _) => self.y = old.y.map(|y| y.wrapping_add(1)),
            ("DEY", _) => self.y = old.y.map(|y| y.wrapping_sub(1)),
            ("AND", Mode::Imm) => {
                self.a = Bits {
                    ones: old.a.ones & value,
                    zeros: old.a.zeros | !value,
                }
            }
            ("ORA", Mode::Imm) => {
                self.a = Bits {
                    ones: old.a.ones | value,
                    zeros: old.a.zeros & !value,
                }
            }
            ("EOR", Mode::Imm) => {
                self.a = Bits {
                    ones: (old.a.ones & !value) | (old.a.zeros & value),
                    zeros: (old.a.zeros & !value) | (old.a.ones & value),
                }
            }
            ("LSR", Mode::Acc) => {
                self.a = Bits {
                    ones: old.a.ones >> 1,
                    zeros: (old.a.zeros >> 1) | 0x80,
                }
            }
            ("ASL", Mode::Acc) => {
                self.a = Bits {
                    ones: old.a.ones << 1,
                    zeros: (old.a.zeros << 1) | 1,
                }
            }
            _ => {}
        }
    }
}

/// Bound execution from the first instruction through a return or fallthrough
/// to the end. Input must form one contiguous CPU region in one PRG bank.
/// Checks widths and reachable targets before indexing. Direct forward edges
/// may target exactly one past the region. The caller must establish that
/// the same mapped instructions remain available throughout execution.
pub fn analyze_cycles(lines: &[Line]) -> Result<CycleBounds, String> {
    let mut work = REGION_WORK;
    analyze_mapped(lines, 0, 0, &mut work)
}

pub(crate) fn analyze_mapped(
    lines: &[Line],
    mapper: u16,
    last: usize,
    work: &mut usize,
) -> Result<CycleBounds, String> {
    analyze_contract(lines, mapper, last, work, &BTreeMap::new())
}

/// Register facts survive a call only if every instruction in the complete
/// transitive body (including gate code and cold paths) leaves them alone.
#[derive(Clone, Copy, Default)]
pub(super) struct Clobbers(u8);

impl Clobbers {
    pub fn from_lines(lines: &[Line]) -> Self {
        let mut out = Self::default();
        for line in lines {
            out.observe(opcode(line.bytes[0]));
            if out.0 == 7 {
                break;
            }
        }
        out
    }
    pub fn observe(&mut self, op: &Opcode) {
        if op.stability == super::Stability::Sensitive {
            self.0 = 7;
            return;
        }
        for r in op.registers_written().bytes() {
            self.0 |= match r {
                b'A' => 1,
                b'X' => 2,
                b'Y' => 4,
                _ => 0,
            };
        }
    }
    pub fn include(&mut self, other: Self) {
        self.0 |= other.0;
    }
    fn invalidate(self, regs: &mut RegisterFacts) {
        if self.0 & 1 != 0 {
            regs.a = Bits::default();
        }
        if self.0 & 2 != 0 {
            regs.x = Bits::default();
        }
        if self.0 & 4 != 0 {
            regs.y = Bits::default();
        }
    }
}

/// A verified call starts at the key's *instruction index*. Its cost
/// includes any bank writes, JSR, callee through RTS and restoration.
/// Never infer summaries from user bytes or deserialize them from objects.
pub(super) struct Gate {
    pub end: usize,
    pub cycles: CycleBounds,
    pub clobbers: Clobbers,
}

pub(super) fn analyze_contract(
    lines: &[Line],
    mapper: u16,
    last: usize,
    work: &mut usize,
    gates: &BTreeMap<usize, Gate>,
) -> Result<CycleBounds, String> {
    let Some(first) = lines.first() else {
        return Ok(CycleBounds::default());
    };
    if lines.len() > 32_768 || first.addr < 0x8000 {
        return Err("expected a PRG region of at most 32 KiB".into());
    }
    let mut end = usize::from(first.addr);
    for line in lines {
        if !line.code
            || line.chr
            || line.bank != first.bank
            || usize::from(line.addr) != end
            || line
                .bytes
                .first()
                .is_none_or(|&b| opcode(b).len as usize != line.bytes.len())
        {
            return Err(format!("expected contiguous instructions at 0x{end:04X}"));
        }
        end += line.bytes.len();
    }
    if end > 65536 {
        return Err("region wraps past $FFFF".into());
    }
    let mut paths = vec![None; lines.len() + 1];
    paths[0] = Some(State::default());
    let mut cursor = 0;
    let mut decoded = Vec::<Instruction>::new();
    let floor = work.saturating_sub(REGION_WORK);
    while cursor < lines.len() {
        if *work <= floor {
            return Err("counter analysis work limit exceeded".into());
        }
        *work -= 1;
        let i = cursor;
        cursor += 1;
        // Remove a state when processed. A proven backward edge thus starts
        // a fresh iteration. Forward exits remain pending until loop exit.
        let Some(mut state) = paths[i].take() else {
            continue;
        };
        if !gates.is_empty()
            && let Some(gate) = gates.get(&i)
        {
            let after = paths
                .get_mut(gate.end)
                .filter(|_| gate.end > i)
                .ok_or("invalid generated bank-call extent")?;
            state.min += u64::from(gate.cycles.min);
            state.max += u64::from(gate.cycles.max);
            // Even a register-preserving callee can change condition flags.
            gate.clobbers.invalidate(&mut state.regs);
            state.test = None;
            state.send(after, 0, 0);
            continue;
        }
        let line = &lines[i];
        let test = state.test.take();
        let one;
        let instruction = if let Some(cached) = decoded.get(i) {
            cached
        } else {
            one = Instruction::read(line, mapper, last);
            &one
        };
        let op = *instruction.op;
        let operand = instruction.operand;
        let pc = line.addr;
        let index = state.index(op);
        if instruction.may_switch
            && i + 1 < lines.len()
            && super::verify::remap_range(mapper, last, line, index.ones, !index.zeros).is_some()
        {
            return Err(format!(
                "write at 0x{pc:04X} may switch the executing PRG bank"
            ));
        }
        let dest = |addr: i32, back: bool| -> Result<usize, String> {
            if addr == end as i32 {
                return Ok(lines.len());
            }
            if (back || addr > i32::from(pc))
                && let Ok(addr) = u16::try_from(addr)
                && let Ok(j) = lines.binary_search_by_key(&addr, |l| l.addr)
            {
                if !gates.is_empty() && gates.range(..j).next_back().is_some_and(|(_, g)| j < g.end)
                {
                    return Err(format!(
                        "branch or jump at 0x{pc:04X} enters the middle of a .farcall"
                    ));
                }
                return Ok(j);
            }
            Err(format!(
                "branch or jump at 0x{pc:04X} requires an instruction boundary in the region and a proven loop or forward target"
            ))
        };
        let (low, high) = instruction.cost(pc, index);
        match op.mnemonic {
            "JSR" | "BRK" | "JAM" => {
                return Err(format!("cannot bound {} at 0x{pc:04X}", op.mnemonic));
            }
            "JMP" if op.mode == Mode::Ind => {
                return Err(format!("cannot bound indirect JMP at 0x{pc:04X}"));
            }
            "JMP" => state.send(&mut paths[dest(operand.into(), false)?], low, high),
            "RTS" | "RTI" => state.send(&mut paths[lines.len()], low, high),
            _ if op.mode == Mode::Rel => {
                let target = dest(i32::from(pc) + 2 + i32::from(operand as i8), true)?;
                let decision = || {
                    test.and_then(|flags| flags.taken(op))
                        .ok_or_else(|| format!("unproven loop condition at 0x{pc:04X}"))
                };
                if target <= i {
                    if decision()? {
                        state.send(&mut paths[target], high as u8, high);
                        cursor = target;
                    } else {
                        state.send(&mut paths[i + 1], low, low.into());
                    }
                } else if operand == 3
                    && let Some(jump) = lines.get(i + 1)
                    && let [0x4c, lo, hi] = jump.bytes[..]
                    && u16::from_le_bytes([lo, hi]) <= pc
                {
                    // A relaxed branch is an inverted condition skipping
                    // one absolute JMP. Charge its real layout-dependent cost.
                    // Another incoming edge to the JMP still has to pass its
                    // independent forward-only check.
                    let back = dest(u16::from_le_bytes([lo, hi]).into(), true)?;
                    if decision()? {
                        state.send(&mut paths[target], high as u8, high);
                    } else {
                        let both = low + opcode(0x4c).cycles;
                        state.send(&mut paths[back], both, both.into());
                        cursor = back;
                    }
                } else {
                    state.send(&mut paths[target], high as u8, high);
                    state.send(&mut paths[i + 1], low, low.into());
                }
            }
            _ => {
                state
                    .regs
                    .apply_writes(op, operand as u8, instruction.writes);
                state.test = CounterFlags::after(op, operand as u8, state.regs);
                state.send(&mut paths[i + 1], low, high);
            }
        }
        if cursor <= i && decoded.is_empty() {
            decoded = lines
                .iter()
                .map(|line| Instruction::read(line, mapper, last))
                .collect();
        }
    }
    let exit = paths[lines.len()].ok_or("no path to budget exit")?;
    Ok(CycleBounds {
        min: u32::try_from(exit.min).map_err(|_| "cycle bound exceeds u32")?,
        max: u32::try_from(exit.max).map_err(|_| "cycle bound exceeds u32")?,
    })
}
