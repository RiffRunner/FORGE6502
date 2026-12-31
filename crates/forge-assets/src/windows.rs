//! Direct MMC3 mode-0 CHR ROM. Each input view is the byte image of
//! PPU $0000..$1fff. Keep the tile numbers and all 8192 bytes intact.
mod staged;
#[cfg(test)]
mod tests;
use super::*;
use std::fmt::Write as _;

struct Selector {
    ax: String,
    directory: usize,
    // All six registers for direct updates, only changing ones when staged.
    slots: Vec<usize>,
}
const PAGE: usize = 1024;
const VIEW: usize = 8 * PAGE;
const KIND: &str = "mmc3_rom";
type Row = [usize; 6];

struct Packed {
    chr: Vec<u8>,
    rows: Vec<Row>,
    pairs: usize,
    distinct: usize,
}

impl Packed {
    fn pack(data: &[u8]) -> Result<Self> {
        let (views, rem) = data.as_chunks::<VIEW>();
        if !rem.is_empty() || !(1..=256).contains(&views.len()) {
            return Err(
                "mmc3_rom needs 1 to 256 complete 8 KiB CHR views in PPU address order".into(),
            );
        }
        // Minimal number of 1 KiB pages under fixed tile order and orientation.
        // Each different ordered pair forces one disjoint even-aligned pair.
        // Use both halves of every forced pair before allocating ANY singles.
        let mut chr = Vec::new();
        let mut rows = vec![[0; 6]; views.len()];
        let mut pairs = BTreeMap::new();
        let mut singles = BTreeMap::new();
        for (view, row) in views.iter().zip(&mut rows) {
            for (slot, pair) in view[..4 * PAGE]
                .as_chunks::<{ 2 * PAGE }>()
                .0
                .iter()
                .enumerate()
            {
                row[slot] = *pairs.entry(pair).or_insert_with(|| {
                    let first = chr.len() / PAGE;
                    chr.extend_from_slice(pair);
                    for (i, half) in pair.as_chunks::<PAGE>().0.iter().enumerate() {
                        singles.entry(half).or_insert(first + i);
                    }
                    first
                });
            }
        }
        for (view, row) in views.iter().zip(&mut rows) {
            for (i, page) in view[4 * PAGE..].as_chunks::<PAGE>().0.iter().enumerate() {
                row[i + 2] = *singles.entry(page).or_insert_with(|| {
                    let id = chr.len() / PAGE;
                    chr.extend_from_slice(page);
                    id
                });
            }
        }
        Ok(Self {
            chr,
            rows,
            pairs: pairs.len(),
            distinct: singles.len(),
        })
    }

    fn verify(&self, data: &[u8]) -> Result<()> {
        let mut decoded = [0u8; VIEW];
        for (index, row) in self.rows.iter().enumerate() {
            // Derive addresses the way the chip does, including the ignored
            // low bit in R0/R1, independently of the packer's insertion order.
            for (n, slot) in decoded.as_chunks_mut::<PAGE>().0.iter_mut().enumerate() {
                let id = if n < 4 {
                    (row[n / 2] & 0xfe) | (n & 1)
                } else {
                    row[n - 2] & 255
                };
                let src = self
                    .chr
                    .get(id * PAGE..(id + 1) * PAGE)
                    .ok_or_else(|| format!("view {index} selects missing CHR page {id}"))?;
                slot.copy_from_slice(src);
            }
            if decoded != data[index * VIEW..(index + 1) * VIEW] {
                return Err(format!("view {index} failed CHR readback"));
            }
        }
        Ok(())
    }

    fn selector(&self, base: &str, name: &str, prg: usize, context: &str) -> Selector {
        let fixed = prg / 8 - 2;
        let chr = self.chr.len() / PAGE;
        let count = self.rows.len();
        let mut ax = format!(
            "// Generated direct MMC3 CHR views. Include std/mmc3.ax first.\nassert target_mapper() == 4\nassert target_prg_kib() == {prg}\nassert target_chr_kib() == {chr}\nchr(0,0) = incbin(\"{base}.direct.chr\")\nconst {name}_view_count: u16 = {count}\n"
        );
        // Identical columns share both the ROM table and a staged byte.
        // A constant keeps its literal on the regular path. Only a staged
        // transfer may set it once at initialization.
        let mut columns = BTreeMap::new();
        let mut varying = [None; 6];
        for (slot, binding) in varying.iter_mut().enumerate() {
            let column = self.rows.iter().map(|row| row[slot]).collect::<Vec<_>>();
            if !column.iter().all(|v| *v == column[0]) {
                *binding = Some(*columns.entry(column.clone()).or_insert_with(|| {
                    let id = format!("{name}_r{slot}");
                    // Align to the smallest power of two that contains this column.
                    // It divides 256, so an in-bounds index never crosses a page.
                    let alignment = count.next_power_of_two();
                    writeln!(
                        ax,
                        "@bank({fixed}) @align({alignment}) const {id}: [u8; {count}] = ["
                    )
                    .unwrap();
                    for (i, value) in column.iter().enumerate() {
                        if i % 16 == 0 {
                            ax.push_str("    ");
                        }
                        write!(ax, "{value}").unwrap();
                        if i + 1 < count {
                            ax.push(',');
                        }
                        if i % 16 == 15 || i + 1 == count {
                            ax.push('\n');
                        }
                    }
                    ax.push_str("]\n");
                    slot
                }));
            }
        }
        let directory = columns.len() * count;
        if context == "staged" {
            let slots = self.staged(&mut ax, name, prg, &varying);
            return Selector {
                ax,
                directory,
                slots,
            };
        }
        let foreground = context == "foreground";
        if foreground {
            ax.push_str("@mask_irq\n");
        }
        writeln!(
            ax,
            "@only({context})\nfn {name}_select({name}_view: u8) -> bool {{"
        )
        .unwrap();
        if count < 256 {
            writeln!(ax, "    if {name}_view >= {count} {{ return false }}").unwrap();
        }
        writeln!(ax, "    if mmc3_chr_count != {chr} {{ return false }}").unwrap();
        for (i, binding) in varying.iter().enumerate() {
            let v = match binding {
                Some(slot) => format!("{name}_r{slot}[{name}_view]"),
                None => self.rows[0][i].to_string(),
            };
            if foreground {
                writeln!(ax, "    mmc3_selector = {i}").unwrap();
            }
            writeln!(ax, "    mmc3_select_port = {i}\n    mmc3_data_port = {v}").unwrap();
        }
        if foreground {
            ax.push_str("    mmc3_selector = 6\n");
        }
        ax.push_str("    mmc3_select_port = mmc3_selector\n    return true\n}\n");
        Selector {
            ax,
            directory,
            slots: (0..6).collect(),
        }
    }
}

pub(super) fn generate(
    data: &[u8],
    options: &Value,
    stem: &str,
    name: &str,
    files: &mut Outputs,
) -> Result<Value> {
    mmc3::keys(
        KIND,
        options,
        &["prefix", KIND, "max_output_bytes", "max_packed_bytes"],
    )?;
    let spec = &options[KIND];
    mmc3::keys(KIND, spec, &["prg_kib", "chr_kib", "path", "context"])?;
    let prg = mmc3::prg(spec)?;
    let base = mmc3::base(spec, stem)?;
    let context = text(spec, "context", "nmi")?;
    if !matches!(context, "foreground" | "nmi" | "staged") {
        return Err("mmc3_rom context must be nmi, foreground or staged".into());
    }
    let mut packed = Packed::pack(data)?;
    let pages = packed.chr.len() / PAGE;
    let capacity = number(
        spec,
        "chr_kib",
        pages.next_power_of_two().clamp(8, 256) as u32,
        256,
    )? as usize;
    if !capacity.is_power_of_two() || capacity < 8 {
        return Err("chr_kib must be 8, 16, 32, 64, 128 or 256".into());
    }
    if pages > capacity {
        return Err(format!(
            "MMC3 CHR ROM needs {pages} KiB for {} distinct 2 KiB pairs and {} additional 1 KiB pages. Capacity {capacity} KiB, over by {} KiB. Share more patterns or use mmc3_pages with CHR RAM.",
            packed.pairs,
            pages - 2 * packed.pairs,
            pages - capacity
        ));
    }
    packed.verify(data)?;
    packed.chr.resize(capacity * PAGE, 0);
    let Selector {
        ax,
        directory,
        slots,
    } = packed.selector(&base, name, prg, context);
    let used = pages * PAGE + directory;
    budget(options, "max_packed_bytes", used)?;
    files.insert("direct.chr".into(), packed.chr);
    files.insert("direct.ax".into(), ax.into_bytes());
    let mut report = json!({
        "kind":KIND, "mapper":4, "prg_kib":prg, "chr_kib":capacity, "chr_mode":0,
        "chr_rom_bytes":capacity*PAGE,"chr_ram_bytes":0,"logical_views":packed.rows.len(),
        "view_bytes":VIEW,"logical_pages":data.len()/PAGE,"unique_pages":packed.distinct,
        "pair_count":packed.pairs,"additional_pages":pages-2*packed.pairs,
        "pair_duplicate_pages":pages-packed.distinct,"physical_pages":pages,
        "padding_bytes":(capacity-pages)*PAGE,"directory_bytes":directory,
        "directory_bank":prg/8-2,"packed_bytes":used,"tile_count":data.len()/16,
        "readback_bytes":data.len(),"entry":format!("{name}_select"),"context":context,
        "selector_writes":if slots.is_empty() {0} else {2 * slots.len() + 1},"registers":packed.rows
    });
    if context == "staged" {
        report["entry"] = json!(format!("{name}_stage"));
        report["initialization"] = json!(format!("{name}_init"));
        report["commit"] = json!(format!("{name}_commit"));
        report["initialization_writes"] = json!(13);
        report["staged_zp_bytes"] = json!(1 + directory / packed.rows.len());
        report["variable_slots"] = json!(slots);
    }
    Ok(report)
}
