//! Physical PRG offsets identify branches. Logical addresses still matter
//! for both fallthrough and the displacement encoded by the instruction.
use super::*;

#[derive(Clone, Copy)]
struct Site {
    listing: u32,
    ordinal: u32,
}

/// A verified branch index for one linked image and board. A separate
/// mapper window can only supply an alias when the entire branch stays
/// inside that window and the destination has the same physical offset.
pub struct BranchMap<'a> {
    image: &'a Image,
    sites: Vec<Site>,
    windows: [u64; 4],
    unit: usize,
    aliasable: usize,
}

impl<'a> BranchMap<'a> {
    /// Validate the image, listing, cartridge geometry and opcode policy.
    pub fn new(image: &'a Image, cfg: &Config) -> Result<Self, Error> {
        image.verify(cfg).map_err(|e| invalid(e.message))?;
        Self::from_verified(image, cfg)
    }

    pub(super) fn from_verified(image: &'a Image, cfg: &Config) -> Result<Self, Error> {
        let board = cfg.validate().map_err(invalid)?;
        let unit = board.prg_bank_kib.min(cfg.prg_kib) * 1024;
        let aliasable = if cfg.fixed_prg_mirror() {
            1
        } else if matches!(cfg.mapper, 4 | 12) {
            cfg.prg_kib * 1024 / unit - 2
        } else {
            0
        };
        let mut windows = if cfg.fixed_prg_mirror() {
            [1; 4]
        } else {
            [0; 4]
        };
        let mut ordinal = 0;
        let mut sites = Vec::new();
        for (index, row) in image.listing.iter().enumerate().filter(|(_, r)| !r.chr) {
            windows[(usize::from(row.addr) - 0x8000) / unit] |= 1u64 << row.bank;
            if !row.code {
                continue;
            }
            if opcode(row.bytes[0]).mode == Mode::Rel {
                sites.push(Site {
                    listing: index as u32,
                    ordinal,
                });
            }
            // The largest supported PRG image has only 524,288 bytes.
            ordinal += 1;
        }
        sites.sort_unstable_by_key(|s| image.listing[s.listing as usize].offset);
        Ok(Self {
            image,
            sites,
            windows,
            unit,
            aliasable,
        })
    }

    pub(super) fn lookup(
        &self,
        offset: usize,
        pc: u16,
        target: u16,
        byte: u8,
    ) -> Result<(usize, &'a Line, u16), Error> {
        let index = self
            .sites
            .binary_search_by_key(&offset, |s| self.image.listing[s.listing as usize].offset)
            .map_err(|_| invalid(format!("file offset {offset} is not a linked PRG branch")))?;
        let site = self.sites[index];
        let row = &self.image.listing[site.listing as usize];
        let dest = row
            .addr
            .wrapping_add(2)
            .wrapping_add_signed(i16::from(row.bytes[1] as i8));
        let alternate = row.bank < self.aliasable
            && pc == (row.addr ^ self.unit as u16)
            && target == (dest ^ self.unit as u16)
            && local_to_prg_window(row.addr, dest, self.unit)
            && self.windows[(usize::from(pc) - 0x8000) / self.unit] & (1u64 << row.bank) != 0;
        if row.bytes[0] != byte || (!alternate && (row.addr != pc || dest != target)) {
            return Err(invalid(format!(
                "wrong bank window, branch PC, opcode or target at file offset {offset}"
            )));
        }
        Ok((site.ordinal as usize, row, dest))
    }

    /// Return the linked PC and destination for an actual CPU observation.
    /// The file offset includes the 16-byte cartridge header.
    pub fn resolve(
        &self,
        file_offset: usize,
        pc: u16,
        destination: u16,
        opcode: u8,
    ) -> Result<(u16, u16), Error> {
        let (_, row, dest) = self.lookup(file_offset, pc, destination, opcode)?;
        Ok((row.addr, dest))
    }
}

/// One observed branch expressed in both its linked and executed CPU views.
#[derive(Clone, Copy, Debug)]
pub struct ProfileBranch {
    pub file_offset: usize,
    pub bank: usize,
    pub observed_pc: u16,
    pub pc: u16,
    pub address: u16,
    pub opcode: u8,
    pub taken: u64,
    pub not_taken: u64,
}

/// Canonical observations and bounded placement advice for compiler use.
pub struct BranchFeedback {
    pub frames: u32,
    pub branches: Vec<ProfileBranch>,
    pub mirrored_sites: usize,
    pub placement_hints: Vec<PlacementHint>,
}

impl PlacementProfile {
    /// Validate every record, including offsets in routines with no
    /// optimization opportunities. An entirely branchless trace is valid
    /// for compiler feedback but cannot drive a placement search.
    pub fn feedback(&self, image: &Image, cfg: &Config) -> Result<BranchFeedback, Error> {
        self.validate(image, true)?;
        let map = BranchMap::new(image, cfg)?;
        let mut branches = Vec::with_capacity(self.branches.len());
        let mut mirrored_sites = 0;
        for c in &self.branches {
            let (_, row, address) = map.lookup(c.file_offset, c.pc, c.address, c.opcode)?;
            mirrored_sites += usize::from(c.pc != row.addr);
            branches.push(ProfileBranch {
                file_offset: c.file_offset,
                bank: row.bank,
                observed_pc: c.pc,
                pc: row.addr,
                address,
                opcode: c.opcode,
                taken: c.taken,
                not_taken: c.not_taken,
            });
        }
        let placement_hints = hints::rank(image, cfg, map.unit, &branches);
        Ok(BranchFeedback {
            frames: self.frames,
            branches,
            mirrored_sites,
            placement_hints,
        })
    }
}
