//! Battery payloads for NES 2.0's separate nonvolatile memory declarations.
//! Legacy boards retain the core's save area and mapper-specific extensions.
use crate::Machine;
use tetanes_core::{
    cart::NesHeader,
    memory::{Memory, Src},
};

/// Two NES 2.0 high nibbles, each at most 64 << 14 bytes.
pub const MAX_SRAM_BYTES: usize = 2 * 1024 * 1024;

pub(super) struct NvRam {
    pub(super) prg: usize,
    pub(super) chr: usize,
    // Noncontiguous PRG and CHR need staging only on export of a dual save.
    staged: Vec<u8>,
}

fn bytes(shift: u8) -> Result<usize, String> {
    match shift >> 4 {
        0 => Ok(0),
        n @ 1..=14 => Ok(64 << n),
        _ => Err("reserved NES 2.0 NVRAM size".into()),
    }
}

impl NvRam {
    pub(super) fn from_header(header: &NesHeader, mem: &Memory) -> Result<Option<Self>, String> {
        // NesHeader decodes the shift bytes only for NES 2.0. Flash,
        // internal batteries and ambiguous MMC6 declarations retain legacy layouts.
        if !matches!(header.mapper_num, 0 | 1 | 2 | 3 | 4 | 7)
            || (header.mapper_num == 4
                && header.submapper_num == 1
                && mem.region_ref(Src::PrgRam).len() != 1024)
        {
            return Ok(None);
        }
        let prg = bytes(header.prg_ram_shift)?;
        let chr = bytes(header.chr_ram_shift)?;
        if prg + chr == 0 {
            return Ok(None);
        }
        if !mem.battery_backed() {
            return Err("NES 2.0 NVRAM requires the battery flag in byte 6".into());
        }
        if chr != 0 && header.chr_rom_banks != 0 {
            return Err("this board cannot map CHR-ROM and separate CHR-NVRAM together".into());
        }
        if mem.region_ref(Src::PrgRam).len() < prg || mem.region_ref(Src::Chr).len() < chr {
            return Err("NES 2.0 battery declarations exceed mapped cartridge memory".into());
        }
        Ok(Some(Self {
            prg,
            chr,
            staged: Vec::new(),
        }))
    }

    // FORGE assigns the low physical bytes to declared NVRAM. The
    // high remainder includes volatile and any unaddressed padding.
    pub(super) fn clear_volatile(&self, mem: &mut Memory) {
        mem.region_mut(Src::PrgRam)[self.prg..].fill(0);
        if self.chr != 0 {
            mem.region_mut(Src::Chr)[self.chr..].fill(0);
        }
    }

    fn data<'a>(&'a mut self, mem: &'a Memory) -> &'a [u8] {
        let prg = &mem.region_ref(Src::PrgRam)[..self.prg];
        if self.chr == 0 {
            return prg;
        }
        let chr = &mem.region_ref(Src::Chr)[..self.chr];
        if self.prg == 0 {
            return chr;
        }
        self.staged.clear();
        self.staged.reserve(prg.len() + chr.len());
        self.staged.extend_from_slice(prg);
        self.staged.extend_from_slice(chr);
        &self.staged
    }

    fn restore(&self, mem: &mut Memory, data: &[u8]) {
        let (prg, chr) = data.split_at(self.prg);
        mem.region_mut(Src::PrgRam)[..self.prg].copy_from_slice(prg);
        if !chr.is_empty() {
            mem.region_mut(Src::Chr)[..self.chr].copy_from_slice(chr);
        }
    }
}

impl Machine {
    /// Raw battery file. Standard NES 2.0 boards with declared nonvolatile
    /// memory store PRG-NVRAM first and CHR-NVRAM second, in physical order.
    pub fn sram(&mut self) -> &[u8] {
        if let Some(layout) = &mut self.nvram {
            layout.data(&self.deck.bus().memory)
        } else {
            self.deck.sram()
        }
    }

    /// Require the exact byte count before replacing either memory region.
    pub fn set_sram(&mut self, bytes: &[u8]) -> Result<(), String> {
        let expected = match &self.nvram {
            Some(layout) => layout.prg + layout.chr,
            None => self.deck.sram().len(),
        };
        if bytes.len() != expected || expected == 0 {
            return Err(format!(
                "battery RAM size is {expected} bytes, supplied {}",
                bytes.len()
            ));
        }
        if let Some(layout) = &self.nvram {
            layout.restore(&mut self.deck.bus_mut().memory, bytes);
        } else {
            self.deck.set_sram(bytes);
        }
        Ok(())
    }
}
