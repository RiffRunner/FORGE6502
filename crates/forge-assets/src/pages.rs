//! A logical 1 KiB graphics page lives wholly in one switchable PRG bank.
//! The three parallel directory columns are always visible in the penultimate
//! bank. Decoder kind and PRG selection share one byte, never a CHR register.
use super::*;
use std::fmt::Write as _;

const PAGE: usize = 1024;
const BANK: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Codec {
    Raw,
    Run,
    Rows,
}
impl Codec {
    fn name(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Run => "rle1",
            Self::Rows => "rows",
        }
    }
    fn bits(self) -> u8 {
        match self {
            Self::Raw => 0,
            Self::Run => 64,
            Self::Rows => 128,
        }
    }
}

// The first bit in each mask corresponds to the first row. A set bit reuses
// the previous row in the same bitplane, initially zero. There is no state
// from another page, tile or plane.
fn pack_rows(page: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(page.len());
    for plane in page.as_chunks::<8>().0 {
        let start = bytes.len();
        bytes.push(0);
        let mut last = 0;
        for (row, &b) in plane.iter().enumerate() {
            if b == last {
                bytes[start] |= 0x80 >> row;
            } else {
                bytes.push(b);
                last = b;
            }
        }
    }
    bytes
}

fn unpack_rows(data: &[u8]) -> Result<Vec<u8>> {
    let mut src = data.iter().copied();
    let mut result = Vec::with_capacity(PAGE);
    for _ in 0..PAGE / 8 {
        let bits = src.next().ok_or("incomplete row mask")?;
        let mut last = 0;
        for bit in (0..8).rev() {
            if bits & (1 << bit) == 0 {
                last = src.next().ok_or("missing row byte")?;
            }
            result.push(last);
        }
    }
    if src.next().is_some() {
        return Err("extra bytes after final tile".into());
    }
    Ok(result)
}

struct Record {
    encoded: Vec<u8>,
    codec: Codec,
    bank: u8,
    offset: usize,
}

impl Record {
    fn make(page: &[u8]) -> Self {
        let run = rle::pack(page);
        let rows = pack_rows(page);
        let (codec, encoded) = if page.len() <= run.len().min(rows.len()) {
            (Codec::Raw, page.to_vec())
        } else if run.len() <= rows.len() {
            (Codec::Run, run)
        } else {
            (Codec::Rows, rows)
        };
        Self {
            codec,
            encoded,
            bank: 0,
            offset: 0,
        }
    }
    fn decode(&self, image: &[u8]) -> Result<Vec<u8>> {
        let bytes = image
            .get(self.offset..self.offset + self.encoded.len())
            .ok_or("record exceeds bank")?;
        match self.codec {
            Codec::Run => rle::unpack(bytes, PAGE),
            Codec::Rows => unpack_rows(bytes),
            Codec::Raw => Ok(bytes.to_vec()),
        }
    }
}

fn put_banks(records: &mut [Record], first: u8, count: usize) -> Result<Vec<Vec<u8>>> {
    // Best fit, large records first. Source order and physical bank number
    // break ties. No runtime copying between bank windows.
    let mut order: Vec<_> = (0..records.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(records[i].encoded.len()), i));
    let mut banks: Vec<Vec<u8>> = vec![];
    for index in order {
        let item = &mut records[index];
        let size = item.encoded.len();
        let which = banks
            .iter()
            .enumerate()
            .filter(|(_, b)| b.len() + size <= BANK)
            .min_by_key(|(i, b)| (BANK - b.len() - size, *i))
            .map_or(banks.len(), |(i, _)| i);
        if which == banks.len() {
            if which == count {
                return Err(format!(
                    "page packing exceeds {count} switchable 8 KiB PRG banks at bank {first}. Reserve more banks, reduce graphics, or simplify tile patterns. The two fixed banks stay available for code and the directory."
                ));
            }
            banks.push(Vec::with_capacity(BANK));
        }
        item.offset = banks[which].len();
        item.bank = which as u8 + first;
        banks[which].extend_from_slice(&item.encoded);
    }
    Ok(banks)
}

fn accessor(name: &str, pages: usize) -> String {
    let mut ax = format!(
        "
// Needs std/nes.ax, std/mmc3.ax and std/mmc3_pages.ax.
const {name}_page_count: u16 = {pages}
@only(foreground)
fn {name}_upload({name}_page: u16, {name}_slot: u8) -> bool {{
    if {name}_page >= {name}_page_count {{ return false }}
    local {name}_i: u8 = u8({name}_page)
"
    );
    let body = |base: usize| {
        format!(
            "return mmc3_copy_page({name}_index[{base},{name}_i], {name}_index[{},{name}_i], {name}_index[{},{name}_i], {name}_slot)",
            base + pages,
            base + pages * 2
        )
    };
    if pages > 256 {
        writeln!(
            ax,
            "    if {name}_page >= 256 {{\n        {}\n    }}",
            body(256)
        )
        .unwrap();
    }
    writeln!(ax, "    {}\n}}", body(0)).unwrap();
    ax
}

pub(super) fn generate(
    data: &[u8],
    options: &Value,
    stem: &str,
    name: &str,
    files: &mut Outputs,
) -> Result<Value> {
    mmc3::keys(
        "mmc3_pages",
        options,
        &[
            "prefix",
            "mmc3_pages",
            "max_output_bytes",
            "max_packed_bytes",
        ],
    )?;
    let spec = &options["mmc3_pages"];
    mmc3::keys(
        "mmc3_pages",
        spec,
        &["first_bank", "bank_count", "path", "prg_kib"],
    )?;
    let kib = mmc3::prg(spec)?;
    let fixed = kib / 8 - 2;
    let first = number(spec, "first_bank", 0, (fixed - 1) as u32)? as u8;
    let available = (fixed - first as usize) as u32;
    let count = number(spec, "bank_count", available, available)? as usize;
    if count == 0 {
        return Err("reserve at least one switchable bank for graphics".into());
    }
    if data.is_empty() || data.len() > 512 * PAGE || !data.len().is_multiple_of(PAGE) {
        return Err("supply 1 to 512 complete 1 KiB graphics pages".into());
    }
    let base = mmc3::base(spec, stem)?;
    let mut dedup = BTreeMap::new();
    let mut logical = Vec::new();
    let mut records = vec![];
    for page in data.as_chunks::<PAGE>().0 {
        let id = *dedup.entry(page).or_insert(records.len());
        if id == records.len() {
            records.push(Record::make(page));
        }
        logical.push(id);
    }
    let banks = put_banks(&mut records, first, count)?;
    let n = logical.len();
    let mut directory = vec![0; 3 * n];
    let mut locations = Vec::with_capacity(n);
    for (i, &id) in logical.iter().enumerate() {
        let r = &records[id];
        let addr = 0x8000 + r.offset;
        if r.decode(&banks[usize::from(r.bank - first)])? != data[i * PAGE..(i + 1) * PAGE] {
            return Err(format!("page {i} failed readback after packing"));
        }
        directory[i] = r.codec.bits() | r.bank;
        directory[n + i] = addr as u8;
        directory[2 * n + i] = (addr >> 8) as u8;
        locations.push(json!({"page":i,"record":id,"bank":r.bank,"address":addr,"codec":r.codec.name(),"bytes":r.encoded.len()}));
    }
    let packed: usize = banks.iter().map(Vec::len).sum();
    budget(options, "max_packed_bytes", packed + directory.len())?;
    let mut ax = format!(
        "// Generated MMC3 graphics pages. Data paths are relative to the main AXIOM file.\nassert target_mapper() == 4\nassert target_chr_kib() == 0\nassert target_prg_kib() == {kib}\n"
    );
    let mut layout = Vec::new();
    for (i, bank) in banks.into_iter().enumerate() {
        let slot = usize::from(first) + i;
        let file = format!("p{slot:02}.bin");
        writeln!(
            ax,
            "@bank({slot}) @at($8000) rom {name}_prg_{slot}: [u8; {}] = incbin(\"{base}.{file}\")",
            bank.len()
        )
        .unwrap();
        layout.push(json!({"bank":slot,"bytes":bank.len(),"free":BANK-bank.len()}));
        files.insert(file, bank);
    }
    writeln!(
        ax,
        "@bank({fixed}) rom {name}_index: [u8; {}] = incbin(\"{base}.index.bin\")",
        directory.len()
    )
    .unwrap();
    ax.push_str(&accessor(name, n));
    files.insert("index.bin".into(), directory);
    files.insert("pages.ax".into(), ax.into_bytes());
    let used = packed + 3 * n;
    Ok(
        json!({"kind":"mmc3_pages","mapper":4,"prg_kib":kib,"chr_rom_bytes":0,
        "chr_ram_bytes":8192,"logical_pages":n,"page_bytes":PAGE,"unique_pages":records.len(),
        "tile_count":data.len()/16,"packed_bytes":used,"stream_bytes":packed,"directory_bytes":3*n,
        "directory_bank":fixed,"prg_remaining_before_code":kib*1024-used,
        "switchable_banks_used":layout.len(),"banks":layout,"pages":locations,
        "entry":format!("{name}_upload"),"readback_pages":n}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(data: &[u8], settings: Value) -> Result<(Value, Outputs)> {
        convert("chr", data, &settings, "land", "sky")
    }

    fn noise() -> Vec<u8> {
        // Each 1 KiB page is distinct, lacks runs and has no row repeats.
        (0..512u16)
            .flat_map(|index| {
                let mut bytes: Vec<_> = (0..PAGE).map(|i| i as u8).collect();
                bytes[0..2].copy_from_slice(&index.to_le_bytes());
                bytes
            })
            .collect()
    }

    #[test]
    fn row_masks_reset_and_validate_every_plane() {
        let mut bytes = vec![0; PAGE];
        bytes[..8].copy_from_slice(&[0, 0, 5, 5, 2, 5, 5, 5]);
        bytes[8..16].fill(5);
        let mut coded = pack_rows(&bytes);
        assert_eq!(&coded[..7], &[0xd3, 5, 2, 5, 0x7f, 5, 0xff]);
        assert_eq!(unpack_rows(&coded).unwrap(), bytes);
        assert!(unpack_rows(&coded[..coded.len() - 1]).is_err());
        assert!(unpack_rows(&[0]).is_err());
        coded.push(0);
        assert!(unpack_rows(&coded).is_err());
        for mask in 0..=255u8 {
            for (i, b) in bytes.iter_mut().enumerate() {
                *b = if mask & (0x80 >> (i & 7)) == 0 {
                    (i as u8).wrapping_add(1)
                } else {
                    0
                };
            }
            assert_eq!(unpack_rows(&pack_rows(&bytes)).unwrap(), bytes);
        }
    }

    #[test]
    fn dedup_and_relocation_preserve_the_ninth_page_bit() {
        let mut source = noise();
        source.copy_within(0..PAGE, PAGE * 511);
        source[PAGE * 256..PAGE * 257].fill(0xfe);
        for i in 0..512 {
            if i % 3 == 1 {
                source[i * PAGE..(i + 1) * PAGE].fill(0xfe);
            }
        }
        // Preserve page 511 as a duplicate of logical page 0.
        source.copy_within(0..PAGE, PAGE * 511);
        let options = json!({"mmc3_pages":{"first_bank":7, "path":"tiles/night"}});
        let (report, files) = pack(&source, options.clone()).unwrap();
        assert_eq!(report["logical_pages"], 512);
        assert_eq!(report["unique_pages"], 342);
        assert_eq!(report["readback_pages"], 512);
        assert_eq!(report["tile_count"], 32768);
        let dir = &files["index.bin"];
        assert_eq!(dir.len(), 1536);
        assert_eq!(dir[0] & 63, 7);
        assert_eq!(dir[256] & 192, 64);
        assert_eq!(dir[0], dir[511]);
        assert_eq!(dir[512], dir[1023]);
        assert_eq!(dir[1024], dir[1535]);
        let ax = std::str::from_utf8(&files["pages.ax"]).unwrap();
        assert!(ax.contains("incbin(\"tiles/night/land.p07.bin\")"));
        assert!(ax.contains("sky_page >= 256"));
        assert!(ax.contains("@bank(62) rom sky_index: [u8; 1536]"));
        assert_eq!(pack(&source, options).unwrap(), (report, files));
    }

    #[test]
    fn reject_overflow_instead_of_aliasing_fixed_banks() {
        let source = noise();
        let fail = pack(&source, json!({"mmc3_pages":{}})).unwrap_err();
        assert!(fail.contains("62 switchable"), "{fail}");
        let settings = json!({"mmc3_pages":{"prg_kib":32,"first_bank":1}});
        let (r, files) = pack(&source[..BANK], settings.clone()).unwrap();
        assert_eq!(r["packed_bytes"], BANK + 8 * 3);
        assert_eq!(r["directory_bank"], 2);
        assert_eq!(&files["p01.bin"], &source[..BANK]);
        assert!(!files.contains_key("p02.bin"));
        assert!(pack(&source[..BANK + PAGE], settings).is_err());
    }

    #[test]
    fn reject_unsupported_paths_and_respect_both_budgets() {
        let bytes = vec![4; PAGE];
        let good = json!({"mmc3_pages":{},"max_packed_bytes":20});
        let (report, files) = pack(&bytes, good.clone()).unwrap();
        assert_eq!(report["packed_bytes"], 20);
        assert_eq!(files["index.bin"], [64, 0, 128]);
        for invalid in [
            json!({"mmc3_pages":{},"max_packed_bytes":19}),
            json!({"mmc3_pages":{},"max_output_bytes":20}),
            json!({"mmc3_pages":{},"streams":[]}),
            json!({"mmc3_pages":{},"compress":false}),
            json!({"mmc3_pages":{"bank_count":0}}),
            json!({"mmc3_pages":{"first_bank":62}}),
            json!({"mmc3_pages":{"first_bank":61,"bank_count":2}}),
            json!({"mmc3_pages":{"prg_kib":384}}),
            json!({"mmc3_pages":{"prg_kib":16}}),
            json!({"mmc3_pages":{"bank":3}}),
            json!({"mmc3_pages":true}),
        ] {
            assert!(pack(&bytes, invalid.clone()).is_err(), "{invalid}");
        }
        for bad in [
            "c:/rom",
            "..",
            "game//art",
            "a/./b",
            "../out",
            "\"",
            "a\\b",
            "/usr",
            "art/",
        ] {
            assert!(pack(&bytes, json!({"mmc3_pages":{"path":bad}})).is_err());
        }
        for len in [0, PAGE - 1, PAGE + 1, 513 * PAGE] {
            assert!(pack(&vec![0; len], good.clone()).is_err());
        }
        assert!(convert("png", &bytes, &good, "demo", "demo").is_err());
    }
}
