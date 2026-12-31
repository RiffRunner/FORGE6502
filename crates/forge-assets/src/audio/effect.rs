//! Effect deadlines include the real JSR and RTS. Once assembled, the only
//! layout variables are taken branch penalties, (zp),Y page crossings and the
//! pointer-high increment. Evaluate all 256 low bytes. Replay the extremal
//! placements with the CPU independently of the closed-form timing model.
use super::*;
use forge_asm::{Config, Mode, Policy, assemble_generated, link_executable};
use forge_isa::{Bus, Cpu};

#[derive(Clone, Copy)]
struct Event {
    frame: usize,
    offset: usize,
    duration: usize,
    count: usize,
    control: usize,
}

impl Event {
    fn size(self) -> usize {
        2 + 2 * self.count
    }
}

fn events(stream: &[u8]) -> Result<Vec<Event>> {
    let mut list = vec![];
    let (mut frame, mut offset) = (1, 0);
    while let Some(&duration) = stream.get(offset).filter(|&&v| v != 0) {
        let count = *stream.get(offset + 1).ok_or("missing effect count")? as usize;
        let payload = stream
            .get(offset + 2..offset + 2 + 2 * count)
            .ok_or("missing effect data")?;
        let control = payload
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|p| p[0] == 0x15)
            .count();
        let evt = Event {
            frame,
            offset,
            duration: duration.into(),
            count,
            control,
        };
        list.push(evt);
        frame += evt.duration;
        offset += evt.size();
    }
    if list.is_empty() || stream.get(offset..) != Some(&[0][..]) {
        return Err("invalid effect stream terminator".into());
    }
    Ok(list)
}

#[derive(Clone, Copy)]
struct Layout {
    code: usize,
    // Offset of PC after each branch, then the signed displacement.
    branches: [(usize, i8); 7],
}

#[derive(Clone, Copy)]
struct Costs {
    low: usize,
    stream_low: usize,
    cross: [usize; 7],
}

impl Layout {
    fn at(self, low: usize) -> Costs {
        let cross = self.branches.map(|(next, d)| {
            let pc = low + next;
            usize::from(pc / 256 != pc.wrapping_add_signed(d as isize) / 256)
        });
        Costs {
            low,
            stream_low: (low + self.code) & 255,
            cross,
        }
    }
}

const START: usize = 27;
impl Costs {
    fn idle(self) -> usize {
        18 + self.cross[0]
    }
    fn wait(self) -> usize {
        25 + self.cross[1]
    }
    fn stop(self) -> usize {
        34 + self.cross[2]
    }
    fn event(self, e: Event) -> usize {
        let end = ((self.stream_low + e.offset) & 255) + e.size();
        // Every payload byte (including duration and count) is read once.
        let page = end.saturating_sub(256);
        // The pointer advance increments the high byte at the boundary even
        // if the final load was still in the initial page.
        let advance = if end >= 256 { 23 } else { 19 + self.cross[6] };
        let writes = if e.count == 0 {
            44 + self.cross[3]
        } else {
            // $4015 takes the absolute store path to avoid an IRQ-acknowledging
            // dummy read. Other addresses use STA $4000,X. Last loop exit
            // costs one cycle less than an ordinary taken branch.
            42 + 40 * e.count
                + e.control
                + (e.count - e.control) * self.cross[4]
                + (e.count - 1) * self.cross[5]
        };
        writes + advance + page
    }
}

struct Measurement {
    costs: Costs,
    min: usize,
    max: usize,
    frame: usize,
    total: usize,
}

impl Measurement {
    fn new(costs: Costs, events: &[Event]) -> Self {
        let mut m = Self {
            costs,
            min: usize::MAX,
            max: 0,
            frame: 0,
            total: START + costs.stop(),
        };
        for &event in events {
            let n = costs.event(event);
            m.min = m.min.min(n);
            if n > m.max {
                m.max = n;
                m.frame = event.frame;
            }
            m.total += n + (event.duration - 1) * costs.wait();
        }
        m
    }
}

struct Probe {
    ram: Vec<u8>,
    zp: usize,
    reads: Vec<u16>,
    writes: Vec<(u16, u8)>,
    bad: Option<u16>,
}

impl Bus for Probe {
    fn read(&mut self, addr: u16) -> u8 {
        match addr {
            0x8000..=0xffff | 0x0100..=0x01ff => {}
            0x4000..=0x400f => self.reads.push(addr),
            _ if (self.zp..=self.zp + 2).contains(&(addr as usize)) => {}
            _ => self.bad = Some(addr),
        }
        self.ram[addr as usize]
    }
    fn write(&mut self, addr: u16, val: u8) {
        match addr {
            0x4000..=0x400f | 0x4015 => self.writes.push((addr, val)),
            0x0100..=0x01ff => self.ram[addr as usize] = val,
            _ if (self.zp..=self.zp + 2).contains(&(addr as usize)) => {
                self.ram[addr as usize] = val
            }
            _ => self.bad = Some(addr),
        }
    }
}

struct Player {
    layout: Layout,
    bus: Probe,
    start: u16,
    tick: u16,
    source: usize,
}

impl Player {
    fn assemble(code: &str, prefix: &str, stream: &[u8], zp: usize, low: usize) -> Result<Self> {
        // With both player and stream in stable PRG, changing the CPU page
        // without changing the low byte cannot affect instruction timing.
        let base = 0x8100 + low;
        let test = format!(
            "reset: jsr {prefix}_start\none: jmp one\nprobe: jsr {prefix}_tick\ntwo: jmp two\n.org ${base:04x}\n{code}\n.byte 0\n"
        );
        let cfg = Config {
            policy: Policy::Official,
            ..Config::default()
        };
        let object = assemble_generated("<effect>", &test, &cfg).map_err(|e| e.to_string())?;
        let image = link_executable(&[object], &cfg).map_err(|e| e.to_string())?;
        let source = image.symbols[&format!("{prefix}_effect")] as usize;
        if source <= base || source - base >= 256 || source + stream.len() > 0xfffa {
            return Err("unexpected effect player layout".into());
        }
        let mut edges = vec![];
        for l in image.listing.iter().filter(|l| l.code) {
            let op = forge_isa::opcode(l.bytes[0]);
            if op.mode == Mode::Rel {
                edges.push((l.addr as usize + 2 - base, l.bytes[1] as i8));
            }
        }
        let layout = Layout {
            code: source - base,
            branches: edges
                .try_into()
                .map_err(|_| "unexpected effect branch shape")?,
        };
        let mut ram = vec![0; 65536];
        ram[0x8000..].copy_from_slice(&image.rom[16..32784]);
        ram[source..source + stream.len()].copy_from_slice(stream);
        Ok(Self {
            layout,
            start: image.symbols["reset"],
            tick: image.symbols["probe"],
            source,
            bus: Probe {
                ram,
                zp,
                reads: vec![],
                writes: vec![],
                bad: None,
            },
        })
    }

    fn call(
        &mut self,
        pc: u16,
        cycles: usize,
        pairs: &[u8],
        offset: usize,
        wait: usize,
    ) -> Result<()> {
        let mut cpu = Cpu {
            pc,
            a: 0xa5,
            x: 0xff,
            y: 0x9f,
            p: 0xef,
            ..Cpu::default()
        };
        let initial = cpu.s;
        let mut elapsed = 0usize;
        let mut depth = 0;
        let bus = &mut self.bus;
        bus.reads.clear();
        bus.writes.clear();
        while cpu.pc != pc + 3 {
            elapsed += cpu.step(bus).cycles as usize;
            if cpu.halt.is_some() || cpu.s > initial || elapsed > 4096 || bus.bad.is_some() {
                return Err(format!(
                    "invalid effect execution at ${pc:04x}, unexpected bus access {:?}",
                    bus.bad
                ));
            }
            depth = depth.max(initial - cpu.s);
        }
        let ptr = usize::from(bus.ram[bus.zp]) + 256 * usize::from(bus.ram[bus.zp + 1]);
        if elapsed != cycles {
            return Err(format!(
                "effect timing mismatch at stream offset {offset}, expected {cycles} cycles and observed {elapsed}"
            ));
        }
        if cpu.s != initial
            || depth != 2 + u8::from(!pairs.is_empty())
            || ptr != self.source + offset
            || bus.ram[bus.zp + 2] as usize != wait
        {
            return Err(format!(
                "effect calling convention or cursor mismatch at offset {offset}"
            ));
        }
        if !bus.writes.iter().copied().eq(pairs
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| (0x4000 + u16::from(p[0]), p[1])))
            || !bus.reads.iter().copied().eq(pairs
                .as_chunks::<2>()
                .0
                .iter()
                .filter(|p| p[0] != 0x15)
                .map(|p| 0x4000 + u16::from(p[0])))
        {
            return Err(format!("effect APU access mismatch at offset {offset}"));
        }
        Ok(())
    }

    fn verify(mut self, stream: &[u8], events: &[Event]) -> Result<usize> {
        let cost = self.layout.at((self.source - self.layout.code) & 255);
        self.call(self.start, START, &[], 0, 1)?;
        let mut count = 1;
        for &e in events {
            let end = e.offset + e.size();
            self.call(
                self.tick,
                cost.event(e),
                &stream[e.offset + 2..end],
                end,
                e.duration,
            )?;
            count += 1;
            if e.duration > 1 {
                self.call(self.tick, cost.wait(), &[], end, e.duration - 1)?;
                count += 1;
                // Every nonzero decremented value takes exactly the same
                // branch. Skip repetitions of this tested waiting path.
                self.bus.ram[self.bus.zp + 2] = 1;
            }
        }
        self.call(self.tick, cost.stop(), &[], stream.len() - 1, 0)?;
        self.call(self.tick, cost.idle(), &[], stream.len() - 1, 0)?;
        Ok(count + 2)
    }
}

pub(super) fn profile(
    code: &str,
    prefix: &str,
    stream: &[u8],
    zp: usize,
    at: Option<usize>,
    options: &Value,
) -> Result<Value> {
    let events = events(stream)?;
    let base = Player::assemble(code, prefix, stream, zp, 0)?;
    let layout = base.layout;
    let combined = layout.code + stream.len();
    if let Some(address) = at
        && (address < 0x8000 || address + combined > 0xfffa)
    {
        return Err(format!(
            "effect_address must fit {combined} bytes of stable PRG at $8000..$FFF9"
        ));
    }
    let cases: Vec<_> = (0..=255)
        .map(|low| Measurement::new(layout.at(low), &events))
        .collect();
    let fastest = cases.iter().min_by_key(|c| c.max).expect("256 alignments");
    let slowest = cases
        .iter()
        .min_by_key(|c| std::cmp::Reverse(c.max))
        .expect("256 alignments");
    let applied = at.map(|addr| &cases[addr & 255]).unwrap_or(slowest);
    budget(options, "max_tick_cycles", applied.max)?;
    let mut witnesses = vec![0, fastest.costs.low, slowest.costs.low, applied.costs.low];
    witnesses.sort_unstable();
    witnesses.dedup();
    let mut calls = base.verify(stream, &events)?;
    for &low in &witnesses[1..] {
        calls += Player::assemble(code, prefix, stream, zp, low)?.verify(stream, &events)?;
    }
    let costs = applied.costs;
    Ok(json!({
        "player_bytes":layout.code,
        "resident_prg_bytes":combined,
        "effect_address":at,
        "max_tick_cycles":applied.max,
        "max_tick_frame":applied.frame,
        "alignment_low_byte":costs.low,
        "start_cycles":START,
        "wait_cycles":costs.wait(),
        "terminator_cycles":costs.stop(),
        "idle_cycles":costs.idle(),
        "min_event_cycles":applied.min,
        "cycles_start_through_terminator":applied.total,
        "alignments_checked":256,
        "best_peak_cycles":fastest.max,
        "best_low_byte":fastest.costs.low,
        "worst_peak_cycles":slowest.max,
        "worst_low_byte":slowest.costs.low,
        "cpu_verified_low_bytes":witnesses,
        "cpu_verified_calls":calls
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_alignment_matches_the_real_player_including_all_branch_penalties() {
        // Include no-op, control-only, channel-only and both mixed paths.
        // The longest event spans a page for 65 possible alignments.
        let mixed: Vec<_> = (0..32)
            .map(|i| {
                if i % 3 == 0 {
                    json!([0x4015, 0])
                } else {
                    json!([0x400c, 0x30])
                }
            })
            .collect();
        let data = json!({"kind":"effect","frames":[
            {"duration":255,"writes":[]},
            {"writes":[[0x400c,0x30]]},
            {"duration":2,"writes":mixed},
            {"writes":[[0x4015,0],[0x4015,0]]}
        ]});
        let mut files = Outputs::new();
        let report = super::super::effect(
            &data,
            &json!({"zp":253,"require_disable":true}),
            "fx",
            "fx",
            &mut files,
        )
        .unwrap();
        let stream = &files["sfx"];
        let source = std::str::from_utf8(&files["sfx.s"])
            .unwrap()
            .split_once("    .incbin")
            .unwrap()
            .0;
        let events = events(stream).unwrap();
        let mut low = usize::MAX;
        let mut high = 0;
        for n in 0..=255 {
            let player = Player::assemble(source, "fx", stream, 253, n).unwrap();
            let model = Measurement::new(player.layout.at(n), &events);
            assert_eq!(player.verify(stream, &events).unwrap(), 9);
            low = low.min(model.max);
            high = high.max(model.max);
        }
        assert!(low < high);
        assert_eq!(report["timing"]["best_peak_cycles"], low);
        assert_eq!(report["timing"]["worst_peak_cycles"], high);
        assert_eq!(report["timing"]["max_tick_frame"], 257);
    }
}
