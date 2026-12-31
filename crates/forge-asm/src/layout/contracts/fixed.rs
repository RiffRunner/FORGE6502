//! Only budgets can request a fixed-bank routine proof. Ordinary .pack fixed
//! sections may still use arbitrary code. No machine bytes can create a gate.
use super::*;

impl<'a> Contracts<'a> {
    /// Each packed block is visited at most once. The explicit enter/leave
    /// stack avoids host recursion on long malformed chains.
    pub(super) fn fixed_order(&self) -> Result<Vec<Entry>, Error> {
        let mut pending = vec![];
        let push = |rows: Range<usize>, pending: &mut Vec<(Call<'a>, bool)>| {
            for (_, site) in self.sites.range(rows).rev() {
                if !site.far && self.routines.contains_key(&site.target) {
                    pending.push((*site, false));
                }
            }
        };
        for r in self.regions.iter().rev() {
            push(r.rows.clone(), &mut pending);
        }
        let mut active = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut order = vec![];
        while let Some((edge, leaving)) = pending.pop() {
            let key = edge.target;
            if leaving {
                active.remove(&key);
                seen.insert(key);
                order.push(key);
            } else if !seen.contains(&key) {
                if !active.insert(key) {
                    return Err(edge.site.err(
                        "E3107",
                        "cannot verify .budget: recursive calls between packed routines",
                    ));
                }
                pending.push((edge, true));
                push(self.routines[&key].rows.clone(), &mut pending);
            }
        }
        Ok(order)
    }
}

/// Fixed helpers must not damage a saved return address or mapper state. Direct
/// PPU/APU and controller stores are safe for that proof. Leave $4015 outside
/// the proven set because it can initiate DMC DMA.
fn direct_io_write(op: Opcode, operand: u16) -> bool {
    if op.stability == Stability::Sensitive
        || !matches!(op.access(), Access::Write | Access::ReadModifyWrite)
    {
        return false;
    }
    let high = match op.mode {
        Mode::Abs => operand,
        Mode::AbsX | Mode::AbsY => operand.saturating_add(255),
        _ => return false,
    };
    (operand >= 0x2000 && high <= 0x4014) || (operand >= 0x4016 && high <= 0x4017)
}

pub(super) fn verify(
    body: &[Line],
    gates: &BTreeMap<usize, cycles::Gate>,
    site: &Source,
) -> Result<(), Error> {
    if !body.last().is_some_and(|l| l.bytes == [0x60]) {
        return Err(site.err(
            "E3107",
            "cannot verify .budget: fixed callee must end with RTS",
        ));
    }
    let mut i = 0;
    while i < body.len() {
        if let Some(call) = gates.get(&i) {
            i = call.end;
            continue;
        }
        let line = &body[i];
        let op = opcode(line.bytes[0]);
        let operand = u16::from_le_bytes([
            line.bytes.get(1).copied().unwrap_or_default(),
            line.bytes.get(2).copied().unwrap_or_default(),
        ]);
        let invalid = |reason: &str| {
            Source {
                file: line.file.clone(),
                line: line.line,
                column: 1,
            }
            .err(
                "E3107",
                format!(
                    "cannot verify .budget: {} at 0x{:04X} {reason}",
                    op.mnemonic, line.addr
                ),
            )
        };
        if op.mode == Mode::Rel || op.byte == 0x4c {
            // Include even currently unreachable edges. An ordinary contract
            // may branch one past its end, but a call must actually return.
            let dest = if op.mode == Mode::Rel {
                i32::from(line.addr) + 2 + i32::from(operand as i8)
            } else {
                i32::from(operand)
            };
            if !u16::try_from(dest)
                .ok()
                .and_then(|addr| body.binary_search_by_key(&addr, |l| l.addr).ok())
                .is_some_and(|j| {
                    !gates
                        .range(..j)
                        .next_back()
                        .is_some_and(|(_, call)| j < call.end)
                })
            {
                return Err(invalid(
                    "requires a local instruction target outside any bank-call interior",
                ));
            }
        } else if op.byte == 0x20 {
            return Err(invalid(
                "requires the symbolic entry of a proven .pack fixed routine",
            ));
        } else if op.byte != 0x60
            && !farcall::preserving_instruction(op.byte)
            && !farcall::ordinary_ram_store(op.byte, operand)
            && !direct_io_write(*op, operand)
        {
            return Err(invalid(
                "does not preserve the stack and mapper of this fixed callee",
            ));
        }
        i += 1;
    }
    Ok(())
}
