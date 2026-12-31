//! Debug observations that never perform device reads on the emulated bus.
use crate::{CpuState, Machine};
use serde_json::{Value, json};
use tetanes_core::{
    mapper::Mapper,
    memory::{Memory, PAGE_SIZE, Src},
};

/// Values visible to Probe at one instruction boundary. RAM and PPU
/// observations use debugger peeks. A snapshot is read-only, unlike a
/// serialized checkpoint, and never holds a second copy of the cartridge.
#[derive(Clone, PartialEq, Eq)]
pub struct Snapshot {
    rom_crc: u32,
    mmc3_revision: Option<&'static str>,
    region: String,
    phase: u8,
    mesen_origin: bool,
    mesen_nmi_polling: bool,
    ppu_warmup: bool,
    pal_oam: Option<&'static str>,
    pad_wiring: &'static str,
    lxa: u8,
    pub cpu: CpuState,
    pub pads: [u8; 2],
    pub mapper: Value,
    pub ppu: Value,
    pub ram: Box<[u8; 2048]>,
    oam: Box<[u8]>,
    palette: Box<[u8]>,
    nametables: Box<[u8]>,
    patterns: Box<[u8]>,
    cart: Box<[u8]>,
    chr_ram: Box<[u8]>,
    exram: Box<[u8]>,
}

// The pinned core lays out all pages in one allocation, with page zero
// reserved and PRG-ROM starting at PAGE_SIZE. Compute the offset of the
// requested region from PRG using safe slice addresses, even for boards
// that place mutable CHR after PRG-RAM. No host address leaves this helper.
fn ppu_bank<const N: usize>(memory: &Memory, first: usize, region: Src) -> [Option<usize>; N] {
    let src = memory.region_ref(region);
    let prg = memory.region_ref(Src::PrgRom);
    let start = src
        .as_ptr()
        .addr()
        .checked_sub(prg.as_ptr().addr())
        .and_then(|n| n.checked_add(PAGE_SIZE));
    std::array::from_fn(|index| {
        let page = memory.chr_pages().get(first + index)?;
        let off = page.offset().checked_sub(start?)?;
        (off < src.len()).then_some(off / PAGE_SIZE)
    })
}

impl Machine {
    /// Current 1 KiB CHR window for a pattern-table address. PPU peeks
    /// through this mapping do not advance fetch-sensitive latches. This
    /// is a snapshot, not a prediction of a future sprite fetch.
    pub fn chr_page(&self, addr: u16) -> Option<usize> {
        if addr >= 0x2000 {
            return None;
        }
        ppu_bank::<8>(&self.deck.bus().memory, 0, Src::Chr)[usize::from(addr >> 10)]
    }

    /// Current 1 KiB nametable page in CIRAM. External mapper sources
    /// such as ExRAM are deliberately excluded.
    pub fn ciram_page(&self, addr: u16) -> Option<usize> {
        if !(0x2000..0x3000).contains(&addr) {
            return None;
        }
        ppu_bank::<4>(&self.deck.bus().memory, 8, Src::CiRam)[usize::from((addr - 0x2000) >> 10)]
    }

    /// Physical banks and relevant live registers, including MMC3 IRQ state.
    pub fn mapper_info(&self) -> Value {
        let bus = self.deck.bus();
        let mem = &bus.memory;
        let chr = ppu_bank::<8>(mem, 0, Src::Chr);
        let nt = ppu_bank::<4>(mem, 8, Src::CiRam);
        let prg = [0x8000, 0xa000, 0xc000, 0xe000].map(|pc| self.prg_offset(pc).map(|o| o / 8192));
        let mut registers = match &bus.mapper {
            Mapper::Exrom(board) => crate::mmc5::registers(board),
            Mapper::Vrc24(board)
                if self.mapper == 21 && self.submapper == 1 && crate::vrc4a::exact(board) =>
            {
                crate::vrc4a::registers(board, mem.region_ref(Src::PrgRam).is_empty())
            }
            Mapper::Txrom(board) => {
                let r = &board.mmc3;
                let mut fields = json!({
                    "kind":"mmc3","revision":format!("{:?}", r.revision),
                    "prg_ram_control":(board.standard_mmc3() || board.mmc6()).then_some(board.prg_ram_control),
                    "prg_ram_enabled":board.standard_mmc3().then_some(!board.prg_ram_disabled()),
                    "prg_ram_protected":board.standard_mmc3().then_some(board.prg_ram_control & 0x40 != 0),
                    "submapper":board.submapper_num,"select":r.bank_select,
                    "selected":r.bank_select & 7,"prg_mode":r.bank_select & 0x40 != 0,
                    "chr_inversion":r.bank_select & 0x80 != 0,"banks":r.bank_values,
                    "irq_latch":r.irq_latch,"irq_counter":r.irq_counter,
                    "irq_enabled":r.irq_enabled,"irq_reload":r.irq_reload,"irq_pending":r.irq_pending,
                    "a12_low_clock":r.a12_low_clock
                });
                if let Some(divider) = &board.mc_acc {
                    fields["mc_acc"] = json!({
                        "a12_high":divider.a12_high,"phase":divider.phase
                    });
                }
                if let Some(value) = board.outer_chr {
                    fields["kind"] = json!("sl5020b");
                    fields["outer_chr"] = json!(value);
                    fields["chr_a18"] = json!([value & 1, value >> 4]);
                }
                if board.mmc6() {
                    fields["mmc6_ram"] = json!({
                        "master":board.mmc6_master(),
                        "lower_read":board.mmc6_readable(0x7000),
                        "lower_write":board.mmc6_writable(0x7000),
                        "upper_read":board.mmc6_readable(0x7200),
                        "upper_write":board.mmc6_writable(0x7200)
                    });
                }
                fields
            }
            Mapper::Sxrom(board) => {
                let r = &board.mmc1;
                json!({
                    "kind":"mmc1","revision":format!("{:?}", r.revision),
                    "submapper":board.submapper_num,"shift":r.write_buffer,"bits":r.shift_count,
                    "prg_mode":r.prg_mode,"prg_select":r.prg_bank_select,"chr_mode":r.chr_mode,
                    "chr0":r.chr0,"chr1":r.chr1,"prg":r.prg,"ram_disabled":r.prg_ram_disabled,
                    "ram_model":board.ram_model(),"ram_bank":board.ram_bank()
                })
            }
            Mapper::Cnrom(b) => json!({"kind":"cnrom","chr":b.chr_bank}),
            Mapper::Uxrom(b) => json!({"kind":"uxrom","prg":b.prg_bank}),
            Mapper::Axrom(b) => json!({"kind":"axrom","prg":b.prg_bank}),
            Mapper::Nrom(_) => json!({"kind":"nrom"}),
            _ => Value::Null,
        };
        if matches!(
            &bus.mapper,
            Mapper::Uxrom(_) | Mapper::Cnrom(_) | Mapper::Axrom(_)
        ) {
            registers["submapper"] = json!(self.submapper);
            registers["bus_conflicts"] = json!(bus.prg_conflicts);
            registers["conflict_profile"] = json!(match self.submapper {
                1 => "none",
                2 => "and",
                0 => "unspecified",
                _ => "unsupported",
            });
        }
        if let Some(name) = match bus.mapper.fixed_ram() {
            tetanes_core::mapper::FixedRam::Absent => Some("absent"),
            tetanes_core::mapper::FixedRam::Present => Some("fixed"),
            tetanes_core::mapper::FixedRam::Legacy => None,
        } {
            registers["ram_model"] = json!(name);
        }
        json!({
            "prg_8k":prg,"chr_1k":chr,"nametable_1k":nt,
            "mirroring":format!("{:?}",bus.mirroring()),
            "ram_writable":mem.prg_writable(0x6000),
            "chr_writable":mem.chr_pages()[0].is_writable(),
            "irq_pending":bus.mapper.irq_pending(),"registers":registers
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        let ppu = &self.deck.bus().ppu;
        let ppu_range = |start, end| (start..end).map(|a| self.ppu_peek(a)).collect();
        let cart = self.deck.bus().memory.region_ref(Src::PrgRam);
        Snapshot {
            rom_crc: self.rom_crc,
            mmc3_revision: self.mmc3_revision(),
            region: format!("{:?}", self.deck.region()),
            lxa: self.lxa_mask,
            phase: self.phase(),
            mesen_origin: self.mesen_origin,
            mesen_nmi_polling: self.mesen_nmi_polling,
            ppu_warmup: self.ppu_warmup(),
            pal_oam: self.pal_oam(),
            pad_wiring: self.pad_wiring(),
            cpu: self.cpu(),
            pads: self.pads(),
            mapper: self.mapper_info(),
            ppu: json!({"v":ppu.scroll.v,"t":ppu.scroll.t,"fine_x":ppu.scroll.fine_x,
                "write_inhibit":self.ppu_write_inhibit(),
                "latch":ppu.scroll.write_latch,"oam_addr":ppu.oamaddr,"mask":ppu.mask_bits.bits(),
                "vblank":ppu.status_in_vblank,"nmi":ppu.ctrl_nmi_enabled,"sprite0":ppu.status_spr_zero_hit}),
            ram: Box::new(*self.wram()),
            oam: ppu.oamdata[0..256].into(),
            palette: ppu_range(0x3f00, 0x3f20),
            nametables: ppu_range(0x2000, 0x3000),
            patterns: ppu_range(0, 0x2000),
            cart: cart.into(),
            exram: if self.mapper == 5 {
                self.deck.bus().memory.region_ref(Src::ExRam)[..1024].into()
            } else {
                Box::default()
            },
            chr_ram: if self.chr_ram {
                self.deck.bus().memory.region_ref(Src::Chr).into()
            } else {
                Box::default()
            },
        }
    }

    /// Return a bounded page of byte differences in a fixed order. Cartridge
    /// RAM uses physical offsets. PPU observations use the currently visible
    /// mappings, so bank switches and mirrors are represented explicitly.
    /// A CHR-RAM byte can therefore appear twice if visible. Off-bank CHR
    /// changes still appear in the physical chr_ram section. MMC5 adds
    /// a 1 KiB exram area with offsets relative to the dedicated RAM.
    pub fn diff_snapshot(
        &self,
        saved: &Snapshot,
        offset: usize,
        limit: usize,
    ) -> Result<Value, String> {
        if limit > 4096 {
            return Err("snapshot page limit exceeds 4096 changes".into());
        }
        if saved.rom_crc != self.rom_crc
            || saved.mmc3_revision != self.mmc3_revision()
            || saved.lxa != self.lxa_mask
            || saved.phase != self.phase()
            || saved.mesen_origin != self.mesen_origin
            || saved.mesen_nmi_polling != self.mesen_nmi_polling
            || saved.ppu_warmup != self.ppu_warmup()
            || saved.pal_oam != self.pal_oam()
            || saved.pad_wiring != self.pad_wiring()
            || saved.region != format!("{:?}", self.deck.region())
        {
            return Err("incompatible snapshot cartridge or hardware profile".into());
        }
        let now = self.snapshot();
        let mut counts = serde_json::Map::new();
        let mut changes = Vec::new();
        let mut total = 0usize;
        for (kind, base, prev, cur) in [
            ("ram", 0, &saved.ram[..], &now.ram[..]),
            ("oam", 0, &saved.oam[..], &now.oam[..]),
            ("palette", 0x3f00, &saved.palette[..], &now.palette[..]),
            (
                "nametable",
                0x2000,
                &saved.nametables[..],
                &now.nametables[..],
            ),
            ("pattern", 0, &saved.patterns[..], &now.patterns[..]),
            ("prg_ram", 0, &saved.cart[..], &now.cart[..]),
            ("chr_ram", 0, &saved.chr_ram[..], &now.chr_ram[..]),
            ("exram", 0, &saved.exram[..], &now.exram[..]),
        ] {
            if matches!(kind, "chr_ram" | "exram") && prev.is_empty() && cur.is_empty() {
                continue;
            }
            if prev.len() != cur.len() {
                return Err("incompatible snapshot memory layout".into());
            }
            let start = total;
            if prev != cur {
                for (addr, (&a, &b)) in prev.iter().zip(cur).enumerate() {
                    if a == b {
                        continue;
                    }
                    if total >= offset && changes.len() < limit {
                        changes.push(json!({"kind":kind,"addr":base+addr,"before":a,"after":b}));
                    }
                    total += 1;
                }
            }
            counts.insert(kind.into(), json!(total - start));
        }
        let next = offset.saturating_add(changes.len());
        Ok(json!({
            "offset":offset,"next":(limit>0 && next<total).then_some(next),"total":total,
            "counts":counts,"changes":changes,
            "before":{"cpu":saved.cpu,"pads":saved.pads,"mapper":saved.mapper,"ppu":saved.ppu},
            "after":{"cpu":now.cpu,"pads":now.pads,"mapper":now.mapper,"ppu":now.ppu},
            "mapper_changed":saved.mapper != now.mapper,"ppu_changed":saved.ppu != now.ppu
        }))
    }
}
