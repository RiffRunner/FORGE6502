# AXIOM hardware library

The original AXIOM modules use [0BSD](../LICENSES/0BSD.txt). You can include them in commercial games without attribution. Run `forge doc license` for the full terms.

The compiler embeds ten original AXIOM modules. Include each once at file scope.
Use `forge doc` followed by an include path, such as `forge doc std/vram.ax`,
to read its implementation offline. Lantern Line
is a playable MMC3 example. The modules use AXIOM calling conventions and make
no assumption about CC65's software stack, zero page or frame loop.

| Include | Dependencies | Purpose |
| --- | --- | --- |
| `"std/nes.ax"` | None | Reset, PPU, OAM, two controllers and frame handoff |
| `"std/sprites.ax"` | Include `"std/nes.ax"` first | Signed clipping, counted metasprites, stale slot hiding and collision tests |
| `"std/vram.ax"` | Include `"std/nes.ax"` first | Bounded nametable and attribute writes |
| `"std/vram_burst.ax"` | Include `"std/nes.ax"` and `"std/vram.ax"` first | Optional, faster uploads when the queue is full |
| `"std/frame.ax"` | Include `"std/nes.ax"` and `"std/vram.ax"` first | Complete NMI for OAM, queued VRAM and scroll with no custom hooks |
| `"std/mmc3.ax"` | Standard MMC3 cartridge | PRG, CHR, RAM protection and mirroring |
| `"std/sl5020b.ax"` | Mapper 12 submapper 0 | Select outer CHR halves for the MMC3A-compatible inner mapper |
| `"std/vrc4a.ax"` | Mapper 21 submapper 1 | Bank 256 KiB PRG and 512 KiB CHR with bounds checks |
| `"std/mmc3_pages.ax"` | Include `"std/nes.ax"` and `"std/mmc3.ax"` first | Load 1 KiB graphics pages from PRG ROM while blanked |
| `"std/mmc3_irq.ax"` | Include `"std/nes.ax"` and `"std/mmc3.ax"` first | One horizontal scroll split per rendered NTSC frame |

## Start with a frame loop

This NROM example fills an empty nametable and polls the controllers. Supply
your own CHR tiles and palette to display artwork.

```text
target nes { mapper = nrom prg = 32KiB chr = 8KiB }
include "std/nes.ax"
include "std/vram.ax"

@nmi fn display() {
    if nes_nmi_begin() {
        vram_flush()
        nes_nmi_end()
    }
}

@reset fn boot() {
    nes_boot()
    vram_reset()
    nes_fill($2000, 0, 1024)
    nes_palette(0, $0F)
    nes_video_on()
    loop {
        nes_wait()
        nes_poll()
        if (nes_pressed1 & NES_A) != 0 {
            vram_put($2100, 1)
        }
        nes_publish()
    }
}
```

### Ownership of a frame

1. Call `nes_boot()` once from reset. It disables rendering, frame IRQ, DMC and
   APU channels, waits for two fresh VBlank flags, then clears the OAM shadow
   to `$FF` and initializes the control, scroll and input state. Game RAM and
   nametables need their own initialization. Call `vram_reset()` when using the
   queue. The reset sequence targets [NTSC PPU startup](https://www.nesdev.org/wiki/PPU_power_up_state).
2. While `nes_pending == 0`, foreground owns the OAM shadow, queue, scroll and
   any game data that the handler reads inside its `if nes_nmi_begin()` block.
   Prepare an entire frame. `nes_video_on()` publishes the first frame and
   enables NMI. Use `nes_publish()` for subsequent frames.
3. Publication sets the one-byte `nes_pending` flag. Leave shared fields
   untouched until `nes_wait()` returns. It returns immediately if no work is
   outstanding. A missing NMI handler or a missing `nes_nmi_end()` can hang a wait.
4. A custom NMI handler calls `nes_nmi_begin()` once. It advances the wrapping
   `nes_frame` counter even if foreground is late. Without a publication it
   returns false and skips DMA and PPU writes. On true it resets the address
   latch and OAM address and starts [OAM DMA](https://www.nesdev.org/wiki/DMA).
   Run optional `mmc3_nmi_chr` and `vram_flush` here. For an MMC3 scroll split
   follow [the split handler](#one-mmc3-scroll-split) below. Otherwise end exactly once with
   `nes_nmi_end()`, which restores [scroll](https://www.nesdev.org/wiki/PPU_scrolling),
   PPU control and mask, then releases the buffers. The optional `std/frame.ax`
   handler performs all these steps directly.
5. For bulk updates, wait for the preceding frame, then call `nes_video_off()`.
   It publishes one final frame, waits for NMI to turn off rendering and NMI,
   and returns true. When already off it succeeds immediately. Stage new state
   while blank, then use `nes_video_on()` again.

`nes_boot()` discards a stale VBlank flag and counts two fresh edges with
one loop. [Reading PPUSTATUS at the wrong dot](https://www.nesdev.org/wiki/PPU_programmer_reference)
can suppress the flag. A loop polling every 11 or 13 cycles can repeat
that alignment indefinitely on a 35,464-cycle Dendy frame. The counter
changed the missed-edge period to 19 cycles at `-O2` and 17 at `-O3`
in the measured Cloudwake builds. Startup can take an extra frame or two
when a poll misses an edge. Use NMI for regular gameplay.

`nes_video_on`, `nes_publish` and `nes_video_off` return false on a pending
frame. Enabling twice or publishing when off also fails. Direct access to the
shared bytes or PPU ports can bypass these guards. Keep a single foreground
producer and a single NMI consumer. Do not call foreground helpers from IRQ
or NMI. The compiler allocates function arguments statically.

## Display and input

Foreground display helpers return `bool`. A rejected call makes no display
change. The first two write immediately and require `nes_running == 0`, even
if a running game has staged a mask of zero. Other helpers stage a change
and require `nes_pending == 0`.

| Function | Contract |
| --- | --- |
| `nes_fill(to, value, size)` | Write 1–4096 copies of a byte inside `$2000–$2FFF`. The entire span must fit. Mirroring still applies. |
| `nes_palette(slot, color)` | Slot 0–31, color 0–63. Palette aliases apply. Use `$0F` for black. The routine leaves palette space via `$3F00` to avoid the [PPU erratum](https://www.nesdev.org/wiki/Errata). |
| `nes_scroll(x, y)` | Two `u16` coordinates in 0–511 and 0–479. Splits into nametable bits and offsets at 256 and 240 pixels. |
| `nes_patterns(background, sprites)` | Each selects table 0 or 1 for 8×8 tiles. Both default to 0. |
| `nes_layers(mask)` | Stage all PPUMASK bits. Default `$1E` displays both layers and their left edges. |
| `nes_sprite(slot, x, y, tile, attr)` | Slot 0–63. Visible top-left Y 1–239 becomes hardware Y minus one. Attribute bits 2–4 are cleared. |
| `nes_hide(slot)`, `nes_clear_oam()` | Hide one sprite or reset all 256 shadow bytes to `$FF`. |

Call `nes_poll()` once per logical update. Read `nes_pad1` for current buttons,
`nes_pressed1` for rising edges and `nes_released1` for falling edges. The
second port uses suffix `2`. Each poll takes three full eight-bit samples on
both [standard controllers](https://www.nesdev.org/wiki/Standard_controller).
Each port independently takes the matching pair or retains the prior value
when all three differ. Keep DMC off during polling. Repeated sampling alone
cannot guarantee correct [DMC interaction](https://www.nesdev.org/wiki/Controller_Reading).

| Constant | NES_A | NES_B | NES_SELECT | NES_START | NES_UP | NES_DOWN | NES_LEFT | NES_RIGHT |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Mask | `$80` | `$40` | `$20` | `$10` | `$08` | `$04` | `$02` | `$01` |

## VRAM queue

`VRAM_LIMIT` is 12 payload bytes. `vram_count` is the used portion.
Each foreground call below returns false if a publication is pending. Invalid
destinations and groups that do not fit are rejected before any bytes are
appended. Handle failure by publishing a completed batch and retrying after
`nes_wait()`, or by correcting invalid inputs.

| Function | Operation |
| --- | --- |
| `vram_reset()` | Initialize or discard the unpublished batch. |
| `vram_put(to, value)` | One byte at `$2000–$2FFF` including attributes. |
| `vram_copy(to, from, size, down)` | Copy 1–12 bytes from a `ptr8` in mapped PRG. Set `down` for a column. Rows cannot cross column 31 and columns cannot cross row 29. |
| `vram_metatile(to, tile)` | Place a square of four tiles with source offsets 0, 1, 16 and 17. Both the 16×16 pattern grid and 32×30 nametable must contain it. |

`vram_copy` requires the source to fit inside one 8 KiB CPU window between
`$8000` and `$FFFF`. The caller provides a readable array of at least `size`
bytes and maps the correct bank through the call. The queue copies payloads
into RAM, so the bank is free to change on return. `vram_flush()` consumes
entries in order in NMI, writing both address bytes and the data byte per
entry. It clears the queue and drops an invalid count above 12. No pointers
are followed by the interrupt.

### Optional full queue upload

For games that frequently publish 12-byte batches, include `"std/vram_burst.ax"`
and replace the NMI call to `vram_flush()` with `vram_flush_burst()`. All
foreground calls stay the same. A full queue uses 12 straight-line groups
of PPU writes. Other lengths go through the ordinary queue handler.

In the paired NTSC test, this adds
244 PRG bytes and no RAM at `-O2`. A full call including JSR and RTS took
324 cycles versus 635 for the loop. Short and empty batches cost 28 more
cycles each. Profile the actual mix of batches and budget for the
11-entry case too. With the optional routine, 11 entries took 612 cycles,
longer than 12 entries. Signal strip
shows both handlers in the same cartridge.

### Optional complete frame service

For an application that only needs DMA, the VRAM queue and scroll, replace
the custom `@nmi` block with one additional include. Keep the same reset
and foreground publication sequence.

```text
include "std/nes.ax"
include "std/vram.ax"
include "std/frame.ax"
```

`std/frame.ax` supplies `@nmi fn nes_frame_service()`. It owns the NMI
vector. Defining a second NMI is a compile-time error. It has no hooks
for bank changes or audio. Keep the split API when your game needs them.
The service uses the compiler's regular stack-based register saves.

It tests each group of four entries once, then handles the exact prefix
of a partial group. Address and data writes retain queue order. A corrupt
count over 12 clears the queue without reading it or changing `vram_read`.
The cursor represents the completed transfer at handoff. An idle NMI
increments `nes_frame` without touching unpublished work. Stop and restart
follow the same contract as the custom handler.

In the NROM test,
the complete service took 964 cycles for 12 entries and 55 for an idle NMI.
The separate count sweep reached 965 cycles. Include the DMA alignment
cycle when budgeting. The linked test ROM used 545 extra PRG bytes over the basic split handler
and no additional RAM. This is a measured tradeoff on that program.

## SL-5020B with 512 KiB of both ROMs

```text
target nes { mapper = sl5020b nes2 = true submapper = 0 prg = 512KiB chr = 512KiB mirroring = vertical }
include "std/mmc3.ax"
include "std/sl5020b.ax"

@reset fn start() {
    if !mmc3_init(64,256) { loop {} }
    mmc3_horizontal(false)
    sl5020b_select(false,true)
    if !mmc3_chr(2,255) { loop {} }
    loop {}
}
```

This is an MMC3A-derived **mapper 12 submapper 0** with an extra CHR latch. The two arguments to `mmc3_init` describe 64 PRG banks and the 256 inner CHR pages. The example selects page 511 for PPU address $1000. `sl5020b_select(low,high)` makes one immediate write to $4132. Pass `true` for PPU $0000–$0FFF or $1000–$1FFF respectively to add 256 to that table's bank numbers. The assignment follows PPU A12 even in the inverted layout.

Always set both bits after reset. Change while blanked or in a single VBlank owner. The normal `mmc3_chr` helpers choose mode 0. For an inverted layout use explicit inner register writes and maintain a consistent selector shadow. Keep `@switch` calls in PRG mode 0. This board has no PRG RAM. Its outer register is absent on a standard MMC3. See `forge doc cartridges` for the Lite limits.

## VRC4a

~~~ax
target nes { mapper = vrc4a nes2 = true submapper = 1 prg = 256KiB chr = 512KiB mirroring = vertical }
include "std/vrc4a.ax"

@reset fn boot() {
    vrc4a_init()
    if !vrc4a_chr(0,511) { loop {} }
    loop {}
}
~~~

Keep initialization and the library in the final bank at $E000. The library validates the mapper at compile time. Initialization disables the mapper IRQ, selects mode 0 and vertical mirroring, maps PRG slots 0 and 1 to banks 0 and 1 and starts with the first eight 1 KiB CHR pages.

* `vrc4a_chr(slot: u8, page: u16) -> bool` writes the low four and high five selector bits in slots 0 through 7. Page 256 sets bit 4 of the high register. Writing a lower page clears it. Use these foreground helpers while blanked. During rendering, stage values and have NMI commit both halves for each slot.
* `vrc4a_prg(slot: u8, page: u8) -> bool` selects an 8 KiB bank at $8000 or $A000. The helpers check indices against the compiled cartridge geometry before writing. Use `@switch(vrc4a_bank_8000)` for code in the first slot and `@switch(vrc4a_bank_a000)` in the second. Maintain the correct shadow when making raw writes.
* `vrc4a_horizontal(enabled: bool)` chooses horizontal or vertical CIRAM mirroring.

The VRC4a uses CPU A1 and A2 for register selection. Other [VRC revisions](https://www.nesdev.org/wiki/VRC2_and_VRC4) have different wiring. Actual Lite firmware support for pages 256 through 511 is unconfirmed.

## Standard MMC3

Keep startup and interrupt code in the last fixed `$E000–$FFFF` bank.
Initialize before enabling NMI. `mmc3_init(prg, chr)` takes a `u8` count of
8 KiB PRG banks and a `u16` count of 1 KiB CHR banks. Supply actual sizes,
both powers of two, 4–64 and 8–256 respectively. It rejects invalid sizes,
disables mapper IRQ, selects PRG and CHR mode 0, maps PRG banks 0 and 1
and maps the first 8 KiB of CHR linearly. For 64 KiB PRG and 16 KiB CHR
call `mmc3_init(8, 16)`.

* `mmc3_prg_8000(page)` and `mmc3_prg_a000(page)` return false for a bank out
  of range. Inspect `mmc3_bank_8000` and `mmc3_bank_a000` for the last
  successful choices. Keep executing code, return sites and live ROM pointers
  mapped throughout a change.
* `mmc3_chr(slot, page)` takes R0–R5 and a 1 KiB page. R0 and R1 cover 2 KiB
  each and require an even page. R2–R5 cover 1 KiB each. The foreground
  routine and NMI-only `mmc3_nmi_chr(slot, page)` reject invalid choices.
  Use foreground CHR changes during blank. Assign a given slot to one writer
  while rendering.
* `mmc3_horizontal(true)` selects horizontal mirroring and false selects
  vertical. `mmc3_ram_enable(true)` enables read/write PRG RAM, false enables
  read-only access and `mmc3_ram_disable()` disables it. These writes require
  a board wired for the corresponding [MMC3 registers](https://www.nesdev.org/wiki/MMC3).
  MMC6 and four-screen control are outside this API. For a scanline IRQ,
  add [the optional split module](#one-mmc3-scroll-split).

The foreground masks IRQ for bank writes and stores the selector shadow
**before** writing `$8000`. The NMI routine restores that shadow to `$8000`
after writing `$8001`, so an interrupted foreground data write still reaches
the intended register. At rest the selector is 6. Leave all bank selection to
this protocol, including any custom interrupts or trampolines. See the
[MMC3 interrupt discussion](https://www.nesdev.org/wiki/Programming_MMC3).

## MMC3 compressed pages

Include `std/nes.ax`, `std/mmc3.ax` and `std/mmc3_pages.ax` before the
generated graphics module. On a 512 KiB mapper 4 board with CHR RAM,
start with `nes_boot()` and a successful `mmc3_init(64,8)`. Use mode 0 for
both PRG and CHR. Keep CHR slots linear and the penultimate PRG bank
mapped at `$C000`. Run foreground code from a fixed PRG bank. Leave
DMC disabled during transfers for the reported timing.

~~~text
// "horizon" comes from horizon.chr and the generated assets/horizon.pages.ax.
if !nes_video_off() { stop() }
if !horizon_upload(256,0) { stop() }
if !nes_video_on() { stop() }
~~~

Before calling `nes_video_off`, wait until `nes_pending` is zero. This
method can wait for the next interrupt. The display stays off between
calls. Each upload takes a `u16` logical page and a `u8` slot in 0–7.
The destination is PPU address `slot * 1024`. Wait to re-enable the
display until all required pages, palettes and nametables are complete.
Use a frame handler with `nes_nmi_begin` and `nes_nmi_end`. A complete
1 KiB upload exceeds the NTSC VBlank budget even for literal data.

Out-of-range pages and slots, mismatched initialization and live or
pending frames return false before changing hardware. Valid requests
restore the `$8000` mapping and leave the selector on R6. They reset
PPUCTRL to zero while blanked and leave PPUADDR advanced. `nes_nmi_end`
restores the staged camera and control registers on the next publication.
Keep direct writes and mapper changes outside these operations.

The runtime trusts the build-time checked directory and packet data in
PRG ROM. Calling the internal decoders with arbitrary memory, changing
the physical bank mappings independently, or modifying the streams can
produce partial uploads. Use `forge assets ... --verify` before building.
The generated entry is the public interface.

## Resource and timing limits

Minimal loops built with `-O2 --opcodes stable` used the following totals,
including vectors, startup, polling and interrupt code. Parameters are
included in zero page. Extra game declarations and alignment can change the
layout. Inspect `forge build --json` and the generated map for your program.

| Program | Zero page bytes | RAM bytes outside zero page and stack | PRG bytes |
| --- | ---: | ---: | ---: |
| NROM with `nes` | 37 | 262 | 1,407 |
| NROM with `nes` and `vram` | 52 | 298 | 2,233 |
| MMC3 with all three | 69 | 298 | 2,796 |

The fixed reservation is `$0200–$02FF` for `nes_oam`. Other RAM uses ordinary
allocation. Three 12-byte queue arrays each stay within one page. Reserve
`$00E0–$00FF` for compiler scratch and page 1 for the hardware stack. The
library has no private allocator. Avoid overwriting the `nes_`, `vram_` and
`mmc3_` scratch, parameter and state symbols from native code.

The 12-byte cap bounds the queue work. Measure the entire handler after
adding mapper work, audio, checks or other calls. The example evidence
records observed NTSC emulator timings including DMA and RTI. Physical
cartridges, PAL and Dendy timing remain unverified.

## Signed sprites and metasprites

Include `std/nes.ax` followed by `std/sprites.ax`. The Pollen Post example
has a complete controller loop, a score display and a measured alternative implementation.

```text
include "std/nes.ax"
include "std/sprites.ax"

rom bee: [u8; 17] = incbin("art/bee.meta")

fn paint_bee(x: i16, y: i16) -> bool {
    if !sprites_begin() { return false }
    if !sprites_draw(addr(bee),len(bee),x,y) {
        sprites_reset()
        return false
    }
    return sprites_end()
}
```

All these functions are for foreground use. Call `sprites_reset()` after
`nes_boot()`. Build and close the first frame before `nes_video_on()`. For
each later frame, wait for `nes_wait()`, build the frame, then call
`nes_publish()`. Keep the normal NMI handler. Never publish an open or
failed draft. The module owns every slot in `nes_oam` on page two.
Avoid mixing direct OAM writes with this API.

| Call | Behavior |
|---|---|
| `sprites_reset() -> bool` | Discard a draft. The next successful end hides all unused slots. |
| `sprites_begin() -> bool` | Open an empty draft. Reject another begin until end or reset. |
| `sprites_put(x:i16,y:i16,tile:u8,attr:u8) -> bool` | Append one sprite with absolute top-left coordinates. |
| `sprites_draw(data:ptr8,size:u16,x:i16,y:i16) -> bool` | Append the counted `.meta` records at a signed anchor in their original order. |
| `sprites_end() -> bool` | Hide each stale slot by writing only its Y byte, then close the draft. No DMA is started. |
| `sprites_on_line(line:u8) -> u8` | Count candidates in the current prefix using `nes_ctrl` bit 5 for height. Zero outside lines 1–239. Cost grows with `sprites_used`. |
| `sprites_overlap(ax:i16,ay:i16,aw:u8,ah:u8,bx:i16,by:i16,bw:u8,bh:u8) -> bool` | Test half-open world-space rectangles. Zero extents or touching edges miss. Independent of drawing, wrapping and pixel transparency. |

The five mutating calls reject a pending publication. Drawing requires an
open draft. An invalid draw returns false before touching OAM. The
conservative capacity check compares the **unclipped** count with
`64 - sprites_used`. A full draft can still accept an empty sheet.
After acceptance, a clipped part is a successful skip and consumes no slot.
Visible origins satisfy X = 0–255 and Y = 1–239. OAM stores Y minus one
and masks attributes with `$E3`. The PPU clips pixels at the right and
bottom edges. A part starting beyond the left or top boundary disappears
as a unit. The hardware's eight sprites per scanline still apply. Use
`SPRITES_SCANLINE` and `sprites_on_line` for diagnostics. The driver does
no sorting or flicker management.

Use `forge assets` with sprite PNG mode or a metasprite JSON source, then
embed the generated `.meta` in PRG ROM. One byte gives the count, followed
by signed X offset, signed Y offset, tile and attributes per part. Supply
the exact byte length, `1 + 4 × count` from 1 through 257. The driver rejects
addresses below `$8000` and spans past `$FFFF`. The caller must keep the
entire described span mapped to readable ROM and select appropriate CHR
and sprite height. A raw pointer cannot establish those facts.

The official-encoding assembly loops use A, X, Y and flags. They rely on
the normal AXIOM calling convention and an interrupt handler that restores
the suspended registers. Reserve `sprites_` names for this module. Adding it
to an O2 NROM program with `nes_boot` and the split display handler added
944 PRG bytes and 37 zero-page bytes in the measured build, with no extra
RAM outside zero page. The 37 bytes include six named state and scratch
bytes, 27 argument bytes and four local slots. Check the linked memory map
for your own program.

## One MMC3 scroll split

Beacon Bay keeps a lighthouse fixed above a
moving sea. Use a custom NMI and keep both interrupt handlers in the last
fixed 8 KiB of PRG. Omit `std/frame.ax`, which owns its own NMI.

```text
include "std/nes.ax"
include "std/mmc3.ax"
include "std/mmc3_irq.ax"

@nmi fn display() {
    if nes_nmi_begin() {
        // Optional bounded VRAM or mmc3_nmi_chr work goes here.
    }
    mmc3_irq_end()
}
```

1. With rendering off and IRQ masked, run `nes_boot()` and `mmc3_init` with
   the cartridge sizes. Call `mmc3_irq_start()` once and check that it
   returns true. This executes `CLI`. Keep the APU frame counter and DMC IRQ
   sources disabled. The module owns the IRQ vector, `$C000/$C001` and
   `$E000/$E001`. Never use `BRK` as a software interrupt here.
2. Choose `nes_patterns(0,1)`, 8×8 sprites, both layers on, top X/Y zero
   and base nametable zero. These give `PPUCTRL = $88`. Before
   `nes_video_on()`, stage `mmc3_split(112,0)`. For each subsequent frame
   call `nes_wait()`, stage `mmc3_split(row,x)` or `mmc3_split_off()`,
   check success and call `nes_publish()`. Both arguments are bytes.
   `row` is the first full lower line, from 8 through 232. Reserve one
   flat line just above it for the [fine-X change](https://www.nesdev.org/wiki/PPU_scrolling).
   The lower strip starts at X = 0–255. Choose mirroring and fill the
   adjacent nametable accordingly.
3. The stage calls reject pending publications. Invalid rows or top state
   leave the previous draft intact. `mmc3_irq_end()` runs **every NMI**
   after `nes_nmi_begin()`, including idle frames. It finishes pending
   frames with `nes_nmi_end()` internally. It suppresses the split on
   shutdown or an incompatible published PPU state. A later valid frame
   can restore that draft. Use `mmc3_split_off()` to cancel it explicitly.
   Skipping a publication restores the top and rearms the last live split.

The IRQ acknowledges the [MMC3 counter](https://www.nesdev.org/wiki/INES_Mapper_004),
writes the two scroll bytes and increments the wrapping `mmc3_irq_fired`
counter. It leaves `$8000/$8001` and the bank selector untouched. Keep the
interrupted code and its return targets mapped. Leave the PPU write latch
ready for a horizontal write, finish PPU work during VBlank and keep IRQ
unmasked near the trigger. Avoid DMA stalls and long critical sections
there. The handler has a 96-cycle instruction limit and uses six stack
bytes including the hardware frame. Beacon Bay's O2 build measured 71
cycles from IRQ acceptance through RTI. It allocated seven extra zero-page
bytes, including two parameters. Allow stack room for the interrupted code
as well. The measured configuration covers standard NTSC MMC3 emulation.
