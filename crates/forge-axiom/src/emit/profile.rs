//! Profile-guided layout of two-way tests. The common arm can save a JMP
//! by ending directly at the join. Only exchange two straight-line blocks,
//! retaining the condition, their instruction order and all source locations.
use super::*;

pub use forge_asm::PlacementProfile as BranchProfile;

#[derive(Clone, Debug, Serialize)]
pub struct Feedback {
    pub baseline: String,
    pub frames: u32,
    pub candidates: usize,
    pub estimated_cycles_saved: u64,
    pub changes: Vec<Decision>,
    pub mirrored_sites: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub placement_hints: Vec<forge_asm::PlacementHint>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Decision {
    span: Span,
    file_offset: usize,
    pc: u16,
    old_target: u16,
    new_target: u16,
    then_count: u64,
    else_count: u64,
    estimated_cycles_saved: u64,
}
#[derive(Clone, Debug)]
pub(super) struct Choice {
    branch: usize,
    jump: usize,
    after: usize,
    no: String,
    end: String,
    inverse: &'static str,
}
fn linear(code: &[String]) -> bool {
    code.iter().all(|l| {
        let Some(mnemonic) = l.split_ascii_whitespace().next() else {
            return false;
        };
        l.starts_with("    ")
            && !matches!(
                mnemonic,
                "bcc"
                    | "bcs"
                    | "bne"
                    | "beq"
                    | "bpl"
                    | "bmi"
                    | "bvc"
                    | "bvs"
                    | "jmp"
                    | "jsr"
                    | "rti"
                    | "rts"
                    | "brk"
                    | "jam"
                    | "kil"
            )
    })
}
impl Gen<'_> {
    fn plain_expr(&self, v: &Value) -> bool {
        match &v.node {
            Node::Imm(_) | Node::Address(_) => true,
            Node::Read(_, None) => self.ordinary(v),
            Node::Binary(_, l, r) | Node::Pair(l, r) => self.plain_expr(l) && self.plain_expr(r),
            Node::Convert(_, val) => self.plain_expr(val),
            _ => false,
        }
    }
    pub(super) fn plain_store(&self, a: &Action) -> bool {
        matches!(&a.effect,Effect::Write(n,None,v)
            if self.ir.symbols[n].ordinary()
            && self.plain_expr(v))
    }
    pub(super) fn record_choice(
        &mut self,
        start: usize,
        left: usize,
        jump: usize,
        after: usize,
        no: String,
        end: String,
    ) {
        if start >= left || left >= jump || jump + 2 >= after {
            return;
        }
        let branch = left - 1;
        let Some((op, target)) = self.out[branch].trim().split_once(' ') else {
            return;
        };
        if !matches!(
            op,
            "bcc" | "bcs" | "bne" | "beq" | "bpl" | "bmi" | "bvc" | "bvs"
        ) || target != no
            || !linear(&self.out[start..branch])
            || !linear(&self.out[left..jump])
            || !linear(&self.out[jump + 2..after])
        {
            return;
        }
        self.choices.push(Choice {
            branch,
            jump,
            after,
            no,
            end,
            inverse: inverse(op),
        });
    }
}
impl Choice {
    fn swap<T: Clone>(&self, list: &mut [T]) {
        let left = self.branch + 1;
        let right = self.jump + 2;
        let new = [
            &list[right..self.after],
            &list[self.jump..right],
            &list[left..self.jump],
        ]
        .concat();
        list[left..self.after].clone_from_slice(&new);
    }
}
impl Output {
    /// Call on the output and linked image from the same compilation. The
    /// driver checks the ROM stamp first. The profile is never an axiom
    /// for deleting instructions, changing values or removing bounds checks.
    pub fn guide(
        &mut self,
        img: &forge_asm::Image,
        data: BranchProfile,
    ) -> std::result::Result<(), String> {
        if self.feedback.is_some() {
            return Err("E0210 branch feedback already applied".into());
        }
        let input = data
            .feedback(img, &self.ir.config)
            .map_err(|e| format!("E0210 {}", e.message))?;
        let cpu_window = self
            .ir
            .config
            .validate()
            .map_err(|e| format!("E0210 {e}"))?
            .prg_bank_kib
            .min(self.ir.config.prg_kib)
            * 1024;
        let mut edges = BTreeMap::new();
        let mut joins = BTreeMap::new();
        for l in img.listing.iter().filter(|l| l.code) {
            if l.bytes[0] == 0x4c && l.bytes.len() == 3 {
                joins.insert(
                    (l.bank, l.addr),
                    u16::from_le_bytes([l.bytes[1], l.bytes[2]]),
                );
            }
        }
        for counts in &input.branches {
            let old = edges.insert((counts.bank, counts.address), Some(counts));
            if old.is_some() {
                edges.insert((counts.bank, counts.address), None);
            }
        }
        let mut report = Feedback {
            baseline: data.rom_crc32,
            frames: input.frames,
            candidates: self.choices.len(),
            estimated_cycles_saved: 0,
            changes: vec![],
            mirrored_sites: input.mirrored_sites,
            placement_hints: input.placement_hints,
        };
        let mut asm = self.assembly.lines().map(str::to_owned).collect::<Vec<_>>();
        if asm.len() != self.lines.len() {
            return Err("E0210 inconsistent code positions".into());
        }
        for choice in &self.choices {
            let (Some(&no), Some(&end), Some(&bank)) = (
                img.symbols.get(&choice.no),
                img.symbols.get(&choice.end),
                img.symbol_banks.get(&choice.no),
            ) else {
                continue;
            };
            if img.symbol_banks.get(&choice.end) != Some(&bank)
                || no < 3
                || end <= no
                || joins.get(&(bank, no - 3)) != Some(&end)
            {
                continue;
            }
            let Some(Some(c)) = edges.get(&(bank, no)) else {
                continue;
            };
            // Exchanging arms changes which path takes the absolute JMP.
            // An alternate-window fallthrough can continue at a different
            // logical address or bank. Keep such samples for placement
            // advice, without using them to change control flow.
            if c.pc != c.observed_pc
                || usize::from(c.pc) / cpu_window != usize::from(end) / cpu_window
            {
                continue;
            }
            if !asm[choice.branch]
                .trim()
                .split_ascii_whitespace()
                .next()
                .is_some_and(|mn| mn.eq_ignore_ascii_case(forge_asm::opcode(c.opcode).mnemonic))
            {
                continue;
            }
            let Some(fall) = c.pc.checked_add(2) else {
                continue;
            };
            let delta = end - no;
            if no - 3 <= fall || delta > 124 || no - fall > 127 {
                continue;
            }
            let new_target = fall + delta + 3;
            let taken_cost = |target: u16| 3 + u64::from((fall ^ target) & 0xff00 != 0);
            let before = c.taken * taken_cost(no) + c.not_taken * 5;
            let after = c.not_taken * taken_cost(new_target) + c.taken * 5;
            if before <= after {
                continue;
            }
            let saved = before - after;
            report.estimated_cycles_saved += saved;
            report.changes.push(Decision {
                span: self.lines[choice.branch],
                file_offset: c.file_offset,
                pc: c.pc,
                old_target: no,
                new_target,
                then_count: c.not_taken,
                else_count: c.taken,
                estimated_cycles_saved: saved,
            });
            asm[choice.branch] = format!("    {} {}", choice.inverse, choice.no);
            choice.swap(&mut asm);
            choice.swap(&mut self.lines);
        }
        self.assembly = asm.join("\n") + "\n";
        self.feedback = Some(report);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value as Json, json};

    fn fixture(size: usize) -> (Output, forge_asm::Image, Json) {
        let src = include_str!("../../../../examples/constraints/branch.ax")
            .replace("mapper = nrom", &format!("mapper = nrom prg = {size}KiB"));
        let out = crate::compile(&src, &crate::Options::default()).unwrap();
        let cfg = &out.ir.config;
        let unit = forge_asm::assemble_generated("sample.ax", &out.assembly, cfg).unwrap();
        let image = forge_asm::link_executable(&[unit], cfg).unwrap();
        let dest = image.symbols[&out.choices[0].no];
        let branch = image
            .listing
            .iter()
            .find(|s| {
                s.code
                    && s.bytes[0] == 0xf0
                    && s.addr
                        .wrapping_add(2)
                        .wrapping_add_signed(i16::from(s.bytes[1] as i8))
                        == dest
            })
            .unwrap();
        let mut crc = !0u32;
        for &b in &image.rom {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
            }
        }
        let data = json!({
            "schema":"forge.branches.v1", "rom_crc32": format!("{:08x}",!crc),
            "frames":2, "observed":256, "omitted":0,
            "branches":[{"file_offset":branch.offset,"offset":branch.offset-16,
                "pc":branch.addr, "address":dest, "opcode":0xf0, "taken":16,"not_taken":240}]
        });
        (out, image, data)
    }

    fn shifted(mut data: Json, n: u64) -> BranchProfile {
        let branch = &mut data["branches"][0];
        for key in ["pc", "address"] {
            branch[key] = json!(branch[key].as_u64().unwrap() ^ n);
        }
        serde_json::from_value(data).unwrap()
    }

    #[test]
    fn malformed_observations_leave_the_compilation_untouched() {
        let (mut out, image, data) = fixture(32);
        let before = out.assembly.clone();
        let mut stale = data.clone();
        stale["rom_crc32"] = json!("ffffffff");
        for wrong in [
            shifted(stale, 0),
            shifted(data.clone(), 0x4000),
            shifted(data.clone(), 0x100),
        ] {
            let error = out.guide(&image, wrong).unwrap_err();
            assert!(error.starts_with("E0210"));
            assert_eq!(out.assembly, before);
            assert!(out.feedback.is_none());
        }
        let valid = shifted(data, 0);
        out.guide(&image, valid.clone()).unwrap();
        let result = out.feedback.as_ref().unwrap();
        assert_eq!(result.mirrored_sites, 0);
        assert_eq!(result.changes.len(), 1);
        assert_eq!(result.estimated_cycles_saved, 448);
        assert_ne!(out.assembly, before);
        assert!(out.guide(&image, valid).is_err());
    }

    #[test]
    fn mirrored_branch_data_does_not_exchange_absolute_jumps_between_windows() {
        let (mut out, image, data) = fixture(16);
        let before = out.assembly.clone();
        out.guide(&image, shifted(data, 0x4000)).unwrap();
        let result = out.feedback.as_ref().unwrap();
        assert_eq!(result.mirrored_sites, 1);
        assert_eq!(result.candidates, 1);
        assert!(result.changes.is_empty());
        assert_eq!(result.estimated_cycles_saved, 0);
        assert_eq!(out.assembly, before);
    }
}
