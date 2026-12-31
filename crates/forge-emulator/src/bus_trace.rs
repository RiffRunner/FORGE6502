//! Physical CPU-side bus observations, separate from logical data watches.
use crate::Machine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
pub use tetanes_core::cpu::DmcOverlap;
use tetanes_core::cpu::{TransferKind, TransferLog};

const KINDS: &[(&str, TransferKind)] = &[
    ("opcode", TransferKind::Opcode),
    ("operand", TransferKind::Operand),
    ("read", TransferKind::Read),
    ("write", TransferKind::Write),
    ("vector", TransferKind::Vector),
    ("dummy_read", TransferKind::DummyRead),
    ("dummy_write", TransferKind::DummyWrite),
    ("dma_halt", TransferKind::DmaHalt),
    ("dma_dummy", TransferKind::DmaDummy),
    ("dma_hold", TransferKind::DmaHold),
    ("oam_read", TransferKind::OamRead),
    ("oam_write", TransferKind::OamWrite),
    ("dmc_read", TransferKind::DmcRead),
];

fn is_write(kind: TransferKind) -> bool {
    matches!(
        kind,
        TransferKind::Write | TransferKind::DummyWrite | TransferKind::OamWrite
    )
}

/// Each filter ANDs its fields. The address endpoints are inclusive.
/// Supplying pc alone restricts matches to one instruction address.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct BusFilter {
    pub start: u16,
    pub end: u16,
    pub pc: Option<u16>,
    pub pc_end: Option<u16>,
    pub opcode: Option<u8>,
    pub access: String,
    pub kind: Option<String>,
    pub value: Option<u8>,
    pub stop: bool,
}

impl Default for BusFilter {
    fn default() -> Self {
        Self {
            start: 0,
            end: u16::MAX,
            pc: None,
            pc_end: None,
            opcode: None,
            access: "rw".into(),
            kind: None,
            value: None,
            stop: false,
        }
    }
}

/// Capture every cycle when filters is empty. Multiple filters are ORed.
/// A matching cycle is retained once even if several filters select it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct BusConfig {
    pub capacity: usize,
    pub filters: Vec<BusFilter>,
}
impl Default for BusConfig {
    fn default() -> Self {
        Self {
            capacity: 4096,
            filters: vec![],
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct BusEvent {
    pub id: u64,
    pub cycle: u64,
    pub pc: u16,
    pub opcode: u8,
    pub addr: u16,
    pub value: u8,
    pub access: &'static str,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dmc_overlap: Option<DmcOverlap>,
    /// PRG output on an explicit AND-conflict board before the write
    /// changes mappings. Mapper input is value & prg_drive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prg_drive: Option<u8>,
}

struct Rule {
    start: u16,
    end: u16,
    pc: u16,
    last: u16,
    opcode: Option<u8>,
    write: Option<bool>,
    kind: Option<TransferKind>,
    value: Option<u8>,
    stop: bool,
}

impl BusFilter {
    pub fn validate(&self) -> Result<(), String> {
        Rule::compile(self).map(|_| ())
    }

    /// Match a captured event with the same logic as a live recorder.
    /// Invalid configurations never match.
    pub fn accepts(&self, event: &BusEvent) -> bool {
        let Some(&(_, kind)) = KINDS.iter().find(|entry| entry.0 == event.kind) else {
            return false;
        };
        let write = is_write(kind);
        if event.access != if write { "w" } else { "r" } {
            return false;
        }
        Rule::compile(self).is_ok_and(|rule| {
            rule.matches(event.addr, event.pc, write, kind, event.opcode, event.value)
        })
    }
}

impl Rule {
    #[inline]
    fn matches(
        &self,
        addr: u16,
        pc: u16,
        write: bool,
        kind: TransferKind,
        opcode: u8,
        value: u8,
    ) -> bool {
        (self.start..=self.end).contains(&addr)
            && (self.pc..=self.last).contains(&pc)
            && self.write.is_none_or(|w| w == write)
            && self.kind.is_none_or(|k| k == kind)
            && self.opcode.is_none_or(|op| op == opcode)
            && self.value.is_none_or(|v| v == value)
    }

    fn compile(f: &BusFilter) -> Result<Self, String> {
        let pc = f.pc.unwrap_or(0);
        let last = f.pc_end.or(f.pc).unwrap_or(u16::MAX);
        if f.start > f.end || pc > last || (f.pc.is_none() && f.pc_end.is_some()) {
            return Err("invalid bus address or PC range".into());
        }
        let write = match f.access.as_str() {
            "r" => Some(false),
            "w" => Some(true),
            "rw" => None,
            _ => return Err("bus access must be r, w or rw".into()),
        };
        let kind = match f.kind.as_deref() {
            None => None,
            Some(name) => Some(
                KINDS
                    .iter()
                    .find(|k| k.0 == name)
                    .ok_or("unknown CPU transfer kind")?
                    .1,
            ),
        };
        if let (Some(write), Some(kind)) = (write, kind)
            && write != is_write(kind)
        {
            return Err("bus access contradicts transfer kind".into());
        }
        Ok(Self {
            start: f.start,
            end: f.end,
            pc,
            last,
            opcode: f.opcode,
            write,
            kind,
            value: f.value,
            stop: f.stop,
        })
    }
}

pub(super) struct Trace {
    config: BusConfig,
    rules: Vec<Rule>,
    rows: VecDeque<BusEvent>,
    hit: Option<BusEvent>,
    id: u64,
    dropped: u64,
    lost: u64,
}

impl Machine {
    /// Replace the recorder atomically, or disable it with None. A bad
    /// configuration leaves the existing ring and pending stop untouched.
    pub fn set_bus_trace(&mut self, config: Option<BusConfig>) -> Result<(), String> {
        let replacement = if let Some(config) = config {
            if !(1..=65536).contains(&config.capacity) || config.filters.len() > 64 {
                return Err("bus capture requires capacity 1..65536 and at most 64 filters".into());
            }
            let rules = config
                .filters
                .iter()
                .map(Rule::compile)
                .collect::<Result<_, _>>()?;
            Some(Box::new(Trace {
                rows: VecDeque::with_capacity(config.capacity),
                config,
                rules,
                hit: None,
                id: 0,
                dropped: 0,
                lost: 0,
            }))
        } else {
            None
        };
        self.bus_trace = replacement;
        self.restart_bus_trace();
        Ok(())
    }

    pub fn bus_config(&self) -> Option<&BusConfig> {
        self.bus_trace.as_ref().map(|s| &s.config)
    }

    /// Consume the first matching stop even if its ring row was evicted.
    /// Drivers poll this after each instruction, as for logical hit().
    pub fn bus_hit(&mut self) -> Option<BusEvent> {
        self.bus_trace.as_mut()?.hit.take()
    }

    /// Clear pending stops, rows and loss counters. IDs remain increasing
    /// until a configuration change starts a new recording.
    pub fn clear_bus_events(&mut self) {
        if let Some(trace) = &mut self.bus_trace {
            trace.rows.clear();
            trace.hit = None;
            trace.dropped = 0;
            trace.lost = 0;
        }
    }

    pub(super) fn restart_bus_trace(&mut self) {
        self.clear_bus_events();
        self.deck.bus_mut().transfers = self.bus_trace.as_ref().map(|_| {
            Box::new(TransferLog {
                rows: Vec::with_capacity(544),
                lost: 0,
            })
        });
    }

    /// Return the newest N records in chronological order, without JSON.
    pub fn bus_tail(&self, n: usize) -> impl DoubleEndedIterator<Item = &BusEvent> {
        self.bus_trace
            .iter()
            .flat_map(move |s| s.rows.iter().skip(s.rows.len().saturating_sub(n)))
    }

    /// At most 4096 events with id strictly greater than after.
    pub fn bus_events(&self, after: u64, limit: usize) -> Value {
        let state = self.bus_trace.as_deref();
        let rows = state.map(|s| &s.rows);
        let oldest = rows.and_then(|r| r.front()).map(|r| r.id);
        let newest = rows.and_then(|r| r.back()).map(|r| r.id);
        let skip = oldest.map_or(0, |id| after.saturating_add(1).saturating_sub(id));
        let mut events: Vec<&BusEvent> = Vec::new();
        if let Some(rows) = rows {
            events.extend(
                rows.iter()
                    .skip(skip.min(rows.len() as u64) as usize)
                    .take(limit.min(4096)),
            );
        }
        let next = events.last().map_or(after, |e| e.id);
        json!({
            "enabled":state.is_some(),"capacity":state.map_or(0,|s|s.config.capacity),
            "retained":rows.map_or(0,VecDeque::len),"oldest":oldest,"newest":newest,
            "dropped":state.map_or(0,|s|s.dropped),"lost":state.map_or(0,|s|s.lost),
            "next":next,"has_more":newest.is_some_and(|id|id>next),"events":events
        })
    }

    #[inline(never)]
    pub(super) fn collect_transfers(&mut self, pc: u16, before: u32, peeked: u8) {
        let Some(state) = &mut self.bus_trace else {
            return;
        };
        let Some(log) = &mut self.deck.bus_mut().transfers else {
            return;
        };
        state.lost += u64::from(std::mem::take(&mut log.lost));
        let opcode = log
            .rows
            .iter()
            .find(|t| t.kind == TransferKind::Opcode)
            .map_or(peeked, |t| t.value);
        for t in log.rows.drain(..) {
            let write = is_write(t.kind);
            let mut keep = state.rules.is_empty();
            let mut stop = false;
            for f in &state.rules {
                if f.matches(t.addr, pc, write, t.kind, opcode, t.value) {
                    keep = true;
                    if f.stop {
                        stop = true;
                        break;
                    }
                }
            }
            if !keep {
                continue;
            }
            state.id += 1;
            let event = BusEvent {
                id: state.id,
                cycle: self.cycles + u64::from(t.cycle.wrapping_sub(before)),
                pc,
                opcode,
                addr: t.addr,
                value: t.value,
                access: if write { "w" } else { "r" },
                kind: KINDS[t.kind as usize].0,
                dmc_overlap: t.dmc_overlap,
                prg_drive: t.prg_drive,
            };
            if state.rows.len() == state.config.capacity {
                state.rows.pop_front();
                state.dropped += 1;
            }
            state.rows.push_back(event);
            if stop && state.hit.is_none() {
                state.hit = Some(event);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kind_lookup_and_cycle_rollover() {
        for (n, (_, kind)) in KINDS.iter().enumerate() {
            assert_eq!(n, *kind as usize);
        }
        let mut bytes = vec![0; 16 + 16384];
        bytes[..6].copy_from_slice(b"NES\x1a\x01\x00");
        bytes[16..19].copy_from_slice(&[0x4c, 0, 0x80]);
        bytes[16 + 0x3ffd] = 0x80;
        let mut m = Machine::new(&bytes).unwrap();
        m.set_bus_trace(Some(BusConfig::default())).unwrap();
        // Position both counters just before the core rolls over.
        m.deck.bus_mut().cpu.cycle = u32::MAX - 1;
        m.cycles = u64::from(u32::MAX) - 1;
        m.step().unwrap();
        let max = u64::from(u32::MAX);
        assert_eq!(
            m.bus_tail(3).map(|e| e.cycle).collect::<Vec<_>>(),
            [max, max + 1, max + 2]
        );
    }
}
