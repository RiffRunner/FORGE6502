//! Path-sensitive warnings about observed machine instructions. Unknown
//! effective addresses, unmodeled calls and indirect transfers drop facts.
//! These are checks on possible instruction paths. No assumption about the
//! current PPU dot, a user's power-on sequence or IRQ timing is a proof.
use super::*;
use forge_asm::{Access, KnownBits, Line, Mode, RegisterFacts, Stability, opcode};
use std::collections::VecDeque;
mod polling;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Latch {
    #[default]
    Unknown,
    First,
    Scroll(usize),
    Address(usize),
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Ports {
    latch: Latch,
    last_disable: Option<usize>,
    dma_offset: Option<usize>,
    ram_disabled: Option<usize>,
    ram_readonly: Option<usize>,
    blanked: bool,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Facts {
    registers: RegisterFacts,
    ports: Ports,
}
fn join<T: Copy + PartialEq + Default>(a: &mut T, b: T) {
    if *a != b {
        *a = T::default()
    }
}
type Warn<'a> = dyn FnMut(&'static str, &'static str, Option<usize>, u16) + 'a;
impl Facts {
    fn merge(&mut self, other: Self) -> bool {
        let old = *self;
        self.registers.join(other.registers);
        let (a, b) = (&mut self.ports, other.ports);
        join(&mut a.latch, b.latch);
        join(&mut a.last_disable, b.last_disable);
        join(&mut a.dma_offset, b.dma_offset);
        join(&mut a.ram_disabled, b.ram_disabled);
        join(&mut a.ram_readonly, b.ram_readonly);
        a.blanked &= b.blanked;
        *self != old
    }
    fn operand(
        &mut self,
        addr: u16,
        write: Option<KnownBits>,
        mapper: u16,
        id: usize,
        warn: &mut Warn<'_>,
    ) {
        let p = &mut self.ports;
        if mapper == 4 {
            if (0x6000..0x8000).contains(&addr) {
                if let Some(at) = p.ram_disabled {
                    warn(
                        "W1020",
                        "MMC3 PRG RAM was disabled. Reads can see open bus and writes can be lost.",
                        Some(at),
                        addr,
                    );
                } else if write.is_some()
                    && let Some(at) = p.ram_readonly
                {
                    warn(
                        "W1021",
                        "MMC3 PRG RAM was write-protected. Enable writes before storing.",
                        Some(at),
                        addr,
                    );
                }
            } else if (0xa000..0xc000).contains(&addr)
                && addr & 1 != 0
                && let Some(v) = write
            {
                p.ram_disabled = (v.masked(0x80) == Some(0)).then_some(id);
                p.ram_readonly = (v.masked(0xc0) == Some(0xc0)).then_some(id);
            }
        }
        if addr == 0x4014
            && let Some(v) = write
        {
            if let Some(at) = p.dma_offset {
                warn(
                    "W1019",
                    "Sprite DMA can begin at a nonzero OAM offset and wrap. Reset OAMADDR before a full sprite upload.",
                    Some(at),
                    addr,
                );
            }
            if let Some(0x20..=0x40) = v.masked(255) {
                warn(
                    "W1018",
                    "This DMA source page includes memory-mapped I/O. Check the source page number.",
                    None,
                    addr,
                );
                p.latch = Latch::Unknown;
                p.last_disable = None;
            }
            return;
        }
        if !(0x2000..0x4000).contains(&addr) {
            return;
        }
        let r = addr & 7;
        if r == 7
            && let Latch::Address(at) = p.latch
        {
            warn(
                "W1015",
                "PPUDATA follows the first PPUADDR write. Supply the low address byte before accessing data.",
                Some(at),
                addr,
            );
        }
        if let Some(v) = write {
            match r {
                0 => {
                    if v.masked(0x80) == Some(0x80)
                        && let Some(at) = p.last_disable
                    {
                        warn(
                            "W1017",
                            "Re-enabling PPUCTRL.7 during the same VBlank can trigger another NMI. Check the handler's reentrancy.",
                            Some(at),
                            addr,
                        );
                    }
                    p.last_disable = (v.masked(0x80) == Some(0)).then_some(id);
                }
                1 => p.blanked = v.masked(0x18) == Some(0),
                2 => warn(
                    "W1022",
                    "PPUSTATUS is read-only. A store does not clear the write toggle.",
                    None,
                    addr,
                ),
                3 => p.dma_offset = v.masked(255).filter(|x| *x != 0).map(|_| id),
                4 => p.dma_offset = None,
                5 | 6 => {
                    p.latch = match p.latch {
                        Latch::First => {
                            if r == 5 {
                                Latch::Scroll(id)
                            } else {
                                Latch::Address(id)
                            }
                        }
                        Latch::Scroll(at) | Latch::Address(at) => {
                            if matches!(p.latch, Latch::Address(_)) != (r == 6) {
                                warn(
                                    "W1016",
                                    "PPUSCROLL and PPUADDR share a write toggle. Verify this mixed pair is an intentional scroll effect.",
                                    Some(at),
                                    addr,
                                );
                            }
                            Latch::First
                        }
                        Latch::Unknown => Latch::Unknown,
                    };
                }
                _ => {}
            }
            if (r == 6 || r == 7) && !p.blanked {
                warn(
                    "W1003",
                    "Verify PPU blanking and the shared address latch at this store.",
                    None,
                    addr,
                );
            }
        } else if r == 2 {
            p.latch = Latch::First;
            p.last_disable = None;
        }
    }
    fn step(&mut self, l: &Line, id: usize, mapper: u16, warn: &mut Warn<'_>) {
        let op = opcode(l.bytes[0]);
        let before = self.registers;
        self.registers
            .apply(*op, l.bytes.get(1).copied().unwrap_or_default());
        if matches!(op.mode, Mode::IndX | Mode::IndY) {
            self.ports = Ports::default();
            return;
        }
        if !matches!(op.mode, Mode::Abs | Mode::AbsX | Mode::AbsY) || op.access() == Access::Control
        {
            return;
        }
        let base = u16::from_le_bytes([l.bytes[1], l.bytes[2]]);
        let index = match op.mode {
            Mode::AbsX => before.x.masked(255),
            Mode::AbsY => before.y.masked(255),
            _ => Some(0),
        };
        let Some(index) = index else {
            if (0x1f01..=0x401f).contains(&base) || mapper == 4 && (0x9f01..0xc000).contains(&base)
            {
                self.ports = Ports::default();
            }
            return;
        };
        let addr = base.wrapping_add(u16::from(index));
        if op.mode != Mode::Abs && (op.access() != Access::Read || addr >> 8 != base >> 8) {
            // Indexed stores and RMW first perform a read using the
            // uncorrected high byte. A crossing read does this too.
            let provisional = (base & 0xff00) | (addr & 0xff);
            if (0x2000..=0x401f).contains(&provisional) {
                warn(
                    "W1023",
                    "The indexed bus cycle reads an I/O register before the final access. Check read side effects.",
                    None,
                    provisional,
                );
                self.operand(provisional, None, mapper, id, warn);
            }
        }
        if op.stability == Stability::Sensitive {
            self.ports = Ports::default();
            return;
        }
        if (0x2000..0x4020).contains(&addr)
            && (op.mnemonic == "NOP" || op.access() == Access::ReadModifyWrite)
        {
            warn("W1004", "Observable I/O read or dummy write.", None, addr);
        }
        if matches!(op.access(), Access::Read | Access::ReadModifyWrite) {
            self.operand(addr, None, mapper, id, warn);
        }
        if op.access() == Access::ReadModifyWrite {
            self.operand(addr, Some(KnownBits::default()), mapper, id, warn);
            self.operand(addr, Some(KnownBits::default()), mapper, id, warn);
        } else if op.access() == Access::Write {
            let value = match op.mnemonic {
                "STA" => before.a,
                "STX" => before.x,
                "STY" => before.y,
                "SAX" => before.a.and(before.x),
                _ => KnownBits::default(),
            };
            self.operand(addr, Some(value), mapper, id, warn);
        }
    }
}

fn edges(l: &Line) -> [Option<u16>; 2] {
    let op = opcode(l.bytes[0]);
    let next = l.addr.checked_add(u16::from(op.len));
    match op.mnemonic {
        "JMP" if op.mode == Mode::Abs => [Some(u16::from_le_bytes([l.bytes[1], l.bytes[2]])), None],
        "JMP" | "JSR" | "RTS" | "RTI" | "BRK" | "JAM" => [None, None],
        _ if op.mode == Mode::Rel => [
            next,
            next.map(|pc| pc.wrapping_add_signed(l.bytes[1] as i8 as i16)),
        ],
        _ => [next, None],
    }
}
pub(super) fn inspect(b: &Build, out: &mut Vec<Value>) {
    let code = b
        .image
        .listing
        .iter()
        .filter(|l| l.code)
        .collect::<Vec<_>>();
    let index = code
        .iter()
        .enumerate()
        .map(|(i, l)| ((l.bank, l.addr), i))
        .collect::<BTreeMap<_, _>>();
    let mut initial = vec![true; code.len()];
    let mut roots = BTreeSet::new();
    let end = 16 + b.unit.config.prg_kib * 1024;
    for &bytes in b.image.rom[end - 6..end].as_chunks::<2>().0 {
        roots.insert(u16::from_le_bytes(bytes));
    }
    let successors = code
        .iter()
        .map(|l| {
            if l.bytes[0] == 0x20 {
                roots.insert(u16::from_le_bytes([l.bytes[1], l.bytes[2]]));
                roots.insert(l.addr.wrapping_add(3));
            }
            if b.image.may_remap(l) {
                return [None, None];
            }
            edges(l).map(|edge| {
                let &target = index.get(&(l.bank, edge?))?;
                initial[target] = false;
                Some(target)
            })
        })
        .collect::<Vec<_>>();
    if b.unit.config.region == "dendy" {
        polling::inspect(&code, &successors, out);
    }
    let mut reaching = vec![None; code.len()];
    let mut queue = VecDeque::new();
    for (i, l) in code.iter().enumerate() {
        if initial[i] || roots.contains(&l.addr) {
            reaching[i] = Some(Facts::default());
            queue.push_back(i)
        }
    }
    let mapper = b.unit.config.mapper;
    while let Some(i) = queue.pop_front() {
        let mut f = reaching[i].unwrap();
        f.step(code[i], i, mapper, &mut |_, _, _, _| {});
        for j in successors[i].into_iter().flatten() {
            if let Some(old) = &mut reaching[j] {
                if !old.merge(f) {
                    continue;
                }
            } else {
                reaching[j] = Some(f)
            }
            queue.push_back(j);
        }
    }
    for (i, l) in code.iter().enumerate() {
        let mut seen = BTreeSet::new();
        let mut facts = reaching[i].unwrap_or_default();
        facts.step(l, i, mapper, &mut |id, msg, prior, address| {
            if !seen.insert((id, address)) {
                return;
            }
            let context = prior.map(|p| {
                let previous = code[p];
                json!({
                    "file":previous.file, "line":previous.line,
                    "pc":previous.addr, "bank":previous.bank
                })
            });
            out.push(json!({
                "code":id, "certainty":"potential", "file":l.file, "line":l.line,
                "pc":l.addr, "bank":l.bank, "address":address, "message":msg, "related":context
            }));
        });
    }
}
