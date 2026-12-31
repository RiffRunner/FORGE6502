//! Interval assertions on actual CPU transfers, including dummy cycles.
//! Count every matching transfer. A truncated log cannot pass an assertion.
use super::*;
use forge_emulator::{BusConfig, BusFilter};
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Expected {
    filter: Value,
    count: usize,
    first_address: Option<Value>,
    stride: Option<i32>,
    period: Option<u64>,
    max_span: Option<u64>,
    max_last_cycle: Option<u64>,
    values: Option<Vec<u8>>,
}
pub(super) struct Probe {
    filters: Vec<(BusFilter, Expected, Option<u16>)>,
}
impl Probe {
    pub(super) fn start(game: &Game, m: &mut Machine, rows: &Value) -> R<Self> {
        let rows = rows.as_array().ok_or("expect_bus requires an array")?;
        if rows.is_empty() || rows.len() > 64 {
            return Err("expected 1..64 bus checks".into());
        }
        let mut total = 0usize;
        let mut filters = Vec::new();
        for row in rows {
            let e: Expected = serde_json::from_value(row.clone())?;
            let mut spec = bus::config(game, json!({"filters":[e.filter]}))?;
            let filter = spec.filters.remove(0);
            filter.validate()?;
            if filter.stop {
                return Err("test filters record the entire interval. Omit stop".into());
            }
            if e.count > 65536 - total {
                return Err("bus expectations exceed 65536 transfers in one step".into());
            }
            total += e.count;
            if e.values.as_ref().is_some_and(|v| v.len() != e.count) {
                return Err("expected bus values must match count".into());
            }
            if e.count == 0
                && (e.first_address.is_some() || e.max_span.is_some() || e.max_last_cycle.is_some())
            {
                return Err("address and cycle checks need a positive bus count".into());
            }
            if e.count < 2 && (e.stride.is_some() || e.period.is_some()) {
                return Err("stride and period require at least two transfers".into());
            }
            let address = match &e.first_address {
                Some(Value::String(s)) => Some(game.addr(s)?),
                Some(n) => Some(n.as_u64().ok_or("invalid first bus address")?.try_into()?),
                None => None,
            };
            filters.push((filter, e, address));
        }
        // Leave one extra slot when possible to show an off-by-one.
        m.set_bus_trace(Some(BusConfig {
            capacity: (total + 1).min(65536),
            filters: filters.iter().map(|(f, _, _)| f.clone()).collect(),
        }))?;
        Ok(Self { filters })
    }
    pub(super) fn check(
        self,
        m: &mut Machine,
        start: u64,
        step: usize,
        measurements: &mut Vec<Value>,
    ) -> R<usize> {
        let stats = m.bus_events(0, 0);
        if stats["lost"] != 0 || stats["dropped"] != 0 {
            return Err(format!(
                "bus transfer overflow, expected fewer matching accesses (lost {}, dropped {})",
                stats["lost"], stats["dropped"]
            )
            .into());
        }
        for (i, (f, e, first)) in self.filters.iter().enumerate() {
            let selected = m
                .bus_tail(65536)
                .filter(|ev| f.accepts(ev))
                .collect::<Vec<_>>();
            if selected.len() != e.count {
                return Err(format!(
                    "bus check {i} expected {} transfers, observed {}",
                    e.count,
                    selected.len()
                )
                .into());
            }
            let mut obs = json!({"step":step,"index":i,"count":selected.len()});
            if let (Some(a), Some(b)) = (selected.first(), selected.last()) {
                let span = b.cycle - a.cycle;
                obs["first_cycle"] = json!(a.cycle - start);
                obs["last_cycle"] = json!(b.cycle - start);
                obs["span"] = json!(span);
                obs["first_address"] = json!(a.addr);
                obs["last_address"] = json!(b.addr);
                if let Some(addr) = first
                    && a.addr != *addr
                {
                    return Err(format!(
                        "bus check {i} expected first address ${addr:04x}, observed ${:04x}",
                        a.addr
                    )
                    .into());
                }
                if let Some(n) = e.max_span
                    && span > n
                {
                    return Err(format!("bus check {i} spanned {span} cycles, limit {n}").into());
                }
                if let Some(n) = e.max_last_cycle
                    && b.cycle - start > n
                {
                    return Err(format!(
                        "bus check {i} last transfer at +{}, limit {n}",
                        b.cycle - start
                    )
                    .into());
                }
            }
            for (j, ev) in selected.iter().enumerate() {
                if let Some(values) = &e.values
                    && values[j] != ev.value
                {
                    return Err(format!(
                        "bus check {i} transfer {j} expected {}, observed {} at +{}",
                        values[j],
                        ev.value,
                        ev.cycle - start
                    )
                    .into());
                }
                if j != 0 {
                    let prior = selected[j - 1];
                    if let Some(n) = e.stride
                        && i32::from(ev.addr) - i32::from(prior.addr) != n
                    {
                        return Err(format!("bus check {i} transfer {j} expected address stride {n}, observed ${:04x} to ${:04x}",prior.addr,ev.addr).into());
                    }
                    if let Some(n) = e.period
                        && ev.cycle - prior.cycle != n
                    {
                        return Err(format!(
                            "bus check {i} transfer {j} expected period {n}, observed {}",
                            ev.cycle - prior.cycle
                        )
                        .into());
                    }
                }
            }
            measurements.push(obs);
        }
        m.set_bus_trace(None)?;
        Ok(self.filters.len())
    }
}
