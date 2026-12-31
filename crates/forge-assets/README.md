# Offline NES asset conversion

```powershell
forge assets field.png -o build/assets --options field.options.json
forge assets field.png -o build/assets --options field.options.json --verify --json
forge assets terrain.tmj -o build/assets
forge assets hit.wav -o build/assets
forge assets nametable.bin -o build/assets --options pack.options.json
```

The tool converts one user-supplied asset with an optional JSON object of settings. Outputs share the input stem. The command returns a report and writes `stem.report.json` with relative output names, sizes and conversion metrics. Reports omit timestamps and absolute paths. Repeated conversions replace generated names. Use separate output directories for identically named sources.

Use `--verify` with the same source, output directory and settings to check a prior conversion without changing it. FORGE regenerates the expected bytes in memory and compares all payloads, generated assembly and the exact report in 8 KiB chunks. The expected file list comes from conversion, so a report cannot redirect the verifier to other files. A missing file, size change or differing byte fails the check. Byte offsets are zero-based. A successful response adds `"verified":true`. The on-disk report is unchanged. Rust clients can use `forge_assets::verify(input, out_dir, options)`.

Verification accepts read-only files. It does not create a missing directory, repair outputs or inspect unrelated files left by previous settings. Two inputs or settings can yield identical outputs. Keep a separate input digest when the precise source revision matters.

Sources must be regular files of at most 16 MiB. JSON documents have limits of 4 MiB, 64 levels and 262,144 combined opening brackets, opening braces, commas and colons outside strings. The converter checks PNG chunk bounds and completeness and requires a final IEND. Integer PCM requires matching RIFF size, frame alignment, byte rate and format extension length. A missing pad byte on the final odd-length WAV chunk is accepted.

The converter validates all payloads and destinations before staging new files in the output directory. Conversion and verification reject symbolic links or redirecting junctions at the output directory itself and at each expected file. Use a trusted local tree without concurrent writers. Conversion replaces directory entries individually to preserve existing hard links. It publishes the report last. A failed rename can leave a subset of outputs updated. Run `--verify` to detect mismatches before including generated assets in a cartridge.

The CLI protects the source and options files from replacement. Rust callers can supply any additional input paths to `run_protected(input, out_dir, options, protected)`. The simpler `run` protects only the primary source.

All resource limits are inclusive nonnegative integers. A failed limit leaves previously published files unchanged. `max_output_bytes` counts all generated files, including assembly, alternate representations and the JSON report. The report's `payload_bytes` excludes its own size. `max_packed_bytes` requires compression and bounds the sum of all `.rle` file sizes, reported as `packed_bytes`. A cartridge usually includes only some of these files. Use the linker's final memory map for cartridge occupancy.

## PNG

Indexed PNGs retain their packed 1-, 2-, 4- or 8-bit indices until the importer has checked every index against the actual palette. Bad indices and damaged ancillary chunk checksums, including `tRNS` transparency, fail conversion before publication. The converter preserves per-entry transparency. Missing trailing opacity entries default to opaque per the [PNG specification](https://www.w3.org/TR/png-3/#11tRNS). The indexed regression fixtures check transparent and opaque pixels against the emitted bitplanes at every supported depth.

```json
{
  "mode": "background",
  "palette": [[15, 1, 17, 33], [15, 6, 22, 38]],
  "tile_base": 0,
  "pad_chr": 8192,
  "strict": false,
  "compress": true,
  "destination": "ppu"
}
```

Each tile is 16 bytes. The first eight rows hold low bits and the next eight rows hold high bits, with the leftmost pixel in bit seven. The format follows the [PPU programming reference](https://www.nesdev.org/wiki/PPU_programmer_reference). Grayscale, RGB, indexed and alpha PNGs decode to eight-bit channels. Static images must be multiples of 8 up to 512 × 512 pixels.

| Setting | Semantics |
|---|---|
| mode | `background` by default, `tiles` for a free atlas, `sprite` for OAM |
| palette | Four NES color indices or one to four such arrays sharing the first slot |
| background | Backdrop index for automatic fitting, normally the dominant color or 15 for transparency |
| alpha_threshold | Values below 128 by default map to slot zero. No partial transparency |
| strict | Reject palette-fit color loss and sprite scanline overflow |
| tile_base | First pattern index, 0 through 255. Even for 8 × 16 sprites |
| table | Pattern table 0 or 1. For 8 × 16 sprites this sets tile bit zero |
| pad_chr | 0 for compact output at the reported PPU address, 4096 for a table, 8192 for both |
| fill | Tile used outside a partial background, default 0 |
| scroll | Optional `x`, `y` or `xy` for [multi-screen backgrounds](#scrolling-backgrounds) |
| max_pages | Maximum number of background pages after rounding up each axis |
| max_upload_cycles | Optional limit per raw PPU upload call, including JSR and RTS |
| dedup | Reuse byte-identical patterns, enabled by default |
| sprite_height | 8 or 16. For 16, vertical pairs stay together |
| frame_width, frame_height | Optional sprite sheet grid dimensions in pixels. Supply both. See [animation frames](#animation-frames) |
| max_frames | Optional upper bound on the number of poses in a grid |
| flip_dedup | Also reuse mirrored sprite patterns using OAM flip bits, enabled by default |
| skip_empty | Skip fully transparent sprite cells, enabled by default |
| x, y | Sprite origin in visible pixels, defaults 0, 1 |
| anchor_x, anchor_y | Origin within a sprite sheet, defaults 0, 0 |
| behind | Set the OAM background-priority bit |
| max_tiles | Limit the number of emitted 8 × 8 patterns after reuse and before padding. Each new 8 × 16 pair counts as two |
| max_chr_bytes | Limit the complete `.chr` file size including padding |
| max_palette_remaps | Limit pixels changed by palette fitting after the initial NES color quantization |
| max_sprites | Limit active hardware sprites after skipping empty cells |
| max_sprites_per_scanline | Limit the highest number of active hardware sprites covering one visible scanline |
| unused_oam_fill | Fill tile, attributes and X of unused slots with a byte, default 0. Their stored Y always remains $FF. Choosing 255 can improve RLE |

The fitter quantizes opaque pixels to nearest colors in a fixed sRGB approximation using weighted squared error. NES composite RGB varies across displays and decoders. Conversion excludes [unsafe color $0D](https://www.nesdev.org/wiki/Errata). Each 16 × 16 background attribute quadrant, hardware sprite or free atlas tile must share a palette. Explicit palettes preserve input slot order.

Automatic fitting starts with up to four groups and six refinement passes. If this would change a quantized color, a bounded search tries to fit the color sets in four three-slot groups plus the shared backdrop. Fully opaque images without a fixed background may use a different color present in the image as the backdrop. The search visits up to 16,384 unique states and rechecks the result with the pixel mapper. When no lossless solution is found within budget, ordinary mode keeps the approximate fit and `strict` rejects any remaining color loss. The report includes `palette_method` (`explicit`, `frequency` or `color_sets`) and `palette_search_nodes`.

All modes produce `.chr` and 16-byte `.pal`. A single output table holds up to 256 tile indices. Partition larger atlases into banks before conversion. The ROM estimate counts the selected runtime representation and excludes alternate views.

Load `.chr` at `chr_load_address`. The first logical tile begins at `pattern_address`, which includes `tile_base` and `table` even when padding places the start of the file earlier. Load `.pal` at `palette_address`, $3F00 for backgrounds and $3F10 for sprites. The PPU aliases sprite palette addresses $3F10, $3F14, $3F18 and $3F1C to background slots. Use the same backdrop in both assets or skip those writes during upload.

* Backgrounds up to 256 × 240 pixels produce a 1024-byte `.nam`, including 64 attribute bytes, a separate copy `.atr`, and a compact row-major `.map`. Smaller images use fill tiles for the unused area.
* Tiles mode produces a row-major `.map` and one palette ID per tile in `.ids`.
* Sprite mode emits a counted `.meta` and a 256-byte `.oam` snapshot. Each metasprite record is signed dx, signed dy, tile and attributes. OAM stores Y minus one, tile, attributes and X. Unused OAM entries use Y = $FF. The origin and offsets must put every sprite's top-left at X 0..255, Y 1..239. The converter enforces 64 sprites and reports the first line with over eight.

### Animation frames

The [Glass Shift puzzle](../../examples/atelier/README.md) uses one indexed PNG for twelve poses. Convert the supplied sheet from the workspace root.

```powershell
forge assets examples/atelier/source/actors.png -o examples/atelier/art --options examples/atelier/source/actors.json --json
```

Set `mode` to `sprite` and provide both `frame_width` and `frame_height`. The PNG must divide evenly into whole frames. Each frame must divide into whole 8 × 8 or 8 × 16 sprite cells. The sheet can contain up to 256 frames in row-major order. An optional `max_frames` can lower that cap.

The converter assigns one palette set and one pattern table across the sheet. Reuse, flip matching and CHR limits apply to the entire image. The origin and anchor apply within each frame. Strict overflow checks, `max_sprites` and `max_sprites_per_scanline` apply to each pose separately. Check scanline occupancy again when combining poses in a game.

| File | Layout for N frames |
|---|---|
| `.chr`, `.pal` | One pattern set and one 16-byte palette |
| `.idx` | N+1 little-endian 16-bit byte offsets into `.meta`, starting at zero |
| `.meta` | N consecutive counts and their signed dx, signed dy, tile and attribute records |
| `.oam` | N 256-byte snapshot pages. Each page includes inactive slots |

For frame `i`, use the byte range `idx[i]..idx[i+1]`, with the end excluded. A fully transparent pose using the default `skip_empty` still has a one-byte zero count. The final index equals the size of `.meta`. The ROM estimate includes `.idx` and `.meta`. The RAM estimate allows one active OAM page. The game decides when to select each pose, load the data and submit DMA. See `draw` in [main.ax](../../examples/atelier/main.ax) for a typed reader using `sprites_draw`.

With both dimensions omitted, sprite conversion keeps the original single-pose layout. Use `streams` to select individual payloads for compression, for example `{"streams":{"idx":{"destination":"ram"}}}`. The uncompressed `.oam` preview can exceed the space available for an entire RAM decode, so select `meta` and `idx` when the program builds its OAM dynamically.

## Tile maps and metasprites

```json
{"kind":"tilemap","width":4,"height":2,"tiles":[1,1,2,2,1,1,2,2],"palettes":[1,3]}
```

Tile IDs are bytes in row-major order. Palette IDs in 0..3 may describe each tile or 2 × 2 quadrant. A quadrant must share one palette. Orthogonal Tiled JSON and TMJ support one finite, flat, uncompressed tile layer at origin (0,0) with one 8 × 8 tileset. Declared map and layer dimensions must agree. The optional `layer` setting selects a named layer. A GID of zero uses `fill`. Other GIDs subtract `firstgid`, check the declared tile count when present, then add `tile_base`. Bake tile transformations into the graphics first. CSV files accept a rectangular matrix of decimal bytes without a header. The optional `palette` setting supplies a default quadrant palette.

```json
{"kind":"metasprite","sprites":[{"x":0,"y":0,"tile":1,"palette":2,"flip_x":true,"flip_y":false,"behind":false}]}
```

JSON offsets are relative signed bytes. The same sprite origin, height, strict, inactive fill and sprite limit settings as PNG apply.

### Scrolling backgrounds

For PNG backgrounds, JSON tilemaps, finite Tiled maps and CSV, omit `scroll` to stay within one 32 × 30 screen. To import a 32 × 60 tile map, for example, run `forge assets steps.json -o build --options options.json` with these settings.

```json
{
  "scroll": "y",
  "max_pages": 2,
  "destination": "ppu",
  "streams": {
    "nam00": {"decoder_address": 57604, "stream_address": 59392},
    "nam01": {"decoder_address": 57860, "stream_address": 60544}
  }
}
```

The hard maximum is 16 pages including partially occupied ones. For PNGs the existing 512 × 512 pixel limit, four palettes and one 256-tile pattern table apply to the entire image. Choose a board with the recommended [nametable mirroring](https://www.nesdev.org/wiki/Mirroring) for the selected scroll axes.

| Setting | Tile map shape | Recommended mirroring | Initial PPU slots |
|---|---|---|---|
| `x` | Up to 512 × 30 tiles | Vertical | $2000, $2400 |
| `y` | Up to 32 × 480 tiles | Horizontal | $2000, $2800 |
| `xy` | Up to 16 pages in a rectangular grid | Four-screen, supported on MMC3 | $2000, $2400, $2800, $2C00 |

`.map` stays in full-map row order. `.nam` stores whole pages left to right, then top to bottom. Each 1,024-byte page holds 960 tile IDs followed by its own 64-byte [attribute table](https://www.nesdev.org/wiki/Attribute_table). `.atr` concatenates the same attribute tables in page order. The final two tile rows use the low four bits of the last eight attributes. Tile row 30 starts again in the top half of the next page's attributes. Unused tiles take `fill`. Unused quadrants select palette zero. A partially occupied quadrant shares the visible tiles' palette.

The report includes `page_columns`, `page_rows`, `recommended_mirroring` and a `pages` array with page coordinates, valid tile dimensions, file offsets, stream names and suggested PPU addresses. Load either a complete page with `.incbin "steps.nam",1024,1024` for page 1, or its separate compressed stream. With `scroll` enabled, explicit `streams` requests use `nam00` to `nam15` and `atr00` to `atr15` for available pages. `compress: true` alone compresses each whole page independently. Before each upload set PPUCTRL increment to +1 and write both bytes of the target address to PPUADDR. A standalone attribute upload starts 960 bytes after the suggested address.

`vram_bytes` counts distinct 1 KiB nametable slots under the recommended mapping. When `requires_streaming` is true, pages reuse addresses two screens apart. The game must replace offscreen content as the camera moves. Load complete screens with rendering disabled, or split updates across bounded VBlanks. The converter does not schedule camera movement, scrolling writes or mapper changes.

### Bounded VBlank uploads

Set `max_upload_cycles` on a background PNG, tilemap, CSV or TMJ to generate `stem.upload.s`. For example, the following selects 64-byte transfers with 16 calls per page.

```json
{"scroll":"y","max_upload_cycles":792}
```

The generated assembly includes the raw nametable bytes, aligned to a 256-byte boundary, and one routine per screen. Include it once. For `steps.json`, a caller can initialize X to 0 and run `jsr steps_nam00_upload` once per VBlank. Keep X between calls or save it in game state. The routine increments X and sets carry on completion. Passing an already completed or otherwise invalid index returns with carry set in 16 cycles, preserves X and makes no PPU accesses.

Each valid call reads PPUSTATUS to reset the address latch, sets PPUADDR and writes the selected chunk to PPUDATA. Set the PPUCTRL increment to +1 before calling. Restore your scroll and nametable bits after the call. A, Y and flags are scratch. All pages share two linker-allocated zero-page bytes and cannot run concurrently. A JSR uses two stack bytes. A chunk index is the only input. Address calculation uses shifts and addition with zero descriptor bytes.

The deadline covers JSR through RTS including PPU setup. Reserve time separately for interrupt handling, caller work, restoring scroll, DMA, stalls and margins. An upload call with an oversized limit can exceed VBlank. The assembly requires a fixed PRG bank with room for the data and page-contained routines. Inspect the final map for alignment gaps. `upload.rom_bytes` counts code plus one copy of the raw nametable payload. Top-level `rom_bytes` retains the uncompressed graphics estimate, so add only `upload.code_bytes` to that estimate. This path requires PPU output and rejects compression, `streams` and decoder settings.

The converter selects the largest supported power-of-two chunk meeting the limit, then the smallest degree of loop unrolling that fits. The gate rejects smaller budgets than 155 cycles. A single upload is capped at 256 bytes. The checked schedule consists of 30 code shapes.

| Bytes per call | Lowest cycle limit | Calls per 1 KiB page |
|---|---:|---:|
| 8 | 155 | 128 |
| 16 | 243 | 64 |
| 32 | 419 | 32 |
| 64 | 792 | 16 |
| 128 | 1,516 | 8 |
| 256 | 2,932 | 4 |

[The generator](src/upload.rs) links the emitted source under the official policy and executes every X value for each page. It checks source-read order, latch access, PPU addresses, byte content, cycles, carry, the returned index and stack balance. Tests exercise all 30 shapes, the boundaries above and placement of a 16-screen map. The routines use the NES CPU's binary arithmetic even if the decimal flag is set.

## Binary and RLE

```json
{
  "destination": "ram",
  "zp": 216,
  "prefix": "stage",
  "decoder_policy": "speed",
  "max_decoder_bytes": 80,
  "max_decoder_stack": 2,
  "max_decoder_cycles": 50000,
  "decoder_address": 32772,
  "stream_address": 36864,
  "ram_address": 24576
}
```

Binary, CHR, NAM, ATR, PAL, OAM, DAT and RAW inputs produce `.rle` and `.unpack.s`. Set `compress` to true on other conversions for additional compressed outputs and corresponding routines. A control byte 0 ends the stream. Values 1..127 copy that many literals. Values 128..255 repeat the following byte control minus 125 times. A dynamic program minimizes byte length for this packet grammar. Incompressible data can grow.

```asm
.include "stage.unpack.s"
    lda #<packed
    sta $d8
    lda #>packed
    sta $d9
    lda #$00
    sta $da
    lda #$60
    sta $db
    jsr stage_unpack
    rts
packed:
    .incbin "stage.rle"
```

The caller places the stream in a contiguous mapped bank and supplies the source pointer at `zp` and `zp + 1`. RAM output uses the next two bytes for a destination pointer. Use writable memory large enough for the entire result and avoid overlap with pointers, stack and source. RAM streams are bounded at 8192 output bytes. PPU mode writes $2007, so the caller configures PPUADDR and increment mode and handles rendering timing. PPU output is bounded at 16384 writes. Avoid wrapping into an unintended PPU range. Decoder code assumes valid streams. Use the bounded Rust decoder for untrusted input.

The prefix defaults to the sanitized input stem. Secondary compressed files add the payload extension to the symbol, for example `stage_nam_unpack`. Routines clobber A, X, Y, flags and pointer bytes. They use up to four stack bytes including the outer call.

The default `decoder` value `auto` tries all applicable candidates. `compact` uses shared fetch and write subroutines. `indexed` advances Y through a packet using two stack bytes including the call. PPU output also accepts `burst` for repeated writes in groups of eight. RAM output requires ordinary readable and writable memory. An indexed store can perform a discarded read even before the first byte of the destination on a page crossing.

| Option | Default | Meaning |
|---|---:|---|
| `decoder_policy` | `speed` | Choose fewest cycles or use `size` to minimize decoder bytes |
| `max_decoder_bytes` | 65535 | Limit code bytes excluding compressed data |
| `max_decoder_cycles` | 3000000 | Limit measured cycles for this stream, including the caller's JSR and final RTS |
| `max_decoder_stack` | 255 | Limit structural worst-case stack bytes including the call |
| `decoder_address` | $8004 | Entry address. The measurement harness reserves four preceding bytes |
| `stream_address` | $9000 | Contiguous compressed PRG data, clear of code and vectors |
| `ram_address` | $6000 | RAM output wholly in $0200..$07FF or $6000..$7FFF |

JSON uses decimal addresses. These settings define the measurement placement. Place the generated routine and binary at the same addresses in the game for comparable timing. The report lists eligibility, size, cycles and observed peak stack for each placed candidate. The tool verifies the software round trip, assembles and links official-only decoder code, and executes a JSR through RTS in the reference CPU. It checks destination bytes and write order, pointer advancement, stack balance and unexpected bus accesses. The interval excludes caller setup, DMA, interrupts, mapper switches and PPU timing. A full frame often exceeds VBlank.

### Select compressed outputs and place several routines

`compress: true` alone measures each nonempty CHR, NAM, OAM, META, IDX, SFX and DMC output independently at the configured addresses. These address ranges can coincide. For shared PRG space, use a `streams` object. This example places two generated routines and their data in four separate ranges.

```json
{
  "destination": "ppu",
  "zp": 224,
  "streams": {
    "chr": {"decoder_address": 34052, "stream_address": 41213},
    "nam": {"decoder_address": 33028, "stream_address": 37117}
  },
  "max_decoder_bytes": 128,
  "max_decoder_cycles": 120000,
  "max_decoder_stack": 4
}
```

`streams` implies compression and selects only the listed nonempty payloads. Available keys depend on the conversion and may include `chr`, `nam`, `map`, `atr`, `ids`, `pal`, `oam`, `meta`, `sfx` and `dmc`. Each object inherits top-level settings and can override `destination`, `zp`, `decoder`, `decoder_policy`, `decoder_address`, `stream_address` or `ram_address`. Switching to PPU output drops the inherited RAM address. A bare binary input uses the single top-level recipe.

Decoder size, stack and cycle limits apply to **each** selected routine, while packed and output byte limits apply to the whole conversion. `compression_layout` reports `joint_prg` for explicit streams or `independent` otherwise. Joint placement checks for overlaps among the selected code ranges, their four preceding call-site bytes and all selected packed ranges. It checks the selected layout in one address space. Different banks, other assets, caller code, RAM and pointer lifetimes remain the program's responsibility. Choose alternative placements or decoder settings if individually selected routines overlap.

## Direct MMC3 graphics in CHR ROM

Use `mmc3_rom` to pack repeated graphics into the cartridge's direct CHR ROM.
The input is a raw `.chr` file of 1 to 256 consecutive 8,192-byte views. Each
view is exactly what the PPU should see at `$0000–$1FFF`, including the sprite
patterns. A 512 KiB file holds 64 views. The converter preserves tile indices
and pattern bits, so nametables and sprite references stay unchanged.

Save this as `options.json`.

~~~json
{"prefix":"atlas","mmc3_rom":{"path":"art","prg_kib":512,"chr_kib":256,"context":"nmi"}}
~~~

~~~powershell
forge assets scenes.chr -o art --options options.json --json
forge assets scenes.chr -o art --options options.json --verify --json
~~~

Include `"std/mmc3.ax"` followed by `"art/scenes.direct.ax"`. The generated
module declares `scenes.direct.chr` at CHR position zero and checks the
target mapper and dimensions. Call `mmc3_init(64,256)` before enabling
NMI on this 512 + 256 configuration. During VBlank, call
`atlas_select(view)` with an unsigned byte from zero to
`atlas_view_count - 1`. Publish that byte before signaling a pending
update. A successful call writes R0 through R5 and restores the interrupted
selector, totaling 13 writes. A missing view or wrong initialized CHR
count returns false before touching mapper registers. Keep the game in
MMC3 mode 0 for both PRG and CHR. Include this cost in the handler budget.

* `context` defaults to `nmi`. Choose `foreground` for a loader running
  with rendering off. This form masks IRQ and updates the same selector
  shadow as the standard library. Keep NMI from changing CHR during a
  foreground upload. Neither form can change six registers simultaneously.
* `prg_kib` defaults to 512. `chr_kib` may be 8, 16, 32, 64, 128 or 256.
  Omit it to choose the smallest of those sizes that fits. Use the reported
  sizes in the target declaration and for initialization.
* Each distinct ordered 2 KiB pair in the first half of a view needs
  two even-aligned consecutive pages. Single 1 KiB slots in the second
  half reuse matching pages from **any** pair in any view. The converter
  appends one page per remaining distinct single. With these fixed slots
  and fixed tile order, this uses the minimum possible number of pages.
* `registers` gives six bank numbers per view. `physical_pages` includes
  required duplicates. `pair_duplicate_pages` counts extra copies due
  to even-aligned pairing. `directory_bytes` counts distinct varying
  columns stored in the penultimate PRG bank. Constant columns need no
  table. `max_packed_bytes` limits occupied CHR plus directory bytes. The
  selector code, unused CHR padding and alignment gaps are separate. See
  `forge build` for the final linked totals.

The converter compares all reconstructed views with the input before
publishing files. Use `--verify` for a read-only byte comparison with
earlier outputs. A 257 KiB requirement is an error on MMC3. Identical
banks can be shared. Independent arbitrary 512 KiB graphics cannot fit
in 256 KiB of physical CHR ROM. For those, consider the PRG-backed option
below and measure the upload time.

### Prepare variable banks outside VBlank

Set `"context":"staged"` for games that give this code exclusive ownership
of R0–R5. Run `forge new Flight --example views-staged` for a complete
working project. The prefix `atlas` generates three calls.

1. After `mmc3_init` with rendering and NMI off, call `atlas_init()`.
   It checks both dimensions and installs view 0 with 13 mapper writes.
   Reinitialization discards any queued change. A dimension mismatch
   leaves staging disabled.
2. In the foreground, call `atlas_stage(view)` once after all inputs.
   It rejects invalid indices and a full queue without changing the
   queued banks. The function writes data first and publishes a ready
   byte last. It performs no mapper writes.
3. In NMI, call `atlas_commit()`. If a complete change is waiting, it
   writes each varying register, restores the interrupted selector and
   releases the slot. An interrupted preparation, empty queue or repeat
   call returns false without touching the mapper. All-constant layouts
   consume valid submissions without any mapper writes.

The queue uses one state byte plus one zero-page byte per distinct
varying column. `variable_slots` lists registers that need an update.
`selector_writes` counts the mapper writes during a successful commit.
`initialization_writes` counts the initial setup separately. A ready
byte protects the bank numbers alone. When a frame includes palette,
OAM or scroll changes, stage all parts before `nes_publish()` and gate
the commit on `nes_nmi_begin()`. An independent writer changing CHR
would invalidate the constant slots. Use `"context":"nmi"` for full
replacement on each call when registers are shared.

## MMC3 artwork in PRG ROM

For a standard mapper 4 with 8 KiB of writable CHR RAM, supply a `.chr`
file containing 1–512 whole 1 KiB pages. Each page holds 64 native tiles.
Set `mmc3_pages` in the asset options. For example, a file called
`options.json` can contain the following object.

~~~json
{"mmc3_pages":{"first_bank":0,"prg_kib":512,"bank_count":62,"path":"assets"},
 "max_packed_bytes":320000}
~~~

~~~powershell
forge assets horizon.chr --options options.json -o assets --json
forge assets horizon.chr --options options.json -o assets --verify --json
~~~

`path` is the output folder relative to the main AXIOM file. It defaults
to the empty string. Use ASCII letters, digits, underscores, dots, hyphens
and forward slashes between components. `prefix` defaults to the symbol
form of the source stem. The generated entry here is `horizon_upload`.
`prg_kib` defaults to 512 and accepts 32, 64, 128, 256 or 512. Start at
`first_bank` (default 0) and allow up to `bank_count` consecutive physical
8 KiB PRG banks. The default extends up to, and excludes, the fixed pair.
Prevent conflicts with other assets and code by reserving disjoint ranges.

Include `std/nes.ax`, `std/mmc3.ax`, `std/mmc3_pages.ax` and the generated
`assets/horizon.pages.ax` once, in that order. The generated module checks
the mapper, PRG geometry and CHR RAM choice during compilation.
See `forge doc stdlib` for the forced blank contract and the
[Cloudwake example](../../examples/cloudwake/main.ax) for a complete game.

The packer deduplicates identical pages. Each unique page uses the shortest
of three representations, with ties in the order shown.

| Tag bits 7–6 | Payload |
|---|---|
| 00 | Exactly 1024 literal bytes. |
| 01 | One RLE1 byte stream including the zero terminator. |
| 10 | 128 independent eight-row planes. Each mask is followed by literal bytes for the zero bits, most significant bit first. A set bit repeats the preceding row, initially zero in each plane. |
| 11 | Invalid. |

The low six tag bits select the physical PRG bank in the `$8000` window.
Whole records are packed largest-first into the tightest available bank,
with deterministic ties. Each `.pNN.bin` begins at offset zero in an 8 KiB
bank. `.index.bin` contains three adjacent byte arrays of equal length in
the penultimate PRG bank. They hold tags, low addresses and high addresses,
respectively. Page IDs are 16-bit even on small sheets.
All pages are decoded and compared with the input before publication.

`max_packed_bytes` counts the directory and streams. `max_output_bytes`
also includes generated text and the report. The report records each
page, encoding, address, byte cost, deduplicated record ID and bank usage.
`prg_remaining_before_code` is the total unoccupied byte count. The linker
must still place the code and meet its bank and alignment constraints.
Data that cannot fit fails the build. In particular, 512 KiB of random
bytes generally will not fit beside the program.

The method uses no CHR ROM. Pages 256–511 are software indices in a
directory. Only eight pages fit in PPU pattern RAM at once. For the
limits of the physical selector, see `forge doc cartridges`.

## User-supplied WAV

Integer PCM WAV imports support mono and stereo at 8, 16, 24 or 32 bits. The converter mixes channels to mono, area-resamples to the [DMC period](https://www.nesdev.org/wiki/DMC) for `region` (ntsc, pal or dendy) and `rate_index` (0..15, default 12), then delta-encodes bits least-significant first. The DAC starts at `initial_level` (0..127, default 64). Tail padding moves towards this level. Files over the maximum encoded size fail without truncation.

The `.dmc` payload must be mapped at `sample_address`, default $C000, aligned to 64 bytes. Length is 16n + 1 bytes up to 4081. The converter avoids the vector region and address wrap. The generated `.dmc.inc` defines register values for $4010..$4013. `loop` sets the loop bit. The caller enables playback, controls bank residency and handles DMC timing conflicts. Playback cycle estimates cover the encoded bits at the configured rate.

### Link-placed DMC samples

For a relocatable sample, save these options in `snap.json`, then run `forge assets snap.wav -o audio --options snap.json`.

```json
{"pack_dmc":true,"prefix":"snap","rate_index":12}
```

The raw `snap.dmc` bytes are identical to a fixed-address conversion. The generated `snap.dmc.s` includes the bytes, register constants, a `.pack dmc` declaration and link-time assertions. Include the source once, or assemble it into a library. A second binary include would duplicate the sample. Select the files named by the latest report because an earlier conversion might have left a fixed-address `.dmc.inc` behind.

```asm
.include "audio/snap.dmc.s"
start_snap:
    lda #snap_dmc_rate
    sta $4010
    lda #snap_dmc_level
    sta $4011
    lda #snap_dmc_addr
    sta $4012
    lda #snap_dmc_len
    sta $4013
    lda #$10
    sta $4015
    rts
```

This example starts from an idle DMC and disables the other audio channels. A game with active channels should merge bit 4 into its software shadow of $4015. The caller chooses `region`, preserves the sample mapping through all repeats and accounts for DMA stalls.

Omit `sample_address` when using `pack_dmc`. The report has `placement: "link"`, with `sample_address` and the value of `registers["$4012"]` initially null. It names `sample_symbol` and each entry in `register_symbols` for lookup after linking. [DMC register values](https://www.nesdev.org/wiki/APU_DMC) encode an address of `$C000 + 64 × $4012` and a byte count of `16 × $4013 + 1`. The [linker](../forge-asm/README.md#dmc-samples) enforces those limits, reserves vectors, and excludes switchable windows. MMC1 software must keep PRG mode 3. Multi-bank AxROM requires explicit bank management.

## Register effects

```json
{"kind":"effect","frames":[{"duration":1,"writes":[[16405,8],[16396,48]]},{"duration":1,"writes":[[16405,0]]}]}
```

Each event lasts 1..255 frames with up to 32 writes to pulse, triangle, noise or channel-enable registers. DMC samples and unrelated I/O are excluded. The binary `.sfx` holds duration, write count, pairs of APU offset and value, and a zero terminator. Include `.sfx.s` to load the stream and player together in contiguous, stably mapped PRG. Call `prefix_start` once, then `prefix_tick` once per frame. The player uses three consecutive zero-page bytes at `zp` (default $D0), A, X, Y and flags. Allow two stack bytes for JSR plus one while processing writes.

The terminator stops the player without adding channel writes. `last_enable_mask` records the last explicit $4015 value or null if the effect never wrote it. `channels_explicitly_disabled` identifies a final zero mask. Set `require_disable` to true to enforce that mask. This setting affects every APU channel, including disabling DMC. The player does not save or restore concurrent audio state. It writes $4015 with an absolute store, avoiding a discarded status read that could acknowledge a frame IRQ.

### Per-frame deadlines

```json
{"require_disable":true,"effect_address":36864,"max_tick_cycles":222}
```

The converter enumerates all 256 player start offsets. Its `timing` object accounts for JSR, RTS, stack operations, branch page crossings, indexed loads and pointer carries. With no `effect_address` the deadline applies to the largest peak over all offsets. With an explicit CPU address it applies at that position and the generated assembly asserts the address at link time. Select the placement using `.org` or a suitable fixed segment. A caller still needs to ensure that player and stream fit the available PRG window. These nominal CPU costs omit DMC steals and asynchronous interrupts.

`best_peak_cycles` and `worst_peak_cycles` identify the range of per-tick peaks. Ties choose the lowest offset. `max_tick_frame` starts at one. `alignment_low_byte` gives the placement used for event, wait, stop and idle timing as well as `cycles_start_through_terminator`. The total includes the start call and a terminator tick after the final duration. Later idle ticks cost `idle_cycles` each. The converter independently executes the assembled routines at offset zero, both peak extremes and any requested placement. `cpu_verified_low_bytes` and `cpu_verified_calls` identify the actual checks. Repeated wait ticks take the same path and are sampled once per event.

## Offline verification

The two Glass Shift regression tests read the example files without creating outputs. They compare all 61,440 map pixels and 3,072 pose pixels to the original indexed PNGs after decoding CHR bitplanes, the live attribute layout and the twelve snapshot pages. Separate synthetic tests reconstruct 32 poses at both 8 × 8 and 8 × 16 sprite sizes and exercise empty frames, signed offsets, mirrored patterns, 16-bit offsets and scanline limits.

Run `cargo test --locked -p forge-assets` to exercise the public converter tests.
