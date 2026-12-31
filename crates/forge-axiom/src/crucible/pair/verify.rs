//! A sampled signature is never proof. Verify the full Cartesian product
//! against the postfix expression. With the CPU oracle, also enforce the
//! load-only RAM interface, exact instruction length, cost and clobbers.
use super::*;

pub(super) fn counterexample(
    spec: &Spec,
    code: &[Op],
    clock: Deadline,
) -> std::result::Result<Option<[u8; 2]>, ()> {
    for x in 0..=255u8 {
        if clock.expired() {
            return Err(());
        }
        for y in 0..=255u8 {
            let z = code.iter().fold(0, |a, op| op.eval(a, x, y));
            if z != spec.eval(x, y) {
                return Ok(Some([x, y]));
            }
        }
    }
    Ok(None)
}

impl Certificate {
    pub(super) fn valid(&self, p: &Problem, limits: &Limits, clock: Deadline) -> bool {
        self.inputs == p.spec.inputs
            && self.original == p.spec.code
            && self.states == DOMAIN
            && self.candidates > 0
            && self.candidates <= p.work
            && self.refinements.len() <= search::REFINEMENTS
            && self.verification == limits.verification
            && self.objective == limits.objective
            && self.original_cost == p.cost
            && self.replacement.len() <= limits.length.min(8)
            && matches!(self.replacement.first(), Some(Op::Lda(_)))
            && !self.replacement[1..]
                .iter()
                .any(|op| matches!(op, Op::Lda(_)) || (!p.alr && matches!(op, Op::Alr(_))))
            && self.replacement_cost == p.price(&self.replacement)
            && limits.objective.beats(self.replacement_cost, p.cost)
            && counterexample(&p.spec, &self.replacement, clock) == Ok(None)
            && match limits.verification {
                Verification::Domain => self.cpu_cases == 0,
                Verification::Cpu => self.cpu_cases == DOMAIN * 4 && self.check_cpu(p, clock),
            }
    }
    fn check_cpu(&self, p: &Problem, clock: Deadline) -> bool {
        use forge_isa::{Bus, Cpu};
        struct Probe<'a> {
            rom: &'a [u8],
            xy: [u16; 2],
            values: [u8; 2],
            bad: bool,
        }
        impl Bus for Probe<'_> {
            fn read(&mut self, addr: u16) -> u8 {
                if addr == self.xy[0] {
                    return self.values[0];
                }
                if addr == self.xy[1] {
                    return self.values[1];
                }
                if let Some(&b) = self.rom.get(addr.wrapping_sub(0x8000) as usize) {
                    b
                } else {
                    self.bad = true;
                    0
                }
            }
            fn write(&mut self, _addr: u16, _data: u8) {
                self.bad = true;
            }
        }
        let config = Config {
            policy: if p.alr {
                Policy::Stable
            } else {
                Policy::Official
            },
            ..Default::default()
        };
        let text = format!(
            ".bank 0, $8000\npair_start:\n{}\npair_end: rts\n.vectors pair_end,pair_start,pair_end\n",
            self.assembly()
        );
        let Ok(o) = forge_asm::assemble_generated("pair.ax", &text, &config) else {
            return false;
        };
        let Ok(img) = forge_asm::link_executable(&[o], &config) else {
            return false;
        };
        let (cycles, len) = self.replacement_cost;
        let end = 0x8000 + len as u16;
        if img.symbols.get("pair_end") != Some(&end) {
            return false;
        }
        let mut bus = Probe {
            rom: &img.rom[16..=16 + len as usize],
            xy: self.inputs,
            values: [0; 2],
            bad: false,
        };
        for x in 0..=255u8 {
            if clock.expired() {
                return false;
            }
            for y in 0..=255u8 {
                bus.values = [x, y];
                let expected = p.spec.eval(x, y);
                for status in [0x24, 0x25, 0x2c, 0x2d] {
                    let mut cpu = Cpu {
                        pc: 0x8000,
                        p: status,
                        a: 0x5a,
                        x: 0x03,
                        y: 0x86,
                        s: 0xc4,
                        halt: None,
                    };
                    let mut elapsed = 0;
                    while cpu.pc < end && !bus.bad && elapsed < cycles && cpu.halt.is_none() {
                        elapsed += u32::from(cpu.step(&mut bus).cycles);
                    }
                    if bus.bad
                        || elapsed != cycles
                        || cpu.pc != end
                        || cpu.halt.is_some()
                        || cpu.a != expected
                        || cpu.s != 0xc4
                        || cpu.x != 0x03
                        || cpu.y != 0x86
                        || (cpu.p ^ status) & 0x0c != 0
                    {
                        return false;
                    }
                }
            }
        }
        true
    }
}
