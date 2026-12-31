# Local changes to TetaNES core

FORGE6502 builds the source of [tetanes-core 1.0.0](https://crates.io/crates/tetanes-core/1.0.0)
from the crates.io archive with SHA-256
`36cc59c9090c75eb9fe4e80c8e7148143d4a2d2c3139af85627f25da2f46b38b`.
The archive identifies [upstream commit 515b40f](https://github.com/lukexor/tetanes/tree/515b40f50af02a0399aac0efc02f86c80e7bf015).
The [MIT](LICENSE-MIT) and [Apache 2.0](LICENSE-APACHE) licenses are copied
from the root of that revision. Upstream offers a choice of either license.

The vendored files contain the Rust sources, build script, original and
normalized manifests, README, changelog, cartridge metadata (`game_db.dat`)
and system colors (`ntscpalette.pal`). The normalized manifest omits upstream
benchmark and development targets and disables library self-tests. No ROMs,
games, recordings, test assets or third-party executables are included.

## SL-5020B ROM-only cartridges

The guarded NES 2.0 mapper 12:0 entry in `src/mapper.rs` and
`src/cart.rs` requires two 512 KiB ROMs with no WRAM. In
`src/mapper/m004_txrom.rs` the SL-5020B selector immediately maps
CHR A18 by PPU A12 after inversion. The board fixes counter revision
A, uses the MMC3 fetch timing in `src/ppu.rs` and retains the outer
latch on console reset. Other mappers omit the extra state field.
`src/bus.rs` implements the language bit as D0 high with open upper
bits, an explicit assumption. See the [model differences and independent
traces](../../benchmarks/outer-chr/README.md#model-differences).

## VRC4a ROM-only cartridges

For the qualified NES 2.0 mapper 21:1 profile,
`src/cart.rs` omits undeclared WRAM and `src/bus.rs` returns CPU open
bus for reads and peeks in the absent window. Other VRC headers keep
the previous WRAM allocation. The existing nine-bit CHR selectors,
A1/A2 decode and IRQ logic passed independent Mesen comparisons.
Old states containing the extra memory have an incompatible layout.

## MMC5 ROM-only cartridges

`src/mapper/m005_exrom.rs` latches the two upper CHR bits at each
selector write, maps the appropriate A or B set and retains the
visible set across checkpoint restoration. The scanline counter
observes consecutive nametable reads, including matches across an
idle interval. Console reset restores the final PRG vector page
and clears the upper selector without overwriting the CHR latches.
With extended attributes, background tiles select 4 KiB banks and
sprite banks still obey `$5101`. Buffered `$2007` reads outside the
frame see the normal CHR and nametable mapping. See the [blanking
checks](../../crates/forge-emulator/CARTRIDGE.md#mmc5-buffered-ppu-reads).
CPU ExRAM writes in modes 0 and 1
consult the in-frame signal. Invalid writes store zero to match
[Mesen 2.1.1](https://github.com/SourMesen/Mesen2/blob/2.1.1/Core/NES/Mappers/Nintendo/MMC5.h#L391-L397).
The physical value is uncertain. See the
rendering tests.

For mapper 5 with explicit NES 2.0 RAM sizes, `src/cart.rs` retains
zero external RAM. The mapper unmaps nonexistent PRG-RAM slots and
`src/bus.rs` returns open bus on those reads, write-only control
ports and disabled ExRAM reads. The 1 KiB internal ExRAM remains
separate. See cartridge tests and scope
for the supported ELROM sizes and comparisons with Mesen 2.1.1.

## MMC3 PRG RAM

The published core ignores writes to $A001. In `src/mapper/m004_txrom.rs`
this build stores bits 7 and 6 of the odd $A001–$BFFF register on standard
mapper 4. Disabled RAM is unmapped. Enabled RAM maps for reads and bit 6
inhibits writes. Bank updates reapply this configuration. `src/bus.rs`
returns the CPU open bus for reads and debugger peeks in the disabled
window. Mapper 4 submapper 1 (MMC6) uses the separate gates below.
The deterministic standard MMC3 $80 startup value preserves the
previous read/write mapping on power-up and in older checkpoints. Software
should explicitly initialize this register.

See [NESdev MMC3](https://www.nesdev.org/wiki/MMC3#PRG_RAM_protect_($A001-$BFFF,_odd)),
[Mesen 2.1.1 MMC3](https://github.com/SourMesen/Mesen2/blob/2.1.1/Core/NES/Mappers/Nintendo/MMC3.h)
and the FORGE tests. Run
`cargo test --locked -p forge-emulator --test mmc3` at the workspace root.
On upgrading the core, recheck both this behavior and saved-state compatibility.

## Debug observations

`src/cpu.rs` records the chosen vector in `irq`. Reading back the target
PC misidentifies an IRQ when both handlers share an address.
`src/cpu/instr.rs` marks a BRK hijacked by NMI. Probe can distinguish that
case from an ordinary BRK. The CPU also records the PPU coordinates before
vector entry and the start, first write and last write cycles of an OAM
transfer, along with any interleaved DMC reads. These observations expire
after the instruction and are excluded from serialization. The measurements
add no bus reads or emulated cycles.

## Vector coordinates under DMA

`src/cpu.rs` records the PPU position seven clocks before completion
of an external vector. When DMA happens during entry, it projects the
position from the observed CPU and PPU master clocks before any NMI
clock synchronization. It uses the measured PPU motion to account
for a possible skipped dot on NTSC. It never clocks the devices a
second time. The 172 timing controls
check CPU, bus, video and audio results before and after the change.

## Dendy divider

In `src/cpu.rs` DMA and `src/bus.rs` reset used two copies of the first
half-cycle duration. This works for NTSC (6 + 6) and PAL (8 + 8), but
shortens Dendy cycles to 14 master ticks. Using the configured second
half-cycle restores 7 + 8 as in the ordinary read path. See the
[clock reference](https://www.nesdev.org/wiki/Cycle_reference_chart)
and regional regression.

## PAL DMA halt timing

The Ricoh 2A07 waits for an instruction fetch before halting the CPU for a
pending DMA transfer. The published core also halted on operand and data
reads. In a PAL controller loop this allowed DMC sample fetches to shift
the controller twice. In `src/cpu.rs`, the opcode read now identifies itself
to `read_cycle`. A pending halt on PAL stays pending through other CPU
reads. The existing PAL check at the first interrupt dummy fetch remains
in place. NTSC and Dendy still allow halting on any CPU read.

See [NESdev APU DMC](https://www.nesdev.org/wiki/APU_DMC),
[controller reading](https://www.nesdev.org/wiki/Controller_reading),
the port and timing tests
and the validation notes.
This addresses the observed collision. Exact cancellation, mapper-initiated
DMA and every alignment of an interrupt with a DMC fetch remain unverified.


## DMC programming on reset

`src/apu/dmc.rs` keeps the NTSC `$4010` control latch and direct DAC
bit zero across a console reset. The first expiry keeps its original
phase. The host clears the latches before reset when emulating Mesen's
startup convention. Other regions and power-on behavior are unchanged.
See the NTSC evidence and limits.

## DMC reader stop timing

In `src/apu/dmc.rs`, clearing `$4015` D4 while a sample is active
now stops the reader on the following APU cycle. A single-byte
non-looping transfer completing one APU cycle before the shifter
reloads can also request a halt that gets canceled. The countdown
defaults to zero on older states. Reset clears it and the initial
load delay. In `src/apu.rs` both countdowns advance on each CPU
clock, including when the PCM mixer ends a block.

The named MessagePack writer in `src/fs.rs` now omits `stop_delay`
when the reader has no pending stop. Writing an explicit zero grew
each older DMC record by 12 bytes, changing the re-saved state CRC.
The decoder accepts absent and explicit zero fields. A pending
countdown of one through three clocks remains explicit. The
checkpoint tests
cover both representations and retained legacy PCM.

`src/bus.rs` cancels a pending request through the halt cycle, before
the dummy read. The halt remains visible if it started on a read. A
write on that cycle prevents it. `src/cpu.rs` keeps the serial port
asserted through a canceled standalone halt so retrying a controller
read does not advance the pad twice. See
[the observations and limits](../../crates/forge-emulator/BUS.md#aborted-dmc-transfers)
and [NESdev](https://www.nesdev.org/wiki/DMA#Bugs).

## Preserve DMC requests arriving on the initial OAM halt

In `src/cpu.rs`, the first DMA cycle now calls `start_dma_cycle`, just
like subsequent cycles. It consumes the existing halt before the cycle
starts. If the APU requests a DMC refill at the end of that cycle, the
new halt flag survives. Clearing the flag afterwards allowed DMC to
take the first OAM read slot two cycles too soon. The change does not
alter the regional halt eligibility check or DMC timer configuration.

The calibration and replay tests
cover the initial halt collision, the `$FFFF` to `$8000` sample boundary,
switchable PRG, OAM byte order and both MMC3 and DMC interrupts.
See measurements,
[NESdev DMA](https://www.nesdev.org/wiki/DMA) and
[Mesen's halt order](https://github.com/SourMesen/Mesen2/blob/2.1.1/Core/NES/NesCpu.cpp#L303-L339).

## DMC register overlap

During a standalone DMC halt on a CPU read in `$4000–$401F`, the
internal decoder can select `$4015`, `$4016` or `$4017`. The sample's
low address bits select the register. `src/cpu.rs` now resolves the
internal effects and performs the external fetch in a single cycle.
Continuous controller selection advances once when the CPU resumes.
The optional transfer record carries the external byte and, for
these cases, the internal decode and DMC latch result. Neither the
state format nor the number of emulated bus cycles changes.

See [Probe's collision notes](../../crates/forge-emulator/BUS.md#dmc-reads-that-also-decode-an-internal-register)
for digital assumptions, unsupported cases and independent measurements.
The 63-case regression
includes frame IRQ clearing, same-controller holds, cross-controller
reads and PAL negative controls.

## CPU bus observation and discarded reads

`src/cpu/transfers.rs` defines a bounded, instruction-local cycle log.
The host allocates it only when capture is enabled. `src/bus.rs` and
`src/fs/v3.rs` omit the recorder from checkpoints. `src/cpu.rs` records
the original CPU addresses, access classes, returned or supplied bytes
and cycle stamps in the read, write and DMA paths. A held controller
line during a DMA stall repeats the last halted byte without performing
another read. Logical data breakpoints keep their existing semantics.

In `src/cpu/instr.rs` the discarded stack cycle for JSR, PLP, RTI and RTS
now reads $0100 OR S. The last RTS read uses the pulled return address
before increment. These changes correct addresses without adding cycles.
The selected $AB LXA mask now applies during instruction execution so
an immediately following interrupt pushes the observed status byte.
The default core mask remains $FF if the host supplies none. FORGE
sets $EE unless explicitly changed and validates its checkpoint tag.

See [direct and independent comparisons](../../crates/forge-emulator/BUS.md#evidence)
and the ROM tests.


## Standard controllers

In `src/input.rs` a falling strobe latches each joypad's eight buttons.
Host button changes while the strobe stays low no longer rewrite a report
already being shifted out. High strobe reads the current A button. Legacy
states without a latched byte retain live reads until the next falling
edge. This also applies to the conversion in `src/fs/v3.rs`.
The two-port comparison checks
contact changes during a serial report and checkpoint replay.

## MMC3 A12 filter

`src/mapper/mmc3.rs` accepts a per-board A12 low interval. Standard mapper
4 and MMC6 use three M2 clocks in `src/mapper/m004_txrom.rs`.
Other mapper numbers keep the upstream four-clock threshold.
MC-ACC uses the divider below. `src/ppu.rs` presents the
background tile address on the idle dot at the start of a visible line
for mapper 4. A shortened NTSC pre-render line omits this pulse.
The bus address can affect IRQ counting without a memory transfer.
The regional measurements
compare both background pattern tables, power-on fields and startup
phases against Mesen. Mapper time still advances once per CPU cycle.

Mapper 4 now sees the first sprite pattern address at
dot 261, after the two preceding garbage fetches. The core still fetches
the two pattern bytes together. Other boards retain the old dot. The
split comparison
checks NMI and IRQ entry timing in three Beacon Bay cartridges.

## Optional NMI polling control

`src/cpu.rs` exposes a nonserialized `mesen_nmi_polling` flag and
`src/cpu/instr.rs` checks it on taken branches that remain on one page.
The default preserves TetaNES polling. The optional mode reproduces
Mesen 2.1.1 polling for NMI and leaves IRQ polling unchanged. The FORGE
host sets it after power, reset and restore. The host also supplies a
separate PPU and DMC startup convention. See the
timing experiments.

## Audio checkpoint history

`src/apu/band_limited.rs` exposes the pending step responses, integrator
level and sub-sample position. It also supports preparing a restored copy
with a matching buffer length, a valid fractional offset and finite input.
The copy uses the live synthesizer's rate and kernel. The FORGE host
validates sample ranges and stores this data with the last and pending
PCM frames for exact replay.

On soft reset `src/apu.rs` resets the filter history and mixer baseline
and clears pending audio. `src/apu/band_limited.rs` clears the fractional
position, timed steps and integrator while retaining the rate and
kernel. This prevents pre-reset DAC changes from replaying on the new
block clock. Loading a checkpoint preserves its captured history. See
the reset checks.

The same file uses 32 fractional bits in the sample position and rate.
At 44.1 kHz a 20-bit fraction dropped 935 NTSC samples in ten minutes.
Q32 reduced the observed difference to one sample. This changes rendered
PCM checksums. It leaves the CPU, DMC timer, DMA and PPU clocks alone.
The largest FORGE block at the current sample rate advances the signed
64-bit accumulator by less than 2⁴¹. See the sample-count comparison.

## CPU-side PPU registers

`src/ppu.rs` and `src/bus.rs` keep internal sprite fetches from driving
the CPU latch. Status reads replace the top three bits. Reads of palette
RAM through PPUDATA, including debugger peeks, expose six stored bits
with the grayscale mask and two open-bus bits. Only a real read refills
the hidden buffer from the underlying nametable. OAMDATA reads during
rendering now follow evaluation and the eight-dot sprite fetch sequence.

A four-frame decay model tracks the three independently driven groups
of latch bits. The CPU cycle immediately after a PPUDATA read cannot
perform another effective read in this model. Both fields have defaults
when an older save omits them. These approximations are tested against
specific Mesen 2.1.1 traces. See I/O measurements
for the physical limitations, regressions and independent checks.

## CPU data bus

`src/bus.rs` keeps the external bus latch across internal `$4015` reads
and supplies the undriven bit 5. `src/input.rs` supplies D5–D7 from
the current data bus for both standard NES-001 controller ports.
Peeks use the same high bits. Independent traces
cover page-crossing indexed reads, a jump through `$4015` and controller
reads stalled by DMC. Other console variants can have different pull-ups.

## Controller port wiring

`src/input.rs` keeps NES-001 as the default. The optional `pad_wiring`
setting changes undriven port 1 bits to include D2 for the NES-101
or D3 and D4 for both Famicom profiles. Port 2 always leaves D5–D7
undriven. Both peeks and reads use these masks. Normal NES-001 saves
omit the field to retain compatibility.

In `src/cpu.rs`, the same mask selects the contribution from the PRG
bus during simultaneous DMC and controller accesses. Original RF
Famicom wiring also clocks repeated dummy reads. When a refill decodes
the same input register, the first halt follows Mesen 2.1.1's
suppressed clock convention. [Independent comparisons and
limits](../../crates/forge-emulator/IO.md#controller-port-wiring)
cover both Famicom profiles with two standard digital pads.

## Cartridge reset and NES 2.0 mirroring

In `src/mapper/m001_sxrom.rs` soft reset leaves ordinary mapper 1
submapper 0 bank and serial registers alone. Mapper 155 retains the
published core behavior. In `src/mapper/m004_txrom.rs`, mapper 4
submappers 0 through 4 keep their bank and counter registers on soft
reset. The pending CPU IRQ clears and the board clock advances normally.
Hard reset is unchanged. See the Mesen comparison
and regression.

Mapper 4 submapper 2 ignores even writes to `$A000–$BFFF` for hard-wired
mirroring. The FORGE wrapper selects the A or B/C IRQ profiles. See the
[NES 2.0 submapper table](https://www.nesdev.org/wiki/Submapper#004:_MMC3),
header tests and the
Mesen discrepancy.

## MMC6 and MC-ACC

For 004:1 with an explicit 1 KiB PRG RAM declaration, `src/cart.rs`
allocates one physical 1 KiB page. `src/mapper/m004_txrom.rs` maps
it into four mirrors at `$7000` and leaves `$6000` unmapped. The
`$8000` master bit and both `$A001` permission pairs start clear.
`src/bus.rs` handles reads, peeks and writes at 512-byte granularity,
including DMA. The MMC6 applies the calibrated MMC3C fetch timing in
`src/ppu.rs`. Previously it used the generic timing assigned to
other mapper numbers. Old 8 KiB saves are incompatible with exact
1 KiB declarations. RAM evidence and software disagreements
document the underlying board assumptions.

For 004:3 the TxROM register file adds an optional MC-ACC divider,
serialized only on this board. It stores the last A12 level and the
phase of the next falling edge. `$C001` resets the phase and sets
reload pending. `src/mapper/mmc3.rs` now separates edge detection
from applying the common IRQ counter rule. The core keeps the Acc
revision on state restore and keeps divider phase on console reset.
The wrapper rejects older 004:3 states without divider information.
MC-ACC diagnostics
cover individual edges, repeated levels and unresolved physical details.
The regional comparison
covers 144 interrupt pairs and six console resets.

## Physical call history

`src/debug.rs` and `src/cpu.rs` track return-slot lifetimes across
8-bit SP wrap. The recorder treats explicit stack reassignment as a
heuristic and evicts entries whose bytes are overwritten by a later
push. It retains the observed instruction index and the mapping of
the caller, destination and original return. The pushed PC and status
bytes are read directly from work RAM without extra CPU bus access.
These debug-only fields are separate from the emulated hardware and
are absent from disk states. `src/bus.rs` supplies a default origin
for the internal dummy test record. See the Mesen checks
and [Probe limitations](../../crates/forge-emulator/PROBE.md#calls-and-stack-ram).

The observer in `src/cpu.rs` also compares the original CPU interrupt
poll to the eventual vector. When IRQ was initially selected and the
NMI vector won during entry, the debugger records
`CallOrigin.irq_hijacked`. It remains clear when NMI already had
priority at the poll. This field affects only the call history.
The paired controls
cover 45 IRQ races at three regional timings.

## Discrete mapper writes

`src/bus.rs` applies an AND between the CPU's value and the currently
mapped PRG-ROM byte for explicit NES 2.0 submapper 2 on mapper 2, 3 or
7. Both writes of an RMW instruction use the mapping present on that
cycle. The recorder exposes the ROM contribution as `prg_drive`.
`src/mapper.rs` clears the conflict rule when installing a bare board.
The cart header supplies it on load. Snapshots retain the flag and
older payloads default to false. FORGE checks that the saved wiring
matches the cartridge. Independent tests
include both writes, bank changes, AxROM screen selection and both reset
paths in three regions.

`src/mapper/m007_axrom.rs` starts ordinary boards on a single CIRAM
screen even before the first bank write. The zero power-on latch
selects screen A. This convention covers submappers 0–2 without a
four-screen declaration. Console reset preserves the latch.
The power-on tests
cover both horizontal and vertical header flags in three regions.

## MMC1 serial reset on consecutive writes

In `src/mapper/mmc1.rs`, a second write one CPU clock after another
still resets the serial buffer and sets both PRG mode bits when D7
is set. Only D0 shifting is inhibited. Each write refreshes the
inhibit counter. This fixes INC of `$7F` following a partial transfer.
The original shift state fields remain serializable without a layout
change. See the serial regression and Mesen checks.

## MMC1 cartridge RAM

`src/mapper/m001_sxrom.rs` adds a board wiring tag to select the
PRG-RAM page for standard NES 2.0 SOROM and SXROM declarations.
An absent chip and a disabled chip both release the data bus.
`src/bus.rs` applies this to CPU and DMA reads and debug peeks.
The page mapping prevents writes. `src/mapper.rs` reports unsupported
explicit layouts instead of aliasing them onto one page.

The existing fixed layout remains the serialization default.
The MMC1 tests and limitations
cover mixed volatile and battery-backed RAM, state migration,
the outer PRG-ROM selector and the 4 KiB CHR register approximation.

## CPU-visible cartridge RAM

`src/mapper.rs` and the NROM, UxROM, CNROM, TxROM and AxROM mapper
modules carry the cartridge's fixed RAM wiring into page-table rebuilds.
An explicit no-RAM window releases the CPU bus, including after MMC3
register writes. UxROM, CNROM and AxROM now connect declared 8 KiB
chips and legacy battery RAM at `$6000`. The save-file byte order and
backing lengths are unchanged. The cross-emulator tests
describe coverage, legacy snapshot migration and fallback behavior.

`Cpu::mesen_clock_sync` preserves the one-master-tick PPU offset when
`Bus::clock_sync` rebases clocks in the Mesen startup profile. Native
behavior still catches up the coincident dot. The flag is derived from
the existing checkpoint origin after load and after both reset kinds.
See the three-region clock comparison.

On PAL, `Ppu::clock_pal_refresh` advances OAMADDR every second dot
during scanlines 265 through 310 regardless of rendering. The alternate
`mesen_pal_oam` field preserves a comparison model with evaluation,
an aligned cursor after a Y miss and a dot 257–319 reset. It is omitted
when false. See software controls and collision limits.

`Cpu::oam_cpu_writes` is optional, non-serialized storage for the
old-value write and final write of a single instruction to OAMDATA
or its mirrors. The PAL profiler installs it for a bounded measurement
and drains it after each instruction. The bus address, value, CPU
clock, PPU line, dot and refresh condition are observed just before
the register write. DMA retains its separate transfer log. These
observations leave logical breakpoints and the optional physical
bus ring independent. See boundary captures.

The PAL counter profile omits the 2C02 pre-render copy over sprites
0 and 1. Applying it to the 2C07 refresh cursor destroys those sprites
even after a complete DMA at OAMADDR zero. The other profiles retain
their existing behavior. See OAM at pre-render.

`Ppu::mark_sprite` clips visible X positions before converting to dots.
Dot 256 occupies coverage slot zero. Drawing the final column does
not set sprite-0 hit. `sprite_coverage` and `restore_sprite_coverage`
project and rebuild the active sprite slots during a debugger restore.
Their positions and patterns are already included in a PPU snapshot.
The vendor state format stays unchanged. See pixel observations.
