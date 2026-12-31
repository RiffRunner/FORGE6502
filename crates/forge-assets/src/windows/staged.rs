//! Split foreground lookups from a single-consumer VBlank transfer.
//! The caller grants this selector exclusive use of CHR bank registers.
//! A foreground writer sets state 2 only after writing the final data byte.
use super::*;

impl Packed {
    pub(super) fn staged(
        &self,
        ax: &mut String,
        name: &str,
        prg: usize,
        varying: &[Option<usize>; 6],
    ) -> Vec<usize> {
        let count = self.rows.len();
        let chr = self.chr.len() / PAGE;
        let sources: Vec<_> = varying
            .iter()
            .enumerate()
            .filter_map(|(slot, &from)| (from == Some(slot)).then_some(slot))
            .collect();
        let state = format!("{name}_state");
        let slots: Vec<_> = (0..6).filter(|&slot| varying[slot].is_some()).collect();
        writeln!(ax,"// Own R0..R5. Initialize with rendering and NMI off. 0=off, 1=idle, 2=ready.\nzp {state}: u8 = 0").unwrap();
        for slot in &sources {
            writeln!(ax, "zp {name}_next{slot}: u8").unwrap();
        }

        writeln!(
            ax,
            "@mask_irq @only(foreground)\nfn {name}_init() -> bool {{\n    {state} = 0"
        )
        .unwrap();
        writeln!(
            ax,
            "    if mmc3_chr_count != {chr} || mmc3_prg_count != {} {{ return false }}",
            prg / 8
        )
        .unwrap();
        for (i, first) in self.rows[0].iter().enumerate() {
            writeln!(
                ax,
                "    mmc3_selector = {i}\n    mmc3_select_port = {i}\n    mmc3_data_port = {first}"
            )
            .unwrap();
        }
        writeln!(ax,"    mmc3_selector = 6\n    mmc3_select_port = mmc3_selector\n    {state} = 1\n    return true\n}}").unwrap();

        writeln!(
            ax,
            "@only(foreground)\nfn {name}_stage({name}_view: u8) -> bool {{"
        )
        .unwrap();
        if count < 256 {
            writeln!(ax, "    if {name}_view >= {count} {{ return false }}").unwrap();
        }
        writeln!(ax, "    if {state} != 1 {{ return false }}").unwrap();
        for slot in sources {
            writeln!(ax, "    {name}_next{slot} = {name}_r{slot}[{name}_view]").unwrap();
        }
        writeln!(ax, "    {state} = 2\n    return true\n}}").unwrap();

        writeln!(
            ax,
            "@only(nmi)\nfn {name}_commit() -> bool {{\n    if {state} != 2 {{ return false }}"
        )
        .unwrap();
        for &i in &slots {
            let from = varying[i].expect("slot filtered above");
            writeln!(
                ax,
                "    mmc3_select_port = {i}\n    mmc3_data_port = {name}_next{from}"
            )
            .unwrap();
        }
        if !slots.is_empty() {
            ax.push_str("    mmc3_select_port = mmc3_selector\n");
        }
        writeln!(ax, "    {state} = 1\n    return true\n}}").unwrap();
        slots
    }
}
