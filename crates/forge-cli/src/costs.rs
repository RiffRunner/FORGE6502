//! Compact attribution of actual elapsed NMI time, keyed by linked ROM offset.
//! Vector entry and OAM stalls are accounted for separately from unrelated work.
use super::*;
use std::collections::HashMap;
use std::fmt::Write as _;

pub const DEFAULT_PAIRS: usize = 262_144;
pub const MAX_PAIRS: usize = 1_048_576;

pub fn pair_limit(a: &Args) -> R<usize> {
    let limit = a.num("max-nmi-pairs", DEFAULT_PAIRS, MAX_PAIRS)?;
    if limit == 0 {
        return Err("E0210 --max-nmi-pairs must be positive".into());
    }
    Ok(limit)
}

#[derive(Default)]
struct Cost {
    instructions: u64,
    cycles: u64,
    dma: u64,
}

#[derive(Default, serde::Serialize)]
struct Summary {
    services: u64,
    instructions: u64,
    cycles: u64,
    vector_cycles: u64,
    oam_dma_cycles: u64,
    without_oam: u64,
    unmapped_cycles: u64,
}
impl Summary {
    fn add(&mut self, record: &Cost, vector: u64, unknown: u64) {
        self.services += 1;
        self.instructions += record.instructions;
        self.cycles += record.cycles + vector;
        self.vector_cycles += vector;
        self.oam_dma_cycles += record.dma;
        self.without_oam += record.cycles - record.dma;
        self.unmapped_cycles += unknown;
    }
}

pub struct Charges {
    // Keep a short integer identifier in the hot loop. Do not duplicate
    // potentially long source names across thousands of identical services.
    names: Vec<Value>,
    offsets: HashMap<usize, usize>,
    points: BTreeMap<u64, BTreeMap<usize, Cost>>,
    rows: usize,
    limit: usize,
}
impl Charges {
    pub fn new(map: &Value, limit: usize) -> R<Self> {
        if !(1..=MAX_PAIRS).contains(&limit) {
            return Err(format!("E0210 max-nmi-pairs must be in 1..={MAX_PAIRS}").into());
        }
        let mut offsets = HashMap::new();
        let mut names = vec![Value::Null];
        let mut lines = BTreeMap::new();
        if let Some(code) = map.get("instructions").and_then(Value::as_array) {
            for row in code {
                if let (Some(offset), Some(file), Some(n)) = (
                    row[0].as_u64().and_then(|v| v.checked_sub(16)),
                    row[3].as_str(),
                    row[4].as_u64(),
                ) && n > 0
                {
                    if offsets.len() >= 1_000_000 {
                        return Err("source listing exceeds one million instructions".into());
                    }
                    let id = *lines.entry((file, n)).or_insert_with(|| {
                        names.push(json!([file, n]));
                        names.len() - 1
                    });
                    if offsets.insert(offset as usize, id).is_some() {
                        return Err("duplicate instruction offset in debug map".into());
                    }
                }
            }
        }
        Ok(Self {
            names,
            offsets,
            points: BTreeMap::new(),
            rows: 0,
            limit,
        })
    }

    pub fn charge(
        &mut self,
        start: u64,
        offset: Option<usize>,
        cycles: u64,
        dma: u64,
    ) -> Result<(), String> {
        if dma > cycles {
            return Err("OAM DMA exceeded retirement interval".into());
        }
        let source = offset
            .and_then(|o| self.offsets.get(&o))
            .copied()
            .unwrap_or_default();
        let item = self
            .points
            .entry(start)
            .or_default()
            .entry(source)
            .or_insert_with(|| {
                self.rows += 1;
                Cost::default()
            });
        if self.rows > self.limit {
            return Err(format!(
                "E8005 NMI source report exceeds {} service/line pairs. Shorten the replay or use --max-nmi-pairs up to {MAX_PAIRS}",
                self.limit
            ));
        }
        item.instructions += 1;
        item.cycles += cycles;
        item.dma += dma;
        Ok(())
    }

    pub fn finish(mut self, profile: &mut Value) -> R<()> {
        let ticks = profile["ticks"]
            .as_array()
            .ok_or("missing profile ticks")?
            .iter()
            .map(|tick| {
                (
                    tick["start"].as_u64().unwrap(),
                    tick["resume"].as_u64().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let mut summary = Summary::default();
        let mut waits = Summary::default();
        let mut active = Summary::default();
        for event in profile["nmis"]
            .as_array_mut()
            .ok_or("missing profile services")?
        {
            let start = event["start"].as_u64().unwrap();
            let lines = self
                .points
                .remove(&start)
                .ok_or("missing retired NMI operations")?;
            let mut sum = Cost::default();
            let mut unknown = 0;
            let mut charges = Vec::with_capacity(lines.len());
            for (id, cost) in lines {
                sum.instructions += cost.instructions;
                sum.cycles += cost.cycles;
                sum.dma += cost.dma;
                if id == 0 {
                    unknown += cost.cycles;
                }
                charges.push(json!([id, cost.instructions, cost.cycles, cost.dma]));
            }
            let vectors = event["exclusive_cycles"]
                .as_u64()
                .unwrap()
                .checked_sub(sum.cycles)
                .filter(|n| *n >= 7 && n % 7 == 0)
                .ok_or("NMI vector accounting mismatch")?;
            if event["oam_dma_cycles"] != sum.dma {
                return Err("NMI DMA accounting mismatch".into());
            }
            summary.add(&sum, vectors, unknown);
            let tick = ticks.partition_point(|&(s, _)| s <= start);
            if tick > 0 {
                let wait = start < ticks[tick - 1].1;
                if wait {
                    waits.add(&sum, vectors, unknown)
                } else {
                    active.add(&sum, vectors, unknown)
                }
                event["tick"] = json!(tick);
                event["interval"] = json!(if wait { "wait" } else { "foreground" });
            }
            event["instructions"] = json!(sum.instructions);
            event["unmapped_cycles"] = json!(unknown);
            event["vector_cycles"] = json!(vectors);
            event["without_oam"] = json!(sum.cycles - sum.dma);
            event["line_costs"] = Value::Array(charges);
        }
        if self.points.len() > profile["nmi"]["incomplete"].as_u64().unwrap_or_default() as usize {
            return Err("unmatched NMI source records".into());
        }
        profile["nmi_sources"] = Value::Array(self.names);
        profile["nmi_costs"] = json!({"format":1,"all":summary,"wait":waits,"foreground":active});
        Ok(())
    }
}

/// Repeating totals on every line is error prone when users sum a CSV.
/// Keep service costs distinct from its normalized line-level table.
pub fn save(dir: &Path, role: &str, profile: &Value) -> R<()> {
    let sources = profile["nmi_sources"]
        .as_array()
        .ok_or("NMI sources missing")?;
    let mut data = String::from(
        "service,tick,interval,start,cycles,exclusive_cycles,vector_cycles,oam_dma_cycles,without_oam,instructions,unmapped_cycles\n",
    );
    let mut detail =
        String::from("service,source_id,instructions,cycles,oam_dma_cycles,without_oam\n");
    let mut names = String::from("source_id,file,line\n0,,\n");
    for (id, label) in sources.iter().enumerate().skip(1) {
        let name = label[0].as_str().unwrap();
        let escape = if name.trim_start().starts_with(['=', '+', '-', '@']) {
            "'"
        } else {
            ""
        };
        writeln!(
            names,
            "{id},\"{escape}{}\",{}",
            name.replace('"', "\"\""),
            label[1]
        )?;
    }
    for (i, n) in profile["nmis"].as_array().unwrap().iter().enumerate() {
        let ordinal = i + 1;
        let interval = n["interval"].as_str().unwrap_or("frame");
        writeln!(
            data,
            "{ordinal},{},{interval},{},{},{},{},{},{},{},{}",
            n["tick"].as_u64().unwrap_or(0),
            n["start"],
            n["cycles"],
            n["exclusive_cycles"],
            n["vector_cycles"],
            n["oam_dma_cycles"],
            n["without_oam"],
            n["instructions"],
            n["unmapped_cycles"]
        )?;
        for loc in n["line_costs"].as_array().unwrap() {
            let base = loc[2].as_u64().unwrap() - loc[3].as_u64().unwrap();
            writeln!(
                detail,
                "{ordinal},{},{},{},{},{base}",
                loc[0], loc[1], loc[2], loc[3]
            )?;
        }
    }
    for (suffix, table) in [("costs", data), ("sources", names), ("lines", detail)] {
        write(&dir.join(format!("{role}-{suffix}.csv")), table.as_bytes())?;
    }
    Ok(())
}

pub fn replay(
    m: &mut Machine,
    frames: u32,
    markers: &[u16],
    inputs: &[[u8; 2]],
    map: &Value,
    limit: usize,
) -> R<Value> {
    let mut costs = Charges::new(map, limit)?;
    let mut report = m.profile_replay_observed(
        frames,
        markers,
        inputs,
        &mut |start, _pc, offset, time, dma| costs.charge(start, offset, time, dma),
    )?;
    costs.finish(&mut report)?;
    Ok(report)
}
