//! Verify .budget only after all selected bodies have been emitted. A caller
//! may precede its callee or pull it from a static library. Call summaries
//! derive from final layout and verified bytes, never annotations in objects.
use super::*;
use std::{collections::VecDeque, ops::Range};
mod fixed;

type Entry = (usize, u16);

struct Region<'a> {
    rows: Range<usize>,
    limit: usize,
    end: &'a Source,
}

#[derive(Clone, Copy)]
struct Call<'a> {
    end: usize,
    target: Entry,
    site: &'a Source,
    far: bool,
}

struct Leaf {
    rows: Range<usize>,
    bounds: Option<CycleBounds>,
    clobbers: cycles::Clobbers,
}

struct Fixed<'a> {
    rows: Range<usize>,
    site: &'a Source,
}

#[derive(Clone, Copy)]
struct Summary {
    bounds: CycleBounds,
    clobbers: cycles::Clobbers,
    // Bytes needed in addition to the enclosing routine's return address.
    stack: u16,
}

struct Proof {
    summary: Summary,
    positions: usize,
    calls: Vec<BudgetCall>,
    farcalls: Vec<BudgetFarcall>,
}

pub(super) struct Contracts<'a> {
    pub(super) enabled: bool,
    regions: Vec<Region<'a>>,
    sites: BTreeMap<usize, Call<'a>>,
    leaves: BTreeMap<Entry, Leaf>,
    routines: BTreeMap<Entry, Fixed<'a>>,
    summaries: BTreeMap<Entry, Summary>,
    leaf_work: usize,
    budget_work: usize,
    mapper: u16,
    last: usize,
}

impl<'a> Contracts<'a> {
    pub(super) fn new(cfg: &Config, mapper: &Mapper, enabled: bool) -> Self {
        Self {
            enabled,
            regions: vec![],
            sites: BTreeMap::new(),
            leaves: BTreeMap::new(),
            routines: BTreeMap::new(),
            summaries: BTreeMap::new(),
            leaf_work: cycles::LINK_WORK,
            budget_work: cycles::LINK_WORK,
            mapper: cfg.mapper,
            last: cfg.prg_kib / mapper.prg_bank_kib.min(cfg.prg_kib) - 1,
        }
    }

    pub(super) fn close(&mut self, rows: Range<usize>, limit: usize, end: &'a Source) {
        self.regions.push(Region { rows, limit, end });
    }

    pub(super) fn call(&mut self, rows: Range<usize>, target: Entry, site: &'a Source, far: bool) {
        self.sites.insert(
            rows.start,
            Call {
                end: rows.end,
                target,
                site,
                far,
            },
        );
    }

    /// Register the first instruction of each named packing unit. A switched
    /// routine with branches requires an independent termination proof even
    /// outside contracts. Other costs are computed only when actually needed.
    pub(super) fn packed(
        &mut self,
        lines: &[Line],
        start: usize,
        src: &'a Source,
        kind: PackRegion,
        branched: bool,
    ) -> Result<(), Error> {
        let Some(first) = lines.get(start).filter(|l| l.code) else {
            return Ok(());
        };
        let key = (first.bank, first.addr);
        let rows = start..lines.len();
        if kind == PackRegion::Fixed {
            self.routines.insert(key, Fixed { rows, site: src });
            return Ok(());
        }
        let bounds = if branched {
            Some(
                cycles::analyze_mapped(
                    &lines[rows.clone()],
                    self.mapper,
                    self.last,
                    &mut self.leaf_work,
                )
                .map_err(|e| {
                    src.err(
                        "E3113",
                        format!("cannot prove return from packed switchable routine: {e}"),
                    )
                })?,
            )
        } else {
            None
        };
        if self.enabled {
            let clobbers = cycles::Clobbers::from_lines(&lines[rows.clone()]);
            self.leaves.insert(
                key,
                Leaf {
                    rows,
                    bounds,
                    clobbers,
                },
            );
        }
        Ok(())
    }

    fn measure(
        &mut self,
        lines: &[Line],
        rows: Range<usize>,
        site: &Source,
        routine: bool,
        audit: bool,
    ) -> Result<Proof, Error> {
        let body = &lines[rows.clone()];
        let mut gates = BTreeMap::new();
        let mut farcalls = vec![];
        let mut calls = vec![];
        let mut stack = 0;
        // A proof is reused only for fixed callees. Region contracts never
        // authorize calls into otherwise unrestricted code.
        let mut clobbers = if routine {
            cycles::Clobbers::from_lines(body)
        } else {
            cycles::Clobbers::default()
        };
        for (&index, call) in self.sites.range(rows.clone()) {
            let invalid = |e: &str| {
                call.site
                    .err("E3107", format!("cannot verify .budget: {e}"))
            };
            let (callee, depth, mut changed) = if call.far {
                let Some(leaf) = self.leaves.get_mut(&call.target) else {
                    return Err(invalid(
                        ".farcall must target the first instruction of a verified .pack switch or .pack switch_a routine",
                    ));
                };
                if leaf.bounds.is_none() {
                    leaf.bounds = Some(
                        cycles::analyze_mapped(
                            &lines[leaf.rows.clone()],
                            self.mapper,
                            self.last,
                            &mut self.leaf_work,
                        )
                        .map_err(|e| invalid(&e))?,
                    );
                }
                (
                    leaf.bounds.expect("measured switched routine"),
                    3,
                    leaf.clobbers,
                )
            } else {
                let Some(inner) = self.summaries.get(&call.target) else {
                    // A plain JSR remains subject to the ordinary conservative
                    // rejection. Numeric targets carry no bank provenance.
                    continue;
                };
                (inner.bounds, inner.stack + 2, inner.clobbers)
            };
            if depth > 256 {
                return Err(invalid(
                    "nested call requires more than 256 hardware stack bytes",
                ));
            }
            stack = stack.max(depth);
            // A JSR or generated gate uses fixed timing instructions. Derive
            // the cost from the bytes, including the bank save and restoration.
            let mut overhead = 0u32;
            for line in &lines[index..call.end] {
                let operand = u16::from_le_bytes([
                    line.bytes.get(1).copied().unwrap_or_default(),
                    line.bytes.get(2).copied().unwrap_or_default(),
                ]);
                let op = opcode(line.bytes[0]);
                changed.observe(op);
                let timing = op.timing(line.addr, operand, None);
                if u16::from(timing.min) != timing.worst_case() {
                    return Err(invalid("unproven timing in call"));
                }
                overhead += u32::from(timing.min);
            }
            let add = |n: u32| {
                n.checked_add(overhead)
                    .ok_or_else(|| invalid("call cycle bound exceeds u32"))
            };
            let bounds = CycleBounds {
                min: add(callee.min)?,
                max: add(callee.max)?,
            };
            let start = index - rows.start;
            let end = call.end - rows.start;
            clobbers.include(changed);
            gates.insert(
                start,
                cycles::Gate {
                    end,
                    cycles: bounds,
                    clobbers: changed,
                },
            );
            if audit {
                let from = body[start].addr;
                let (target_bank, target) = call.target;
                if call.far {
                    farcalls.push(BudgetFarcall {
                        from,
                        target_bank,
                        target,
                        gate_cycles: overhead,
                        callee,
                        bounds,
                    });
                } else {
                    calls.push(BudgetCall {
                        from,
                        target_bank,
                        target,
                        stack_bytes: depth,
                        callee,
                        bounds,
                    });
                }
            }
        }
        let work = if routine {
            fixed::verify(body, &gates, site)?;
            &mut self.leaf_work
        } else {
            &mut self.budget_work
        };
        let before = *work;
        let bounds = cycles::analyze_contract(body, self.mapper, self.last, work, &gates)
            .map_err(|e| site.err("E3107", format!("cannot verify .budget: {e}")))?;
        Ok(Proof {
            summary: Summary {
                bounds,
                stack,
                clobbers,
            },
            positions: before - *work,
            calls,
            farcalls,
        })
    }

    pub(super) fn verify(
        mut self,
        lines: &[Line],
        mut sites: VecDeque<(usize, &Source)>,
        mut audit: Option<&mut LinkAudit>,
    ) -> Result<(), Error> {
        if !self.enabled {
            return Ok(());
        }
        // Resolve the transitive graph once. Sharing a routine across callers
        // cannot duplicate its proof tree or consume unbounded host stack.
        for key in self.fixed_order()? {
            let block = &self.routines[&key];
            let site = block.site;
            let rows = block.rows.clone();
            let proof = self.measure(lines, rows.clone(), site, true, audit.is_some())?;
            self.summaries.insert(key, proof.summary);
            if let Some(log) = audit.as_deref_mut() {
                log.routines.push(RoutineAudit {
                    bank: key.0,
                    start: key.1,
                    file: site.file.clone(),
                    line: site.line,
                    column: site.column,
                    instructions: rows.len(),
                    positions: proof.positions,
                    bounds: proof.summary.bounds,
                    extra_stack_bytes: proof.summary.stack,
                    calls: proof.calls,
                    farcalls: proof.farcalls,
                });
            }
        }
        for region in std::mem::take(&mut self.regions) {
            let body = &lines[region.rows.clone()];
            let proof = self.measure(lines, region.rows, region.end, false, audit.is_some())?;
            let bounds = proof.summary.bounds;
            if bounds.max as usize > region.limit {
                return Err(region.end.err(
                    "E3107",
                    format!(
                        "conservative path bound {} exceeds .budget {}",
                        bounds.max, region.limit
                    ),
                ));
            }
            if let Some(log) = audit.as_deref_mut()
                && let Some((unit, origin)) = sites.pop_front()
            {
                log.budgets.push(BudgetAudit {
                    unit,
                    file: origin.file.clone(),
                    line: origin.line,
                    column: origin.column,
                    bank: body.first().map(|l| l.bank),
                    start: body.first().map(|l| l.addr),
                    end: body.last().map(|l| usize::from(l.addr) + l.bytes.len()),
                    instructions: body.len(),
                    limit: region.limit,
                    bounds,
                    positions: proof.positions,
                    calls: proof.calls,
                    farcalls: proof.farcalls,
                });
            }
        }
        Ok(())
    }
}
