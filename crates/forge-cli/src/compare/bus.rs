//! Second execution of each ROM with bus tracing. Delimit the service
//! intervals from the first execution and check every replay boundary.
//! Transfer times and instruction PCs may legitimately differ. Equality
//! compares the ordered transfer type, address and byte, never a checksum.
use super::*;
use forge_emulator::{BusConfig, BusEvent, BusFilter};

const MAX_LOG: usize = 2_000_000;

struct Service {
    entry: u64,
    cycles: u64,
    events: Vec<BusEvent>,
}
pub(super) struct Audit {
    ticks: Vec<Vec<Service>>,
}

fn align(m: &mut Machine, cycle: u64, pc: u16, step: usize) -> R<()> {
    let need = cycle
        .checked_sub(m.cpu().cycles)
        .ok_or("bus replay passed target")?;
    m.run_cycles(need)?;
    let cpu = m.cpu();
    if cpu.cycles != cycle || cpu.pc != pc {
        return Err(format!("bus replay diverged at update {step}, expected ${pc:04X} at cycle {cycle}, got ${:04X} at {}",cpu.pc,cpu.cycles).into());
    }
    Ok(())
}

pub(super) fn record(
    rom: &[u8],
    markers: [u16; 2],
    samples: &[u16],
    pad: &[[u8; 2]],
    report: &Value,
    args: &Args,
) -> R<Audit> {
    let mut m = runtime::power_on(rom, args)?;
    let mut capacity = MAX_LOG;
    let mut rows = vec![];
    let ticks = report["ticks"].as_array().ok_or("missing tick data")?;
    let nmis = report["nmis"].as_array().ok_or("missing NMI data")?;
    if ticks.len() != pad.len() {
        return Err("missing bus replay ticks".into());
    }
    let mut windows = nmis.iter().filter(|n| n["depth"] == 0).peekable();
    let filter = BusConfig {
        capacity: 65536,
        filters: vec![
            BusFilter {
                start: 0x2000,
                end: 0x4017,
                ..Default::default()
            },
            BusFilter {
                start: 0x8000,
                access: "w".into(),
                ..Default::default()
            },
            BusFilter {
                kind: Some("oam_read".into()),
                ..Default::default()
            },
            BusFilter {
                kind: Some("dmc_read".into()),
                ..Default::default()
            },
        ],
    };
    for (i, t) in ticks.iter().enumerate() {
        let start = t["start"].as_u64().ok_or("missing wait start")?;
        let end = t["resume"].as_u64().ok_or("missing wait end")?;
        align(&mut m, start, markers[0], i + 1)?;
        if i > 0 {
            for (&addr, expected) in samples
                .iter()
                .zip(ticks[i - 1]["memory"].as_array().ok_or("missing samples")?)
            {
                if m.peek(addr) != expected.as_u64().ok_or("invalid sample")? as u8 {
                    return Err(format!(
                        "bus replay RAM divergence at ${addr:04X} before tick {}",
                        i + 1
                    )
                    .into());
                }
            }
        }
        m.pad(0, pad[i][0]);
        m.pad(1, pad[i][1]);
        m.set_bus_trace(Some(filter.clone()))?;
        align(&mut m, end, markers[1], i + 1)?;
        let stats = m.bus_events(0, 0);
        if stats["lost"] != 0 || stats["dropped"] != 0 {
            return Err(format!("bus audit log overflow at tick {}", i + 1).into());
        }
        let mut services = vec![];
        {
            let mut transfers = m.bus_tail(65536).peekable();
            while windows
                .peek()
                .is_some_and(|n| n["start"].as_u64().unwrap() < end)
            {
                let n = windows.next().unwrap();
                let entry = n["start"].as_u64().unwrap();
                let exit = n["exit"].as_u64().unwrap();
                if entry < start {
                    continue;
                }
                if exit > end {
                    return Err("partial service in wait".into());
                }
                while transfers.peek().is_some_and(|ev| ev.cycle <= entry) {
                    transfers.next();
                }
                let mut events = Vec::new();
                while transfers.peek().is_some_and(|ev| ev.cycle <= exit) {
                    capacity = capacity.checked_sub(1).ok_or(
                    "bus audit exceeds two million transfers per ROM. Shorten the input schedule.",
                )?;
                    events.push(*transfers.next().unwrap());
                }
                services.push(Service {
                    entry,
                    cycles: exit - entry,
                    events,
                });
            }
        }
        if services.iter().map(|s| s.cycles).sum::<u64>() != t["wait_nmi_cycles"].as_u64().unwrap()
        {
            return Err(format!("unmatched interrupt timing at update {}", i + 1).into());
        }
        rows.push(services);
        m.set_bus_trace(None)?;
    }
    if let Some(last) = ticks.last() {
        align(
            &mut m,
            last["start"].as_u64().unwrap() + last["cycles"].as_u64().unwrap(),
            markers[0],
            ticks.len() + 1,
        )?;
        if samples
            .iter()
            .zip(last["memory"].as_array().unwrap())
            .any(|(&addr, b)| b != m.peek(addr))
        {
            return Err("bus replay final memory differs".into());
        }
    }
    Ok(Audit { ticks: rows })
}
fn same(a: &BusEvent, b: &BusEvent) -> bool {
    (a.kind, a.addr, a.value, a.access) == (b.kind, b.addr, b.value, b.access)
}
fn detail(service: Option<&Service>, index: usize) -> Value {
    if let Some(s) = service
        && let Some(e) = s.events.get(index)
    {
        json!({"kind":e.kind,"address":e.addr,"value":e.value,"pc":e.pc,"relative_cycle":e.cycle-s.entry})
    } else {
        Value::Null
    }
}
fn category(e: &BusEvent) -> &'static str {
    match e.kind {
        "oam_read" | "oam_write" | "dmc_read" => e.kind,
        _ => match e.addr {
            0x2000..=0x3fff => "ppu",
            0x4014 => "oam_request",
            0x4016 => "controller",
            0x4017 if e.access == "r" => "controller",
            0x4000..=0x4017 => "apu",
            _ => "cartridge",
        },
    }
}
const STAGES: [&str; 5] = [
    "dma_request",
    "last_oam",
    "last_ppu",
    "last_apu",
    "last_cartridge",
];
fn milestones(s: Option<&Service>) -> String {
    let mut values = [None; STAGES.len()];
    if let Some(s) = s {
        for e in &s.events {
            if e.access != "w" {
                continue;
            }
            let mark = Some(e.cycle - s.entry);
            match category(e) {
                "oam_request" if values[0].is_none() => values[0] = mark,
                "oam_write" => values[1] = mark,
                "ppu" => values[2] = mark,
                "apu" => values[3] = mark,
                "cartridge" => values[4] = mark,
                _ => {}
            }
        }
    }
    values
        .map(|v| v.map_or_else(String::new, |n| n.to_string()))
        .join(",")
}
pub(super) fn compare(a: Audit, b: Audit, dir: &Path) -> R<(Value, Vec<Value>)> {
    let mut differences = vec![];
    let mut counts = [
        BTreeMap::<String, usize>::new(),
        BTreeMap::<String, usize>::new(),
    ];
    let mut csv="tick,ordinal,reference_cycles,candidate_cycles,reference_transfers,candidate_transfers,match,first_difference".to_owned();
    for role in ["reference", "candidate"] {
        for stage in STAGES {
            csv += &format!(",{role}_{stage}")
        }
    }
    csv.push('\n');
    let mut matches = 0;
    let mut services = 0;
    let mut empty = 0;
    for (i, (l, r)) in a.ticks.iter().zip(&b.ticks).enumerate() {
        let n = l.len().max(r.len());
        if n == 0 {
            empty += 1;
        }
        for j in 0..n {
            let (x, y) = (l.get(j), r.get(j));
            let left = x.map_or(&[][..], |s| s.events.as_slice());
            let right = y.map_or(&[][..], |s| s.events.as_slice());
            for (table, stream) in counts.iter_mut().zip([left, right]) {
                for e in stream {
                    *table.entry(category(e).to_owned()).or_default() += 1;
                }
            }
            let first = left
                .iter()
                .zip(right)
                .position(|(a, b)| !same(a, b))
                .or_else(|| {
                    (left.len() != right.len() || x.is_none() || y.is_none())
                        .then_some(left.len().min(right.len()))
                });
            if let Some(k) = first {
                differences.push(json!({"tick":i+1,"ordinal":j+1,"event":k+1,"reference":detail(x,k),"candidate":detail(y,k)}));
            } else {
                matches += 1;
            }
            services += 1;
            csv += &format!(
                "{},{},{},{},{},{},{},{},{},{}\n",
                i + 1,
                j + 1,
                x.map_or(0, |s| s.cycles),
                y.map_or(0, |s| s.cycles),
                left.len(),
                right.len(),
                first.is_none(),
                first.map_or_else(String::new, |k| (k + 1).to_string()),
                milestones(x),
                milestones(y)
            );
        }
    }
    write(&dir.join("bus.csv"), csv.as_bytes())?;
    write(
        &dir.join("bus-differences.json"),
        &serde_json::to_vec_pretty(&differences)?,
    )?;
    Ok((
        json!({
            "scope":"outer NMI intervals within paired waits, including nested transfers",
            "selection":"CPU $2000-$4017, cartridge writes $8000-$FFFF, OAM and DMC DMA",
            "compared":"transfer kind, address, direction and data, in order",
            "services":services,"matches":matches,"waits_without_nmi":empty,
            "mismatch_count":differences.len(),"first_mismatch":differences.first(),
            "reference":counts[0],"candidate":counts[1]
        }),
        differences,
    ))
}
