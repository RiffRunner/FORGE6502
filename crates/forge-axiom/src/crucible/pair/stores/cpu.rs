//! Compile a winner through the native assembler. Validate both destination
//! values, every write including the dummy RMW write, and the exact cycle
//! count on the independent stepper. All instruction fetches must be local.
use super::*;
use forge_isa::{Bus, Cpu};

fn encode(code: &[String], policy: Policy) -> Option<Vec<u8>> {
    let config = Config {
        policy,
        ..Default::default()
    };
    let src = format!(
        ".bank 0, $8000\nstart:\n{}\nend_code: rts\n.vectors end_code,start,end_code\n",
        code.join("\n")
    );
    let o = forge_asm::assemble_generated("rmw.ax", &src, &config).ok()?;
    let img = forge_asm::link_executable(&[o], &config).ok()?;
    let len = img.symbols.get("end_code")?.checked_sub(0x8000)? as usize;
    Some(img.rom.get(16..16 + len)?.to_vec())
}
pub(super) fn price(code: &[String], policy: Policy) -> Option<Cost> {
    let bytes = encode(code, policy)?;
    let mut pos = 0;
    let mut cycles = 0;
    for _ in code {
        let byte = *bytes.get(pos)?;
        if !policy.allows(byte, false, false, false) {
            return None;
        }
        let op = forge_asm::opcode(byte);
        cycles += u32::from(op.cycles);
        pos += op.len as usize;
    }
    (pos == bytes.len()).then_some((cycles, pos as u32))
}
struct Trace<'a> {
    code: &'a [u8],
    address: [u16; 2],
    value: [u8; 2],
    writes: [(u16, u8); 3],
    count: usize,
    bad: bool,
}
impl Bus for Trace<'_> {
    fn read(&mut self, addr: u16) -> u8 {
        if addr == self.address[0] {
            return self.value[0];
        }
        if addr == self.address[1] && addr != ABSENT {
            return self.value[1];
        }
        if let Some(&b) = self.code.get(addr.wrapping_sub(0x8000) as usize) {
            return b;
        }
        self.bad = true;
        0
    }
    fn write(&mut self, addr: u16, val: u8) {
        if let Some(w) = self.writes.get_mut(self.count) {
            *w = (addr, val);
            self.count += 1;
        } else {
            self.bad = true
        }
        if addr == self.address[0] {
            self.value[0] = val
        }
        if addr == self.address[1] {
            self.value[1] = val
        }
    }
}
pub(super) fn check(
    target: &Target,
    code: &[String],
    cost: Cost,
    policy: Policy,
    clock: Deadline,
) -> bool {
    let Some(bytes) = encode(code, policy) else {
        return false;
    };
    if bytes.len() != cost.1 as usize {
        return false;
    }
    let end = 0x8000 + bytes.len() as u16;
    let address = target.first.inputs;
    let mut bus = Trace {
        code: &bytes,
        address,
        value: [0; 2],
        writes: [(0, 0); 3],
        count: 0,
        bad: false,
    };
    for i in 0..target.domain() {
        if i % 256 == 0 && clock.expired() {
            return false;
        }
        let (m, x) = (i as u8, (i >> 8) as u8);
        let [updated, result] = target.eval(m, x);
        let expected = [(address[0], m), (address[0], updated), (target.out, result)];
        for status in [0x24, 0x25, 0x2c, 0x2d] {
            bus.value = [m, x];
            bus.count = 0;
            let mut cpu = Cpu {
                pc: 0x8000,
                p: status,
                a: 0xd1,
                x: 0xd2,
                y: 0xd3,
                s: 0xde,
                halt: None,
            };
            let mut cycles = 0;
            for _ in code {
                if cpu.pc >= end || cpu.halt.is_some() {
                    return false;
                }
                cycles += u32::from(cpu.step(&mut bus).cycles);
            }
            if bus.bad
                || bus.count != 3
                || bus.writes != expected
                || cpu.pc != end
                || cpu.halt.is_some()
                || cycles != cost.0
                || cpu.a != result
                || cpu.x != 0xd2
                || cpu.y != 0xd3
                || cpu.s != 0xde
                || (cpu.p ^ status) & 0x0c != 0
            {
                return false;
            }
        }
    }
    true
}
