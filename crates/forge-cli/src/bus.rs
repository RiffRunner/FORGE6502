//! Physical CPU transfers. Logical instruction watchpoints remain separate.
use super::*;
use forge_emulator::{BusConfig, BusFilter};
use runtime::Game;

pub fn config(game: &Game, mut value: Value) -> R<BusConfig> {
    if !value.is_object() {
        return Err("bus configuration must be an object".into());
    }
    if let Some(filters) = value["filters"].as_array_mut() {
        for filter in filters {
            for k in ["start", "end", "pc", "pc_end"] {
                if let Some(s) = filter[k].as_str() {
                    filter[k] = json!(game.addr(s)?);
                }
            }
            for k in ["value", "opcode"] {
                if let Some(s) = filter[k].as_str() {
                    filter[k] = json!(num(s)?);
                }
            }
        }
    }
    Ok(serde_json::from_value(value)?)
}

fn options(game: &Game, a: &Args) -> R<BusConfig> {
    let mut config = if let Some(path) = a.val("bus-config") {
        if ["watch", "address", "length", "bus-kind", "access"]
            .iter()
            .any(|k| a.has(k))
        {
            return Err(
                "put filters in the bus configuration or use command-line filters separately"
                    .into(),
            );
        }
        config(game, serde_json::from_slice(&read_bounded(path, 1 << 20)?)?)?
    } else {
        if a.has("address") && a.has("watch") {
            return Err("choose --address for recording or --watch for a stop".into());
        }
        let start = a
            .val("watch")
            .or_else(|| a.val("address"))
            .map(|s| game.addr(s))
            .transpose()?;
        let base = start.unwrap_or(0);
        let len = a.num(
            "length",
            if start.is_some() { 1 } else { 65536 },
            65536 - base as usize,
        )?;
        if len == 0 {
            return Err("bus length must be positive".into());
        }
        BusConfig {
            filters: vec![BusFilter {
                start: base,
                end: base + (len - 1) as u16,
                access: a.val("access").unwrap_or("rw").to_owned(),
                kind: a.val("bus-kind").map(str::to_owned),
                stop: a.has("watch"),
                ..Default::default()
            }],
            ..Default::default()
        }
    };
    config.capacity = a.num("bus-capacity", config.capacity, 65536)?;
    Ok(config)
}

pub fn trace(game: &Game, m: &mut Machine, a: &Args) -> R<Value> {
    let cfg = options(game, a)?;
    let stopping = cfg.filters.iter().any(|r| r.stop);
    m.set_bus_trace(Some(cfg))?;
    let start = m.cpu();
    let frames = a
        .has("frames")
        .then(|| a.num("frames", 0, 36000))
        .transpose()?;
    let cycles = a
        .has("cycles")
        .then(|| a.num("cycles", 0, 1_000_000_000))
        .transpose()?;
    let until = a.val("until").map(|s| game.addr(s)).transpose()?;
    let default = if frames.is_some() || cycles.is_some() {
        100_000_000
    } else if stopping || until.is_some() {
        1_000_000
    } else {
        32
    };
    let budget = a.num("steps", default, 100_000_000)?;
    let mut hit = None;
    let mut steps = 0;
    let mut last_frame = None;
    let replay: Vec<[u8; 2]> = if let Some(path) = a.val("replay") {
        serde_json::from_slice(&read_bounded(path, 16 << 20)?)?
    } else {
        Vec::new()
    };
    let after = a.num("offset", 0, usize::MAX)? as u64;
    let limit = a.num("limit", 4096, 4096)?;
    let reason = loop {
        let c = m.cpu();
        let elapsed = (c.frame - start.frame) as usize;
        if frames.is_some_and(|n| elapsed >= n) {
            break "frames";
        }
        if cycles.is_some_and(|n| c.cycles - start.cycles >= n as u64) {
            break "cycles";
        }
        if until == Some(c.pc) {
            break "target";
        }
        if steps >= budget {
            break "steps";
        }
        if last_frame != Some(elapsed) {
            if let Some([a, b]) = replay.get(elapsed) {
                m.pad(0, *a);
                m.pad(1, *b);
            }
            last_frame = Some(elapsed);
        }
        m.step()?;
        steps += 1;
        if let Some(h) = m.bus_hit() {
            hit = Some(h);
            break "bus";
        }
    };
    let mut out = m.bus_events(after, limit);
    out["cpu"] = json!(m.cpu());
    out["steps"] = json!(steps);
    out["reason"] = json!(reason);
    out["hit"] = json!(hit);
    Ok(out)
}
