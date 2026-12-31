//! Recognize a short, fixed-period PPUSTATUS wait in linked code. On Dendy
//! the CPU/PPU phase repeats exactly each frame. A read that suppresses the
//! VBlank flag may therefore prevent progress on every subsequent frame.
use super::*;

const FRAME: u32 = 341 * 312 / 3;
const LIMIT: usize = 32;

struct Wait {
    cycles: u32,
    last: usize,
}

fn wait(start: usize, code: &[&Line], next: &[[Option<usize>; 2]]) -> Option<Wait> {
    let port = code[start];
    // Each tracked flag has the value D7, !D7 or unknown. A BIT tests D7
    // through N only. In particular its Z result also depends on A.
    let src = match port.bytes[0] {
        0xad => 'a',
        0xae => 'x',
        0xac => 'y',
        0x2c => 'b',
        _ => return None,
    };
    let addr = u16::from_le_bytes([port.bytes[1], port.bytes[2]]);
    if !(0x2000..0x4000).contains(&addr) || addr & 7 != 2 {
        return None;
    }
    let mut cycles = u32::from(opcode(port.bytes[0]).cycles);
    let mut i = next[start][0]?;
    let mut n = Some(true);
    let mut z = None;
    let mut c = None;
    let mut masked = false;
    let mut tested = false;
    let mut path = [start; LIMIT];
    let mut exit = None;
    for j in 1..LIMIT {
        path[j] = i;
        let here = code[i];
        let op = opcode(here.bytes[0]);
        cycles += u32::from(op.cycles);
        let mut edge = 0;
        match here.bytes[0] {
            0xea | 0x4c => {} // NOP, JMP abs
            0x29 if !tested && src == 'a' && here.bytes[1] == 0x80 => {
                masked = true;
                n = Some(true);
                z = Some(false);
            }
            0xc9 | 0xe0 | 0xc0
                if !tested
                    && matches!(
                        (here.bytes[0], src),
                        (0xc9, 'a') | (0xe0, 'x') | (0xc0, 'y')
                    ) =>
            {
                // CMP #$80 flips N and sets C iff the high bit was set.
                // CMP #0 leaves N alone. Only trust Z with the low bits masked.
                let high = match here.bytes[1] {
                    0 => false,
                    0x80 => true,
                    _ => return None,
                };
                n = Some(!high);
                c = high.then_some(true);
                z = masked.then_some(high);
            }
            0x0a if !tested && src == 'a' => {
                c = Some(true);
                n = None;
                z = None;
                // A now contains unrelated bits. Only allow a carry test.
                let branch = code[next[i][0]?].bytes[0];
                if !matches!(branch, 0x90 | 0xb0) {
                    return None;
                }
            }
            _ if op.mode == Mode::Rel && !tested => {
                let takes_when_set = match op.mnemonic {
                    "BMI" => n?,
                    "BPL" => !n?,
                    "BCS" => c?,
                    "BCC" => !c?,
                    "BEQ" => z?,
                    "BNE" => !z?,
                    _ => return None,
                };
                tested = true;
                // Follow D7 = 0. The alternate edge must escape this path.
                edge = usize::from(!takes_when_set);
                exit = next[i][1 - edge];
                if edge == 1 {
                    let pc = here.addr.wrapping_add(2);
                    let target = pc.wrapping_add_signed(here.bytes[1] as i8 as i16);
                    cycles += 1 + u32::from(pc >> 8 != target >> 8);
                }
            }
            _ => return None,
        }
        let dest = next[i][edge]?;
        if dest == start {
            if !tested
                || !FRAME.is_multiple_of(cycles)
                || exit.is_some_and(|e| path[..=j].contains(&e))
            {
                return None;
            }
            return Some(Wait { cycles, last: i });
        }
        i = dest;
    }
    None
}

pub(super) fn inspect(code: &[&Line], next: &[[Option<usize>; 2]], out: &mut Vec<Value>) {
    for (i, l) in code.iter().enumerate() {
        let Some(Wait { cycles, last }) = wait(i, code, next) else {
            continue;
        };
        let related = code[last];
        let address = u16::from_le_bytes([l.bytes[1], l.bytes[2]]);
        out.push(json!({
            "code":"W1027", "certainty":"potential", "bank":l.bank, "pc":l.addr,
            "file":l.file, "line":l.line, "address":address, "region":"dendy",
            "loop_cycles":cycles, "frame_cycles":FRAME, "polls_per_frame":FRAME / cycles,
            "message":format!("This {cycles}-cycle PPUSTATUS loop can suppress VBlank every Dendy frame. Use a wait whose period does not divide {FRAME} cycles and retest startup phases."),
            "related":{"file":related.file, "line":related.line, "pc":related.addr, "bank":related.bank}
        }));
    }
}
