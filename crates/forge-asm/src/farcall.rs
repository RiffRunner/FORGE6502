//! Inline far-call sequences. A caller-owned zero-page byte shadows each
//! active bank. The shadow must be initialized by the same code that selects
//! the initial mapping. Interrupt handlers must not race mapper operations.
use super::{Kind, Mode, Node, opcode};
use forge_isa::{Access, Stability};
use std::collections::BTreeSet;

pub(crate) fn preserving_instruction(byte: u8) -> bool {
    let op = opcode(byte);
    match op.access() {
        Access::Read | Access::None => !matches!(op.mnemonic, "TXS" | "LAS"),
        Access::Write | Access::ReadModifyWrite => {
            matches!(op.mode, Mode::Zp | Mode::ZpX | Mode::ZpY)
        }
        _ => false,
    }
}

/// A final absolute address can prove a write cannot reach the stack,
/// mapper or their mirrors. Indexed forms have to pass for every index.
/// Store-high opcodes can change the high byte or the stack pointer.
pub(crate) fn ordinary_ram_store(byte: u8, base: u16) -> bool {
    let op = opcode(byte);
    if op.stability == Stability::Sensitive
        || !matches!(op.access(), Access::Write | Access::ReadModifyWrite)
    {
        return false;
    }
    let last = match op.mode {
        Mode::Abs => base,
        Mode::AbsX | Mode::AbsY => base.saturating_add(255),
        _ => return false,
    };
    last < 0x100 || (base >= 0x0200 && last < 0x0800)
}

/// A short MMC3 call may skip the second selector write only for a proven
/// straight-line leaf returning via RTS. Absolute or indirect writes, stack
/// changes, embedded data and control flow all defeat the proof.
pub(crate) fn preserving_leaves<'a>(nodes: &[&'a Node]) -> BTreeSet<&'a str> {
    let mut leaves = BTreeSet::new();
    let mut safe = false;
    for node in nodes.iter().rev() {
        match &node.kind {
            Kind::Label(name) => {
                if safe {
                    leaves.insert(name.as_str());
                }
            }
            Kind::Equ(..) | Kind::Assert(..) | Kind::Budget(..) | Kind::EndBudget => {}
            Kind::Instruction { byte, .. } => {
                let op = opcode(*byte);
                if op.mnemonic == "RTS" {
                    safe = true;
                    continue;
                }
                safe &= preserving_instruction(*byte);
            }
            _ => safe = false,
        }
    }
    leaves
}

pub(crate) fn size(mapper: u16, preserves_selector: bool) -> Result<usize, String> {
    match mapper {
        1 => Ok(51),
        2 | 21 => Ok(19),
        4 | 12 => Ok(if preserves_selector { 24 } else { 29 }),
        _ => Err("unsupported mapper in .farcall".into()),
    }
}

/// UxROM stores target a shared $ff ROM byte in the fixed bank.
pub(crate) fn emit(
    mapper: u16,
    target: u16,
    bank: u8,
    shadow: u8,
    mode: u8,
    ux_safe: u16,
    preserves_selector: bool,
) -> Result<Vec<u8>, String> {
    if !matches!((mapper, mode), (1 | 2 | 21, 0) | (4 | 12, 0 | 128)) {
        return Err("invalid far-call mapper or mode".into());
    }
    if !(0x8000..0xc000).contains(&target) {
        return Err(".farcall target must be in the switchable $8000..$BFFF window".into());
    }
    let count = size(mapper, preserves_selector)?;
    let [lo, hi] = target.to_le_bytes();
    let selector = mode | if target >= 0xa000 { 7 } else { 6 };
    let mut code = vec![0xa5, shadow, 0x48];
    let select = |code: &mut Vec<u8>| {
        if matches!(mapper, 4 | 12) {
            code.extend([0xa9, selector, 0x8d, 0x00, 0x80])
        }
    };
    let switch = |code: &mut Vec<u8>| {
        code.extend([0x85, shadow]);
        match mapper {
            1 => {
                for i in 0..5 {
                    code.extend([0x8d, 0, 0xe0]);
                    if i < 4 {
                        code.push(0x4a)
                    }
                }
            }
            2 => {
                code.push(0x8d);
                code.extend(ux_safe.to_le_bytes())
            }
            4 | 12 => code.extend([0x8d, 1, 0x80]),
            // VRC4a has separate direct PRG latches. Restore the same
            // latch that was selected for the target's CPU window.
            21 => code.extend([0x8d, 0, if target >= 0xa000 { 0xa0 } else { 0x80 }]),
            _ => unreachable!("mapper validated above"),
        }
    };
    select(&mut code);
    code.extend([0xa9, bank]);
    switch(&mut code);
    code.extend([0x20, lo, hi]);
    if !preserves_selector {
        select(&mut code)
    }
    code.push(0x68);
    switch(&mut code);
    debug_assert_eq!(code.len(), count);
    Ok(code)
}
