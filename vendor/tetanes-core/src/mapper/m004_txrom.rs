//! `TxROM`/`MMC3` (Mappers 004, 012:0, 076, 088, 095, 118, 119, 154, 206).
//!
//! <https://wiki.nesdev.org/w/index.php/MMC3>

// Board register state, whose meaning is the mapper hardware's rather than this crate's. See the
// module docs on `mapper` for what a board is.
#![allow(missing_docs)]

use crate::{
    cart::Cart,
    common::ResetKind,
    mapper::{self, Map, Mapper, MapperOps, Mmc3, Mmc3Revision},
    memory::{Memory, Src},
    ppu::Mirroring,
};
use serde::{Deserialize, Serialize};

// FORGE6502: 004:3 clocks its IRQ divider from PPU A12 falling edges.
// Phase zero qualifies the next fall. $C001 restarts the group of eight
// without creating a transition when the previous PPU address was high.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct McAcc {
    pub a12_high: bool,
    pub phase: u8,
}

impl McAcc {
    const fn pulse(&mut self, addr: u16) -> bool {
        let high = addr & 0x1000 != 0;
        let fall = self.a12_high && !high;
        self.a12_high = high;
        if !fall {
            return false;
        }
        let tick = self.phase == 0;
        self.phase = self.phase.wrapping_add(1) & 7;
        tick
    }
}

/// `TxROM`/`MMC3` (Mapper 004).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[must_use]
pub struct Txrom {
    #[serde(default, skip_serializing_if = "mapper::FixedRam::legacy")]
    pub fixed_ram: mapper::FixedRam,
    pub mmc3: Mmc3,
    pub mirroring: Mirroring,
    pub mapper_num: u16,
    pub submapper_num: u8,
    // FORGE6502: standard MMC3 $A001. The previous core mapped RAM read/write
    // until power-off, so existing checkpoints default to that same state.
    #[serde(default = "Txrom::initial_prg_ram_control")]
    pub prg_ram_control: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mc_acc: Option<McAcc>,
    // Only SL-5020B has the external GAL's PPU A12-selected CHR A18s.
    // Some(0) and None are distinct for checkpoint wiring validation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outer_chr: Option<u8>,
}

impl Txrom {
    const PRG_WINDOW: usize = 8 * 1024;
    const PRG_RAM_WINDOW: usize = 8 * 1024;
    const CHR_WINDOW: usize = 1024;
    /// Mapper 076 banks CHR in 2K rather than 1K windows.
    const CHR_WINDOW_76: usize = 2048;
    const PRG_MODE_MASK: u8 = 0x40;
    const CHR_INVERSION_MASK: u8 = 0x80;
    /// Mapper 119 (TQROM) selects its 8K of CHR-RAM over CHR-ROM with bit 6 of a CHR bank.
    const TQROM_CHR_RAM: u8 = 0x40;
    /// Mapper 119's CHR-RAM is eight 1K banks.
    const TQROM_CHR_RAM_MASK: u8 = 0x07;

    const fn initial_prg_ram_control() -> u8 {
        0x80
    }

    pub const fn sl5020b(&self) -> bool {
        self.mapper_num == 12 && self.submapper_num == 0
    }

    pub const fn mmc3_fetch_timing(&self) -> bool {
        self.mapper_num == 4 || self.sl5020b()
    }

    // NESdev's SL-5020B decode includes CPU A8. Reads expose one
    // language bit, not either CHR bank selector. This model assumes
    // D0 high. No physical language polarity has been established.
    pub const fn outer_selected(addr: u16) -> bool {
        addr & 0xe100 == 0x4100
    }

    fn init_sl5020b(&mut self) {
        self.outer_chr = Some(0);
        self.mmc3.set_revision(Mmc3Revision::A);
        // Deterministic Mesen 2.1.1 power-up map. Programs should
        // explicitly initialize all bank registers and the outer bits.
        self.mmc3.bank_values = [0, 2, 4, 5, 6, 7, 0, 1];
    }

    pub const fn standard_mmc3(&self) -> bool {
        self.mapper_num == 4 && self.submapper_num != 1 // MMC6 has a different enable scheme.
    }

    pub const fn prg_ram_disabled(&self) -> bool {
        self.standard_mmc3() && self.prg_ram_control & 0x80 == 0
    }

    pub const fn mmc6(&self) -> bool {
        self.mapper_num == 4 && self.submapper_num == 1
    }

    // FORGE6502: HKROM has two separately gated 512-byte halves. The page
    // table uses 1024-byte pages, so Bus applies these checks to CPU, DMA
    // and debugger accesses. A10 and A11 select mirrors of the same page.
    pub const fn mmc6_master(&self) -> bool {
        self.mmc3.bank_select & 0x20 != 0
    }

    pub const fn mmc6_readable(&self, addr: u16) -> bool {
        let read = if addr & 0x0200 == 0 { 0x20 } else { 0x80 };
        self.prg_ram_control & read != 0
    }

    pub const fn mmc6_writable(&self, addr: u16) -> bool {
        let mask = if addr & 0x0200 == 0 { 0x30 } else { 0xc0 };
        self.prg_ram_control & mask == mask
    }

    pub const fn prg_ram_open_bus(&self, addr: u16) -> bool {
        matches!(self.fixed_ram, mapper::FixedRam::Absent)
            || self.prg_ram_disabled()
            || (self.mmc6() && (addr < 0x7000 || self.prg_ram_control & 0xa0 == 0))
    }

    pub const fn valid_prg_ram_control(&self) -> bool {
        if self.mmc6() {
            self.prg_ram_control & 0xf == 0 && (self.mmc6_master() || self.prg_ram_control == 0)
        } else {
            self.prg_ram_control & 0x3f == 0
        }
    }

    fn update_prg_ram(&self, memory: &mut Memory) {
        if self.mmc6() {
            memory.unmap_prg(0x6000, 4096);
            for page in [0x7000, 0x7400, 0x7800, 0x7c00] {
                memory.map_prg(page, 1024, 0, Src::PrgRam);
            }
        } else if self.fixed_ram == mapper::FixedRam::Absent || self.prg_ram_disabled() {
            memory.unmap_prg(0x6000, Self::PRG_RAM_WINDOW);
        } else {
            memory.map_prg(0x6000, Self::PRG_RAM_WINDOW, 0, Src::PrgRam);
            if self.standard_mmc3() && self.prg_ram_control & 0x40 != 0 {
                memory.set_prg_writable(0x6000, Self::PRG_RAM_WINDOW, false);
            }
        }
    }

    // PPU $0000..=$1FFF 8x 1K CHR Banks (or 4x 2K for mapper 076)
    // PPU $2000..=$2FFF Nametables, picked by CHR bank bit 7 for mapper 118
    // CPU $6000..=$7FFF 8K PRG-RAM, or mirrored MMC6 RAM at $7000..=$7FFF
    // CPU $8000..=$FFFF 4x 8K PRG-ROM Banks, two switchable and two fixed depending on mode
    pub fn load(cart: &mut Cart) -> Result<Mapper, mapper::Error> {
        let mut txrom = Self {
            fixed_ram: mapper::FixedRam::load(cart),
            mmc3: Mmc3::default(),
            mirroring: cart.mirroring(),
            mapper_num: cart.mapper_num(),
            submapper_num: cart.submapper_num(),
            prg_ram_control: Self::initial_prg_ram_control(),
            mc_acc: (cart.mapper_num() == 4 && cart.submapper_num() == 3).then(McAcc::default),
            outer_chr: None,
        };
        if txrom.sl5020b() {
            txrom.init_sl5020b();
        }
        if txrom.mc_acc.is_some() {
            txrom.mmc3.set_revision(Mmc3Revision::Acc);
        }
        if txrom.mmc6() {
            txrom.prg_ram_control = 0;
        }
        txrom.update_banks(&mut cart.memory);
        Ok(txrom.into())
    }

    pub const fn bank_register(&self, index: usize) -> u8 {
        self.mmc3.bank_values[index]
    }

    pub const fn set_revision(&mut self, rev: Mmc3Revision) {
        self.mmc3.set_revision(if self.mc_acc.is_some() {
            Mmc3Revision::Acc
        } else if self.sl5020b() {
            Mmc3Revision::A
        } else {
            rev
        });
    }

    #[inline]
    const fn apply_prg_write_masks(&self, addr: &mut u16, val: &mut u8) {
        *addr &= 0x8001;
        if *addr == 0x8000 {
            *val &= 0x3F;
        }
    }

    fn update_prg_banks(&self, memory: &mut Memory) {
        let prg_lo = i32::from(self.mmc3.bank_values[6]);
        let prg_hi = i32::from(self.mmc3.bank_values[7]);
        // -1 is the last bank, -2 the one before it.
        if self.mmc3.bank_select & Self::PRG_MODE_MASK == Self::PRG_MODE_MASK {
            memory.map_prg(0x8000, Self::PRG_WINDOW, -2, Src::PrgRom);
            memory.map_prg(0xA000, Self::PRG_WINDOW, prg_hi, Src::PrgRom);
            memory.map_prg(0xC000, Self::PRG_WINDOW, prg_lo, Src::PrgRom);
        } else {
            memory.map_prg(0x8000, Self::PRG_WINDOW, prg_lo, Src::PrgRom);
            memory.map_prg(0xA000, Self::PRG_WINDOW, prg_hi, Src::PrgRom);
            memory.map_prg(0xC000, Self::PRG_WINDOW, -2, Src::PrgRom);
        }
        memory.map_prg(0xE000, Self::PRG_WINDOW, -1, Src::PrgRom);
    }

    fn update_chr_banks(&mut self, memory: &mut Memory) {
        if self.mapper_num == 76 {
            for (slot, reg) in (2..6).enumerate() {
                let addr = (slot * Self::CHR_WINDOW_76) as u16;
                let bank = i32::from(self.mmc3.bank_values[reg]);
                memory.map_chr(addr, Self::CHR_WINDOW_76, bank, Src::Chr);
            }
            return;
        }
        if matches!(self.mapper_num, 88 | 154) {
            let regs = &mut self.mmc3.bank_values;
            regs[0] &= 0x3F;
            regs[1] &= 0x3F;
            for reg in regs.iter_mut().take(6).skip(2) {
                *reg |= 0x40;
            }
        }

        let chr = self.mmc3.bank_values;
        // SL-5020B selects A18 *after* $8000 D7 swaps the pattern
        // tables. Use the physical PPU window, not the register number.
        let outer = self.outer_chr.unwrap_or(0);
        let high = |addr: u16| {
            let mask = if addr < 0x1000 { 1 } else { 0x10 };
            i32::from(outer & mask != 0) << 8
        };
        // TQROM keeps its CHR-RAM in ExRAM, since `Src::Chr` is already its CHR-ROM.
        let tqrom = self.mapper_num == 119;
        let source = |reg: u8| {
            if tqrom && reg & Self::TQROM_CHR_RAM == Self::TQROM_CHR_RAM {
                (Src::ExRam, reg & Self::TQROM_CHR_RAM_MASK)
            } else {
                (Src::Chr, reg)
            }
        };
        // The two 2K windows are expressed as pairs of consecutive 1K pages, matching the
        // hardware's "ignore the low bank bit" behavior.
        let pair = |memory: &mut Memory, addr: u16, reg: u8| {
            let (src, reg) = source(reg);
            let bank = high(addr) | i32::from(reg & 0xFE);
            memory.map_chr(addr, Self::CHR_WINDOW, bank, src);
            memory.map_chr(addr + 0x0400, Self::CHR_WINDOW, bank + 1, src);
        };
        let single = |memory: &mut Memory, addr: u16, reg: u8| {
            let (src, reg) = source(reg);
            memory.map_chr(addr, Self::CHR_WINDOW, high(addr) | i32::from(reg), src);
        };

        if self.mmc3.bank_select & Self::CHR_INVERSION_MASK == Self::CHR_INVERSION_MASK {
            single(memory, 0x0000, chr[2]);
            single(memory, 0x0400, chr[3]);
            single(memory, 0x0800, chr[4]);
            single(memory, 0x0C00, chr[5]);
            pair(memory, 0x1000, chr[0]);
            pair(memory, 0x1800, chr[1]);
        } else {
            pair(memory, 0x0000, chr[0]);
            pair(memory, 0x0800, chr[1]);
            single(memory, 0x1000, chr[2]);
            single(memory, 0x1400, chr[3]);
            single(memory, 0x1800, chr[4]);
            single(memory, 0x1C00, chr[5]);
        }
    }

    /// Point each nametable at the CIRAM page that bit 7 of its CHR bank register selects.
    //
    // TxSROM wires CIRAM A10 to the MMC3's CHR A17 output. A nametable fetch has A12 clear, so it
    // decodes like a fetch from $0000-$0FFF: R0 and R1 in the normal CHR mode, R2-R5 inverted.
    fn update_txsrom_nametables(&self, memory: &mut Memory) {
        let chr = self.mmc3.bank_values;
        let regs = if self.mmc3.bank_select & Self::CHR_INVERSION_MASK == Self::CHR_INVERSION_MASK {
            [chr[2], chr[3], chr[4], chr[5]]
        } else {
            [chr[0], chr[0], chr[1], chr[1]]
        };
        for (nametable, reg) in regs.into_iter().enumerate() {
            let addr = 0x2000 + (nametable * Self::CHR_WINDOW) as u16;
            let bank = i32::from(reg >> 7);
            memory.map_chr(addr, Self::CHR_WINDOW, bank, Src::CiRam);
            // $3000-$3EFF mirrors $2000-$2EFF.
            memory.map_chr(addr + 0x1000, Self::CHR_WINDOW, bank, Src::CiRam);
        }
    }
}

impl Map for Txrom {
    fn registers(&self, out: &mut Vec<(&'static str, u32)>) {
        out.push(("Bank select", u32::from(self.mmc3.bank_select)));
        if let Some(outer) = self.outer_chr {
            out.push(("Outer CHR", u32::from(outer)));
        }
        for (slot, bank) in self.mmc3.bank_values.iter().enumerate() {
            out.push((
                ["R0", "R1", "R2", "R3", "R4", "R5", "R6", "R7"][slot],
                u32::from(*bank),
            ));
        }
        out.push(("IRQ latch", u32::from(self.mmc3.irq_latch)));
        out.push(("IRQ counter", u32::from(self.mmc3.irq_counter)));
        out.push(("IRQ enabled", u32::from(self.mmc3.irq_enabled)));
        out.push(("IRQ pending", u32::from(self.mmc3.irq_pending)));
        if self.standard_mmc3() || self.mmc6() {
            out.push(("PRG RAM control", u32::from(self.prg_ram_control)));
        }
    }
    fn mapper_ops(&self) -> MapperOps {
        MapperOps::CLOCKED | MapperOps::IRQ | MapperOps::WATCHES_PPU_BUS
    }

    /// MMC3 uses qualified A12 rises. MC-ACC divides A12 falls by eight.
    fn ppu_bus_addr(&mut self, _memory: &mut Memory, addr: u16) {
        // A12 must stay low for three M2 falling edges. The console
        // also signals the visible-line idle address at dot zero.
        if let Some(divider) = &mut self.mc_acc {
            if divider.pulse(addr) {
                self.mmc3.clock_counter();
            }
        } else if self.mmc3_fetch_timing() {
            // FORGE6502: MMC6 has the same IRQ logic as MMC3C.
            self.mmc3.clock_irq_filtered(addr, 3);
        } else {
            self.mmc3.clock_irq(addr);
        }
    }

    fn irq_pending(&self) -> bool {
        self.mmc3.irq_pending
    }

    fn set_irq_pending(&mut self, pending: bool) {
        self.mmc3.irq_pending = pending;
    }

    fn mirroring(&self) -> Mirroring {
        self.mirroring
    }

    fn write_register(&mut self, memory: &mut Memory, addr: u16, val: u8) {
        if self.sl5020b() && Self::outer_selected(addr) {
            // The external register is immediate, independent of $8001.
            self.outer_chr = Some(val & 0x11);
            self.update_chr_banks(memory);
            return;
        }
        let (mut addr, mut val) = (addr, val);
        let mut banking_changed = false;
        let mut mirroring_changed = false;
        match self.mapper_num {
            76 | 88 | 95 | 206 => self.apply_prg_write_masks(&mut addr, &mut val),
            154 => {
                self.mirroring = if val & 0x40 == 0x40 {
                    Mirroring::SingleScreenB
                } else {
                    Mirroring::SingleScreenA
                };
                mirroring_changed = true;
                self.apply_prg_write_masks(&mut addr, &mut val);
            }
            _ => (),
        }

        if addr >= 0x8000 {
            match addr & 0xE001 {
                0x8000 => {
                    self.mmc3.write_bank_select(val);
                    if self.mmc6() && !self.mmc6_master() {
                        self.prg_ram_control = 0;
                    }
                    banking_changed = true;
                }
                0x8001 => {
                    self.mmc3.write_bank_data(val);
                    banking_changed = true;
                }
                0xA000 => {
                    // Four-screen carts wire their own nametable RAM and ignore this register, and
                    // TxSROM picks nametables from the CHR banks instead.
                    // FORGE6502: NES 2.0 004:2 uses a hard-wired CIRAM line.
                    if self.mirroring != Mirroring::FourScreen
                        && self.mapper_num != 118
                        && !(self.mapper_num == 4 && self.submapper_num == 2)
                    {
                        self.mirroring = if val & 0x01 == 0x01 {
                            Mirroring::Horizontal
                        } else {
                            Mirroring::Vertical
                        };
                        mirroring_changed = true;
                    }
                }
                0xA001 => {
                    if self.standard_mmc3() {
                        self.prg_ram_control = val & 0xc0;
                        self.update_prg_ram(memory);
                    } else if self.mmc6() && self.mmc6_master() {
                        self.prg_ram_control = val & 0xf0;
                    }
                }
                0xC000 => self.mmc3.write_irq_latch(val),
                0xC001 => {
                    if let Some(divider) = &mut self.mc_acc {
                        divider.phase = 0;
                        // Probe reports zero until the next qualified reload.
                        self.mmc3.irq_counter = 0;
                    }
                    self.mmc3.write_irq_reload();
                }
                0xE000 => self.mmc3.write_irq_disable(),
                0xE001 => self.mmc3.write_irq_enable(),
                _ => unreachable!("impossible address"),
            }
        }

        if self.mapper_num == 95 && addr & 0x01 == 0x01 {
            let nametable1 = (self.bank_register(0) >> 5) & 0x01;
            let nametable2 = (self.bank_register(1) >> 5) & 0x01;
            self.mirroring = match (nametable1, nametable2) {
                (0, 0) => Mirroring::SingleScreenA,
                (1, 1) => Mirroring::SingleScreenB,
                _ => Mirroring::Horizontal,
            };
            mirroring_changed = true;
        }

        // A game arms the IRQ counter once a scanline, and those four registers feed nothing that
        // is banked; rebuilding all 64 page entries for them is pure cost. A mirroring write moves
        // only the eight nametable pages.
        if banking_changed {
            self.update_banks(memory);
        } else if mirroring_changed {
            memory.set_mirroring(self.mirroring);
        }
    }

    fn update_banks(&mut self, memory: &mut Memory) {
        self.update_prg_ram(memory);
        self.update_prg_banks(memory);
        self.update_chr_banks(memory);
        if self.mapper_num == 118 {
            self.update_txsrom_nametables(memory);
        } else {
            // Four-screen carts get 4K of CIRAM from the cart, so the nametables simply map to
            // four distinct pages, with no separate buffer to route them through.
            memory.set_mirroring(self.mirroring);
        }
    }

    fn clock(&mut self) {
        self.mmc3.clock();
    }

    fn reset(&mut self, kind: ResetKind) {
        if kind == ResetKind::Hard {
            if let Some(divider) = &mut self.mc_acc {
                *divider = McAcc::default();
            }
            self.prg_ram_control = if self.mmc6() {
                0
            } else {
                Self::initial_prg_ram_control()
            };
        }
        // FORGE6502: ordinary mapper 4 retains its registers across a
        // console reset, including the counter, latch and A12 history.
        // Clear the pending CPU IRQ as before. Subsequent qualified
        // edges can request it again if the counter stays enabled.
        if kind == ResetKind::Soft
            && ((self.mapper_num == 4 && self.submapper_num <= 4) || self.sl5020b())
        {
            self.mmc3.irq_pending = false;
            return;
        }
        self.mmc3.reset(kind);
        if self.sl5020b() {
            self.init_sl5020b();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapper::test_utils::{chr_peek, page_indexed_cart, write};
    use crate::memory::PAGE_SIZE;

    /// CIRAM's first page reads as this.
    const CIRAM_A: u8 = 0x11;
    /// CIRAM's second page reads as this.
    const CIRAM_B: u8 = 0x22;

    /// 64K PRG-ROM, 8K PRG-RAM and 64K page-indexed CHR-ROM, loaded as `mapper_num`. CIRAM pages
    /// read as [`CIRAM_A`] and [`CIRAM_B`], and ExRAM page `n` as `0xE0 | n`.
    fn txrom(mapper_num: u16) -> (Mapper, Cart) {
        let mut cart = page_indexed_cart(64 * 1024, 8 * 1024, 64 * 1024);
        cart.header.mapper_num = mapper_num;
        let mapper = Txrom::load(&mut cart).expect("valid mapper");
        let ciram = cart.memory.region_mut(Src::CiRam);
        ciram[..PAGE_SIZE].fill(CIRAM_A);
        ciram[PAGE_SIZE..].fill(CIRAM_B);
        for (page, data) in cart
            .memory
            .region_mut(Src::ExRam)
            .chunks_mut(PAGE_SIZE)
            .enumerate()
        {
            data.fill(0xE0 | page as u8);
        }
        (mapper, cart)
    }

    /// Writes `val` to bank register `reg`, with `bank_select`'s mode bits.
    fn bank(mapper: &mut Mapper, cart: &mut Cart, bank_select: u8, reg: u8, val: u8) {
        write(mapper, cart, 0x8000, bank_select | reg);
        write(mapper, cart, 0x8001, val);
    }

    fn nametables(mapper: &Mapper, cart: &Cart) -> [u8; 4] {
        [0x2000, 0x2400, 0x2800, 0x2C00].map(|addr| chr_peek(mapper, cart, addr))
    }

    /// In the normal CHR mode, R0's bit 7 picks the CIRAM page for the first two nametables and
    /// R1's for the last two. The mirroring register does nothing.
    #[test]
    fn txsrom_nametables_follow_r0_and_r1() {
        let (mut mapper, mut cart) = txrom(118);
        bank(&mut mapper, &mut cart, 0x00, 0, 0x80);
        bank(&mut mapper, &mut cart, 0x00, 1, 0x00);
        let expected = [CIRAM_B, CIRAM_B, CIRAM_A, CIRAM_A];
        assert_eq!(nametables(&mapper, &cart), expected);
        assert_eq!(
            chr_peek(&mapper, &cart, 0x3000),
            CIRAM_B,
            "$3000 mirrors $2000"
        );

        write(&mut mapper, &mut cart, 0xA000, 0x01);
        assert_eq!(nametables(&mapper, &cart), expected, "$A000 is ignored");
    }

    /// With CHR inversion, R2-R5 pick one nametable each.
    #[test]
    fn txsrom_nametables_follow_r2_to_r5_when_inverted() {
        let (mut mapper, mut cart) = txrom(118);
        for (reg, val) in [(2, 0x80), (3, 0x00), (4, 0x00), (5, 0x80)] {
            bank(&mut mapper, &mut cart, 0x80, reg, val);
        }
        assert_eq!(
            nametables(&mapper, &cart),
            [CIRAM_B, CIRAM_A, CIRAM_A, CIRAM_B]
        );
    }

    /// Bit 6 of a CHR bank selects TQROM's 8K of CHR-RAM, banked by the low three bits.
    #[test]
    fn tqrom_bit_6_selects_chr_ram() {
        let (mut mapper, mut cart) = txrom(119);
        bank(&mut mapper, &mut cart, 0x00, 0, 0x42);
        bank(&mut mapper, &mut cart, 0x00, 2, 0x4B);
        bank(&mut mapper, &mut cart, 0x00, 3, 0x05);
        assert_eq!(
            chr_peek(&mapper, &cart, 0x0000),
            0xE2,
            "2K RAM pair, low half"
        );
        assert_eq!(
            chr_peek(&mapper, &cart, 0x0400),
            0xE3,
            "2K RAM pair, high half"
        );
        assert_eq!(chr_peek(&mapper, &cart, 0x1000), 0xE3, "$4B is RAM bank 3");
        assert_eq!(chr_peek(&mapper, &cart, 0x1400), 0x85, "ROM page 5");

        cart.memory.chr_write(0x1000, 0x55);
        assert_eq!(
            chr_peek(&mapper, &cart, 0x1000),
            0x55,
            "CHR-RAM is writable"
        );
    }

    /// Plain MMC3 treats bit 6 as part of the CHR-ROM bank number.
    #[test]
    fn mmc3_bit_6_is_a_rom_bank_bit() {
        let (mut mapper, mut cart) = txrom(4);
        bank(&mut mapper, &mut cart, 0x00, 2, 0x43);
        // 64 pages of CHR-ROM, so bank $43 wraps to page 3.
        assert_eq!(chr_peek(&mapper, &cart, 0x1000), 0x83);
    }

    /// A debugger-raised IRQ is acknowledged by the board's own $E000 write, like a counted one.
    #[test]
    fn a_set_irq_is_acknowledged_by_the_board() {
        let (mut mapper, mut cart) = txrom(4);
        mapper.set_irq_pending(true);
        assert!(mapper.irq_pending());
        write(&mut mapper, &mut cart, 0xE000, 0);
        assert!(!mapper.irq_pending(), "$E000 acknowledges");

        mapper.set_irq_pending(true);
        mapper.set_irq_pending(false);
        assert!(!mapper.irq_pending(), "a drop clears it");
    }
}
