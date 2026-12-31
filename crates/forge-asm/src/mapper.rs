use super::*;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Mapper {
    pub id: u16,
    pub name: &'static str,
    pub min_prg_kib: usize,
    pub max_prg_kib: usize,
    pub max_chr_kib: usize,
    pub prg_bank_kib: usize,
    pub chr_bank_kib: usize,
    pub fixed_last: bool,
    pub supports_chr_ram: bool,
    pub possible_bus_conflicts: bool,
}

macro_rules! board {
    ($id:literal,$name:literal,$min:literal,$max:literal,$chr:literal,$prg_unit:literal,$chr_unit:literal,$fixed:literal,$ram:literal,$conflict:literal) => {
        Mapper {
            id: $id,
            name: $name,
            min_prg_kib: $min,
            max_prg_kib: $max,
            max_chr_kib: $chr,
            prg_bank_kib: $prg_unit,
            chr_bank_kib: $chr_unit,
            fixed_last: $fixed,
            supports_chr_ram: $ram,
            possible_bus_conflicts: $conflict,
        }
    };
}

#[rustfmt::skip]
pub const MAPPERS:[Mapper;9]=[
    board!(0,"nrom",16,32,8,32,8,true,true,false),
    board!(1,"mmc1",32,256,128,16,4,true,true,false),
    board!(2,"uxrom",32,256,0,16,8,true,true,true),
    board!(3,"cnrom",16,32,32,32,8,true,false,true),
    board!(4,"mmc3",32,512,256,8,1,true,true,false),
    board!(5,"mmc5",128,512,512,8,1,true,false,false),
    board!(7,"axrom",32,256,0,32,8,false,true,true),
    board!(12,"sl5020b",512,512,512,8,1,true,false,false),
    board!(21,"vrc4a",32,256,512,8,1,true,false,false),
];

pub fn mapper(id: u16) -> Option<&'static Mapper> {
    MAPPERS.iter().find(|m| m.id == id)
}

impl Mapper {
    /// Mapper 21 requires explicit A1/A2 wiring. For discrete boards
    /// submappers 1 and 2 distinguish no conflicts from AND conflicts.
    pub fn accepts_submapper(&self, variant: u8) -> bool {
        match self.id {
            21 => variant == 1,
            2 | 3 | 7 => variant <= 2,
            _ => variant == 0,
        }
    }

    /// Validated cartridge geometry supplies the number of physical banks.
    pub(crate) fn accepts_prg(&self, count: usize, bank: usize, addr: usize) -> bool {
        if bank >= count || !(0x8000..=0xffff).contains(&addr) {
            return false;
        }
        match self.id {
            2 if addr >= 0xc000 => bank + 1 == count,
            4 | 5 | 12 | 21 if addr >= 0xe000 => bank + 1 == count,
            // MMC5 mode 3 with a resident $5116 page, or VRC4a normal mode.
            5 | 21 if addr >= 0xc000 => bank + 2 == count,
            _ => true,
        }
    }
}

impl Config {
    pub(crate) fn fixed_prg_mirror(&self) -> bool {
        self.prg_kib == 16 && matches!(self.mapper, 0 | 3)
    }

    pub(crate) fn has_prg_ram(&self) -> bool {
        self.battery || matches!(self.mapper, 1 | 4)
    }

    /// Validate a physical PRG bank against the CPU slot containing addr.
    /// The caller has already validated the ROM geometry.
    pub(crate) fn prg_window(&self, mapper: &Mapper, bank: usize, addr: usize) -> bool {
        let unit = mapper.prg_bank_kib.min(self.prg_kib) * 1024;
        let count = self.prg_kib * 1024 / unit;
        mapper.accepts_prg(count, bank, addr)
    }

    pub fn validate(&self) -> Result<&'static Mapper, String> {
        let m = mapper(self.mapper).ok_or_else(|| {
            format!(
                "unsupported mapper {}, choose 0, 1, 2, 3, 4, 5, 7, 12 or 21",
                self.mapper
            )
        })?;
        // Gouder SL-5020B has MMC3-style PRG registers and a separate
        // CHR A18 latch. Mapper 12 submapper 1 is unrelated FFE hardware.
        if m.id == 12 {
            if !self.nes2 || self.submapper != 0 {
                return Err("SL-5020B requires NES 2.0 mapper 12 submapper 0".into());
            }
            if self.battery || self.prg_kib != 512 || self.chr_kib != 512 {
                return Err("SL-5020B profile requires 512 KiB PRG ROM, 512 KiB CHR ROM and no cartridge RAM or battery".into());
            }
        }
        if m.id == 21 {
            if !self.nes2 || self.submapper != 1 {
                return Err(
                    "VRC4a requires NES 2.0 mapper 21 submapper 1 (CPU A1/A2 wiring)".into(),
                );
            }
            if self.battery {
                return Err("VRC4a profile has no battery or cartridge RAM".into());
            }
        }
        if m.id == 5 {
            if !self.nes2 {
                return Err("MMC5 ELROM requires NES 2.0 with explicit zero cartridge RAM".into());
            }
            if self.battery || self.submapper != 0 {
                return Err(
                    "MMC5 ELROM supports only submapper 0 without battery or external RAM".into(),
                );
            }
            if !matches!(self.chr_kib, 128 | 256 | 512) {
                return Err("MMC5 ELROM requires 128, 256 or 512 KiB CHR ROM".into());
            }
        }
        if self.submapper != 0 && !self.nes2 {
            return Err("use NES 2.0 for an explicit submapper".into());
        }
        if !m.accepts_submapper(self.submapper) {
            return Err(format!(
                "unsupported {} submapper {}. Use 0, or 1 (no conflicts) / 2 (AND conflicts) on UxROM, CNROM or AxROM",
                m.name, self.submapper
            ));
        }
        if !self.prg_kib.is_power_of_two()
            || !(m.min_prg_kib..=m.max_prg_kib).contains(&self.prg_kib)
        {
            return Err(format!(
                "{} PRG ROM must be a power of two from {} to {} KiB",
                m.name, m.min_prg_kib, m.max_prg_kib
            ));
        }
        if self.chr_kib == 0 {
            if !m.supports_chr_ram {
                return Err(format!("{} requires CHR ROM", m.name));
            }
        } else if m.max_chr_kib == 0 {
            return Err(format!("{} requires CHR RAM, set chr_kib to 0", m.name));
        } else if !self.chr_kib.is_power_of_two() || !(8..=m.max_chr_kib).contains(&self.chr_kib) {
            return Err(format!(
                "{} CHR ROM must be a power of two from 8 to {} KiB",
                m.name, m.max_chr_kib
            ));
        }
        match self.mirroring.as_str() {
            "vertical" | "v" if m.id == 7 => {
                return Err("AxROM uses mapper-controlled single-screen mirroring".into());
            }
            "vertical" | "horizontal" | "v" | "h" => {}
            "four" | "four-screen" if m.id == 4 => {}
            "single" if m.id == 7 => {}
            _ => {
                return Err(format!(
                    "unsupported mirroring '{}' for {}",
                    self.mirroring, m.name
                ));
            }
        }
        match self.region.as_str() {
            "ntsc" | "pal" => {}
            "dendy" if self.nes2 => {}
            "dendy" => return Err("use NES 2.0 for Dendy timing".into()),
            _ => return Err("region must be ntsc, pal or dendy".into()),
        }
        Ok(m)
    }
    pub fn header(&self) -> Result<[u8; 16], String> {
        self.validate()?;
        let mut h = [0; 16];
        h[..4].copy_from_slice(b"NES\x1A");
        h[4] = (self.prg_kib / 16) as u8;
        h[5] = (self.chr_kib / 8) as u8;
        let mirror = match self.mirroring.as_str() {
            "vertical" | "v" => 1,
            "four" | "four-screen" => 8,
            _ => 0,
        };
        h[6] = (self.mapper as u8) << 4 | ((self.battery as u8) << 1) | mirror;
        h[7] = (self.mapper as u8) & 0xf0;
        if self.nes2 {
            h[7] |= 8;
            h[8] = self.submapper << 4;
            h[10] = if self.battery {
                0x70
            } else if self.has_prg_ram() {
                7
            } else {
                0
            };
            h[11] = if self.chr_kib == 0 { 7 } else { 0 };
            h[12] = match self.region.as_str() {
                "pal" => 1,
                "dendy" => 3,
                _ => 0,
            };
        } else {
            h[9] = u8::from(self.region == "pal");
        }
        Ok(h)
    }
}
