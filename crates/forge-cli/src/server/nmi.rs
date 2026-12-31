//! Inspect an observed interrupt without advancing the live machine.
use super::*;
use crate::{
    navigation::Site,
    retired::{Service, Timing},
};

const SERVICES: usize = 4096;

#[derive(Default)]
struct Charge {
    instructions: u64,
    cycles: u64,
    dma: u64,
}

impl Probe {
    fn service_json(&self, row: &Service, index: usize) -> Value {
        json!({"index":index,"frame":row.frame,"pc":row.site.pc,"location":self.mapped_row(row.site),
            "start":row.start,"entry":row.start+7,"exit":row.start+row.cycles,
            "entry_instruction":row.entry_at,"exit_instruction":row.exit_at,
            "cycles":row.cycles,"exclusive_cycles":row.exclusive,"depth":row.depth,
            "oam_dma_cycles":row.dma,"oam_dmc_reads":row.reads,"end_scanline":row.line,"end_dot":row.dot,
            "overrun":row.late,"brk_hijacked":row.hijack})
    }

    pub(super) fn nmi_request(&mut self, method: &str, v: &Value) -> R<Value> {
        let budget = count(v, "budget", 1_000_000, 100_000_000)? as u64;
        let index = count(v, "index", 0, SERVICES - 1)?;
        let offset = count(v, "offset", 0, 65536)?;
        let limit = count(v, "limit", 32, 2048)?;
        let window = self.replay_window(budget);
        let now = self.m.instructions();
        let mut timing = Timing::for_replay(SERVICES);
        if window.start < now {
            let mut m = self.past_machine(window.start, budget)?;
            while m.instructions() < now {
                let before = m.cpu();
                let rti = timing.in_nmi() && m.peek(before.pc) == 0x40;
                m.step()?;
                if timing.in_nmi() || m.interrupt().is_some() {
                    // Address attribution for the retired instruction is disabled
                    // on this pass. Entry mapping is captured after vector fetch.
                    timing.count(
                        &m,
                        before,
                        Site {
                            pc: before.pc,
                            offset: None,
                        },
                        rti,
                    )?;
                }
            }
            self.check_replay(&m)?;
        }
        let services = timing.services.iter().rev().enumerate();
        if method == "nmi_history" {
            let items = services
                .skip(offset)
                .take(limit)
                .map(|(i, row)| self.service_json(row, i))
                .collect::<Vec<_>>();
            return Ok(
                json!({"offset":offset,"items":items,"total":timing.services.len(),"matched":timing.completed,
                "peak":timing.max_nmi,"open":timing.in_nmi(),"first_instruction":window.start,
                "end_instruction":now,"boundary":window.boundary}),
            );
        }
        let (_, row) = services.into_iter().nth(index).ok_or_else(|| {
            format!(
                "no completed NMI at index {index} in retained execution ({})",
                window.boundary
            )
        })?;
        let service = self.service_json(row, index);
        if method == "reverse_nmi" {
            self.rewind_to(row.entry_at, true, budget)?;
            let mut status = self.status();
            status["service"] = service;
            return Ok(status);
        }
        let mut out = self.nmi_costs(v, row, budget, offset, limit)?;
        out["service"] = service;
        Ok(out)
    }

    fn nmi_costs(
        &self,
        v: &Value,
        svc: &Service,
        budget: u64,
        offset: usize,
        limit: usize,
    ) -> R<Value> {
        let detailed = match v.get("group") {
            None => false,
            Some(q) if q == "line" => false,
            Some(q) if q == "instruction" => true,
            _ => return Err("group must be line or instruction".into()),
        };
        let without_oam = match v.get("sort") {
            None => false,
            Some(x) if x == "cycles" => false,
            Some(x) if x == "without_oam" => true,
            _ => return Err("sort must be cycles or without_oam".into()),
        };
        let mut m = self.past_machine(svc.entry_at, budget)?;
        if m.cpu().cycles != svc.start + 7 || Site::here(&m) != svc.site {
            return Err("interrupt entry replay diverged".into());
        }
        let mut charges = BTreeMap::<(Option<(&str, u64)>, Option<Site>), Charge>::new();
        let mut vector_cycles = 7;
        let mut dma = 0;
        let mut opcode_cycles = 0;
        while m.instructions() < svc.exit_at {
            let site = Site::here(&m);
            let key = (self.mapped_line(site), detailed.then_some(site));
            let start = m.cpu().cycles;
            m.step()?;
            let retired = m.step_timing();
            let elapsed = retired.end - start;
            if retired.oam_dma_cycles > elapsed {
                return Err("OAM stall exceeded the observed instruction interval".into());
            }
            if charges.len() >= 65536 && !charges.contains_key(&key) {
                return Err("NMI attribution exceeds 65536 groups".into());
            }
            let charge = charges.entry(key).or_default();
            charge.instructions += 1;
            charge.cycles += elapsed;
            charge.dma += retired.oam_dma_cycles;
            opcode_cycles += elapsed;
            dma += retired.oam_dma_cycles;
            // A new vector immediately after our RTI belongs to the next service.
            if m.instructions() != svc.exit_at {
                vector_cycles += m.cpu().cycles - retired.end;
            }
        }
        if vector_cycles + opcode_cycles != svc.cycles
            || m.step_timing().end != svc.start + svc.cycles
        {
            return Err("interrupt replay did not match the observed duration".into());
        }
        let mut ordered = charges.into_iter().collect::<Vec<_>>();
        ordered.sort_by_key(|(_, q)| {
            std::cmp::Reverse(if without_oam {
                q.cycles - q.dma
            } else {
                q.cycles
            })
        });
        let total = ordered.len();
        let items=ordered.into_iter().skip(offset).take(limit).map(|((pos,site),cost)|{
            let mut data=json!({"file":pos.map(|p|p.0),"line":pos.map(|p|p.1),"instructions":cost.instructions,
                "cycles":cost.cycles,"without_oam":cost.cycles-cost.dma,"oam_dma_cycles":cost.dma});
            if let Some(site)=site{
                data["location"]=json!(self.mapped_row(site));
                data["pc"]=json!(site.pc);
                data["prg_offset"]=json!(site.offset);
                data["opcode"]=json!(site.offset.and_then(|n|self.game.rom.get(n+16)));
            }
            data
        }).collect::<Vec<_>>();
        Ok(json!({"offset":offset,"total":total,"items":items,
            "group":if detailed{"instruction"}else{"line"},
            "vector_cycles":vector_cycles,"instruction_cycles":opcode_cycles,
            "without_oam":opcode_cycles-dma,"oam_dma_cycles":dma,"instructions":svc.exit_at-svc.entry_at}))
    }
}
