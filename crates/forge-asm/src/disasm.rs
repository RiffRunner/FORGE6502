use super::*;
use std::fmt::Write;

/// Decode one instruction as reassemblable text. A partial final operand is
/// deliberately emitted as data, with a one byte step, to avoid fabricating it.
pub fn decode(bytes: &[u8], pc: u16) -> Option<(String, usize)> {
    let op = *opcode(*bytes.first()?);
    if bytes.len() < op.len as usize {
        return Some((format!(".byte ${:02X}", op.byte), 1));
    }
    let b = bytes.get(1).copied().unwrap_or(0);
    let w = u16::from_le_bytes([b, bytes.get(2).copied().unwrap_or(0)]);
    use Mode::*;
    let operand = match op.mode {
        Imp => String::new(),
        Acc => " A".into(),
        Imm => format!(" #${b:02X}"),
        Zp => format!(" ${b:02X}"),
        ZpX => format!(" ${b:02X},X"),
        ZpY => format!(" ${b:02X},Y"),
        Abs => format!(" ${w:04X}"),
        AbsX => format!(" ${w:04X},X"),
        AbsY => format!(" ${w:04X},Y"),
        Ind => format!(" (${w:04X})"),
        IndX => format!(" (${b:02X},X)"),
        IndY => format!(" (${b:02X}),Y"),
        Rel => format!(
            " ${:04X}",
            pc.wrapping_add(2).wrapping_add_signed(b as i8 as i16)
        ),
    };
    let suffix = if !op.is_official()
        && forge_isa::lookup(op.mnemonic, op.mode).is_some_and(|p| p.byte != op.byte)
    {
        format!("@${:02X}", op.byte)
    } else {
        String::new()
    };
    Some((format!("{}{suffix}{operand}", op.mnemonic), op.len as usize))
}

pub fn disassemble(mut bytes: &[u8], mut origin: u16) -> String {
    let mut out = String::new();
    while let Some((text, len)) = decode(bytes, origin) {
        let _ = write!(out, "{text:<22} ; ${origin:04X}");
        for b in &bytes[..len] {
            let _ = write!(out, " {b:02X}");
        }
        out.push('\n');
        bytes = &bytes[len..];
        origin = origin.wrapping_add(len as u16);
    }
    out
}
