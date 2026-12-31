# FORGE6502 • Offline NES development

Double-click `forge.exe` on Windows for Studio. Open an existing project with `forge studio PATH`. The [first-game guide](start.md) is also available with `forge doc start`. For timing, see `forge doc ntsc`.

For the two-window MMC3 starter, choose **MMC3 Starter → Choose folder** in Studio or run `forge new "My Game" --example mmc3`. This template targets NTSC mapper 4 with 512 KiB PRG, 256 KiB CHR and vertical mirroring. The two switchable 8 KiB banks at $8000 and $A000 control speed and color. Use `forge doc mmc3` for the memory layout and controls. `--mapper mmc3` alone selects a board for the default game.

On Windows, drag one `.nes` file onto `forge.exe` to play it. A ROM path as the first argument also works in a shell. For example, `forge "Chart 065.NES" --frames 60 --headless` runs the same way as `forge run "Chart 065.NES" --frames 60 --headless`.

Run `forge version` for the executable and protocol versions. In PowerShell use `.\forge.exe` if the file is in your current directory. Specify an input path or run commands from the project directory. A source entry may be .ax, .asm or .s. ROMs use .nes. The default is a stable-opcode O2 build.

```powershell
forge new orbit --mapper nrom
forge build orbit
forge test orbit --headless --json
forge run orbit/build/main.nes
forge debug orbit/build/main.nes
forge analyze orbit --ai --compact --frames 120
forge context orbit --max-tokens 4000
```

The generated game is Lumen Relay. Use the arrows to catch eight sparks. X is A, Z is B, Shift is Select and Enter is Start. A starts another round. Tab opens Probe. Space pauses. F1 opens local help. Esc exits. `forge doc probe` lists debugger controls.

## Commands

| Form | Behavior |
|---|---|
| `studio [PATH] [--tab code/tiles/scene/tests/guide] [--screenshot NEW.png]` | Open the offline Windows editor. A screenshot renders a single view without showing a window and requires a fresh file name. |
| `new DIR [--example NAME] [--mapper NAME] [--nes2 --submapper N]` | Use `--example canvas` for an empty room. Use `--example startrail` for an editable ship, speed constants and a scene in NROM or MMC3. Use `--example glass` for a puzzle with PNG sources. Start Lumen (default) with nrom, mmc1, uxrom, cnrom, mmc3, mmc5, axrom, sl5020b or vrc4a. Numeric mapper IDs also work. The VRC4a example uses mapper 21 submapper 1, 256 KiB PRG and 512 KiB CHR. The separate MMC5 and SL-5020B examples each use NES 2.0 and 512 KiB of each ROM. Use `--example cloudwake` for a complete 128-map MMC3 game with 512 KiB of logical artwork in compressed PRG ROM and 8 KiB CHR RAM. Use `--example express` for a second complete 128-chart MMC3 game with immediate switching of paired backgrounds in a 256 KiB CHR ROM. Choose `--example views` to regenerate all six MMC3 slots from complete pattern tables. `--example views-staged` prepares only varying banks before VBlank and commits them with the palette and sprites. The separate `--example meridian` game needs VRC4a and uses all 512 KiB of CHR ROM. See `forge doc meridian`, `forge doc cartridges`, `forge doc cloudwake`, `forge doc express` and `forge doc views`. |
| `init [DIR] [--example NAME]` | Initialize an existing directory without replacing project files. For `--example mmc3` the directory must be empty. |
| `build [SOURCE] [-o PATH.nes]` | Compile, verify, link and save a cartridge. Also writes .map.json, .debug.json, .report.json and AXIOM .generated.asm sidecars. Experimental policy adds .compatibility.json. |
| `check [SOURCE] --effects [--symbol NAME]` | Compile and inspect direct global accesses by routine, or the transitive effects of one named function. Includes possible indexed register reads, proven disjoint groups and unresolved effects. |
| `check [SOURCE] [--locals]` | Inspect lexical storage with --locals. Compile and link in memory. Check resource contracts. |
| `compile FILE.ax [-o FILE.fobj]` | Save an AXIOM relocatable object. Use `--assembly` or `--ir` to print that representation instead. |
| `asm FILE.asm [-o FILE.fobj]` | Assemble a native relocatable object. |
| `lib FILE.fobj ... -o LIB.flib` | Build a static library with per-member AXIOM metadata. |
| `link ROOT.fobj ... [--library LIB.flib] [--report] [-o PATH.nes]` | Resolve imports, extract referenced members, place sections and verify code. The first root specifies the cartridge. |
| `verify [SOURCE]` | Return the linked code and policy audit. |
| `verify --all` | Boot Lumen on nine mappers and run input, MMC3 library, frame service, local lifetime and Crucible constraint checks under all four policies. Uses only embedded inputs and ignores project configuration. Development-only test suites run separately. |
| `lint [SOURCE] [--limit N --offset N]` | Return bounded static diagnostics. Potential issues require review. |
| `analyze [SOURCE] --ai --compact [--frames N]` | Add idle execution from reset, NMI timings, stack low-water mark, named function totals and linked instruction hotspots. AI mode defaults to 60 frames. Use 0 for static analysis. |
| `context [SOURCE] [--max-tokens N]` | Deterministic summary of target, ROM and RAM usage, routine signatures, inputs, diagnostics count and symbols. Conservatively limits compact JSON to N UTF-8 bytes. Use --offset and --limit for symbol pages. |
| `optimize [SOURCE] --report` | Report selected code changes, cycle and byte estimates, and proof data. Use build with the same options to save. |
| `bench [SOURCE] [--iterations N --frames N]` | Measure first build, repeated builds with byte-equality checks, stage timings and emulation in one process. |
| `fmt [SOURCE.ax] [--check or --write]` | Print normalized indentation, check formatting or explicitly update the file. Preserves native blocks and comments. |
| `clean [SOURCE]` | Remove unchanged default outputs listed by local receipts in build/.forge. Preserve modified files, outputs without a receipt, custom destinations and saves. |
| `assets INPUT [-o DIR] [--options SETTINGS.json] [--verify]` | Convert PNG, tile maps, WAV or binary streams including direct MMC3 graphics views or compressed pages in PRG ROM. Use `--verify` to recompute and compare the existing outputs without writing. See `forge doc assets`. |
| `inspect ROM [--memory-map] [--locals]` | Show header, mapping, CRC32 and linked symbols. A matching debug sidecar enables detailed allocation and gap reports. |
| `disasm ROM [--address ADDR --count N]` | Decode mapped memory. Use `--offset N --length N --origin ADDR` for a byte range including the 16-byte file header in the offset. |
| `disasm INPUT --native [-o FILE.asm]` | Export a verified executable from a source project, a set of .fobj inputs, or a FORGE ROM with matching metadata. |
| `run ROM [--gui]` | Play a ROM. Also accepts source. |
| `debug ROM [--gui]` | Start paused in Probe. Headless mode returns state, disassembly, calls and history. |
| `trace ROM --steps N --jsonl` | Trace up to 65,536 instructions. |
| `trace ROM --bus --steps N` | Record filtered CPU transfers. See the physical bus controls below. |
| `profile ROM --frames N [-o report.json] [--html profile.html]` | Record up to 36,000 frames of per-interrupt and instruction timing. Optional `--markers NAME,ADDR` and `--replay input.json`. |
| `profile GAME --phase all --strict --frames N` | [Check the NTSC VBlank deadline](ntsc.md) on all twelve alignments, with time for DMA and interrupt entry. A failed strict check returns exit code 1. |
| `test [SOURCE or ROM] [--tests FILE.json] [--artifacts DIR] --headless` | Run the declarative suite. Without --tests, game.ax and game.nes select a neighboring game.tests.json if present, otherwise tests.json. Save failing checkpoints, replay, trace and screenshot with --artifacts. See `forge doc tests`. |
| `compare REF.nes NEW.nes SCHEDULE.json -o DIR [--strict] [--html compare.html]` | Match logical game ticks across two programs and measure wait NMIs and foreground work separately. Strict mode fails on discrepancies. |
| `cart [ROM] [--mapper ID] [--prg KiB --chr KiB] [--strict] [--html report.html]` | Compare a cartridge header or a size plan with the RetroStage Lite mapper catalog. Omit the ROM when planning. Use `--chr 0` for CHR RAM. Strict mode fails on a conflict or unresolved requirement. No hardware access. The HTML planner includes the original result, all profiles and a page selector diagram. See `forge doc cartridges`. |
| `explain E0162` | Print an individual diagnostic explanation. |
| `serve --stdio` | Start the versioned JSON Lines compiler and Probe service. |

## Machine-readable queries

`--json`, `--ai` or `--compact` prints compact JSON. `--jsonl` emits one line per item of a top-level array. A failed operation exits with status 1. In JSON mode it emits `ok:false` and diagnostics. Test failures report `passed:false`. Use `check SOURCE` with one of `--ast`, `--ir`, `--assembly`, `--cfg`, `--call-graph`, `--symbols`, `--dependencies` or `--symbol NAME`. The first six are also available as `--emit ast` and corresponding format names.

```powershell
forge check samples/main.ax --emit ir --json
forge doc opcodes --offset 160 --limit 16 --jsonl
forge run samples/main.ax --frames 60 --screenshot frame.png --json
forge profile examples/mmc3-two-windows/main.ax --frames 120 --markers nes_wait,update -o measured.json
```

## Reconstructing a cartridge

```powershell
forge disasm game.ax --native -o flat.asm
forge disasm build/game.nes --native -o from-rom.asm
forge disasm main.fobj --library game.flib --native -o linked.asm
forge build flat.asm -o rebuilt.nes
```

The exporter preserves actual addresses, encodings, PRG, CHR, vectors and RAM occupancy. It assembles the output and checks bytes, occupied RAM ranges and instruction boundaries before returning. It flattens placement and symbolic names. Keep the original sources for macros, constraints, symbols, source locations and relocation.

ROM input needs matching `.debug.json` and `.report.json` from the same build. CRC32 detects accidental mismatches. A ROM alone cannot distinguish instructions and data. Old maps without memory segments require a fresh build. The first-line `forge-native-v1` comment preserves cartridge geometry. Manifest and command options take precedence. A comment cannot grant sensitive opcode or intentional JAM permission. Repeat `--opcodes manual` or `--opcodes experimental` and any necessary acknowledgements when exporting and rebuilding those programs.

## Two-input optimization

```powershell
forge optimize examples/constraints/pairs.ax -Omax --verify-strategy cpu --report --json
```

The `pair_proof` object includes both RAM addresses, postfix AXIR operations, replacement steps, measured instruction costs of the local fallback and replacement, candidates tried and the counterexamples that triggered another search. Full verification checks all 65,536 inputs. CPU verification also steps the candidate 262,144 times with different carry and decimal flag inputs. Counts on a local fallback can exclude improvements already made by the unary pass. Compare end-to-end runs for the actual total.

## Measured branch layout

```powershell
forge build main.ax -O2 -o plain.nes
forge profile plain.nes --frames 180 --collect-branches -o training.json
forge build main.ax -O2 --profile-use training.json -o tuned.nes
forge test tuned.nes --tests tests.json --headless --json
```

Use `--replay input.json` for a frame-by-frame controller schedule while collecting counts. The profile includes physical PRG offsets, PCs, both branch counts and omitted observations. It starts with the prepared machine, so the same checkpoint options work as for regular profiling. Use a separate run for marker profiling. Match all compiler settings to the training build. The compiler checks its original cartridge CRC and validates instruction bytes, destinations and totals. Recollect when the executable changes. Use `--profile-use` on a whole AXIOM source build for instruction layout. Use `--placement-profile` for the separate physical layout search described below.

The `feedback` result counts eligible sites and itemizes changes. `estimated_cycles_saved` sums branch and jump costs on the training input including page penalties. The program still executes both possible outcomes and preserves the order within either path. Only foreground two-way tests with simple straight-line stores to ordinary memory are eligible. The compiler skips native, exact and locally cycle-constrained routines. Changes to cycle timing can affect visible behavior. Recheck gameplay under more than one input. The sample `examples/constraints/branch.ax` has a short reproducible comparison.

## AI summaries

Use `forge context main.ax --compact --frames 120 --max-tokens 2400` to include a measured profile from reset. Without frames the summary is static. Use `forge analyze main.ax --ai --compact` to profile the first 60 idle-input frames and return warnings and hotspots. Set `--frames 0` to skip execution. The compact reports include a diagnostic histogram and keep arrays of complete records within the requested UTF-8 byte budget. The default budget is 4,000 and the maximum is 64,000. Raise it when you get E9001. The limit applies to the JSON value, excluding the line ending. Token counts depend on the reader's tokenizer.

`truncated` means some rows or fields were dropped to meet the budget. For subsequent symbol pages, add the length of `symbols` to `symbol_offset` and submit the result as `--offset`. Stop when this reaches `symbol_count`. Use the separate `lint`, `check --dependencies`, `check --ir` and `profile` queries for full records.

## Physical bus controls

```powershell
forge trace game.nes --bus --watch '$4014' --access w --steps 2000000 --json
forge trace game.nes --bus --bus-kind oam_write --frames 2 --json
forge trace game.nes --bus --address '$2000' --length 8 --cycles 60000 --json
forge trace game.nes --bus-config filters.json --steps 10000 --limit 64 --json
```

Use `--address` to record, `--watch` to stop after the first matching instruction or DMA. Both accept numeric addresses and mapped symbols. Use `--length` for an inclusive range of that many addresses. Omitting an address selects the full bus. `--access` accepts r, w or rw. Select one `--bus-kind` or supply `--bus-config` with a JSON object containing multiple filters. The latter implies `--bus`. `forge doc protocol` lists all kinds and the filter schema.

The ring holds 4,096 matched transfers by default. Use `--bus-capacity` up to 65,536. A result page includes up to 4,096 events. `--offset` excludes events up to and including the supplied event ID. For a persistent log use the stdio methods. The step cap defaults to 32 instructions for a short trace, one million with stops, or 100 million for time bounds. Explicit `--steps` can set up to 100 million. The first applicable frame, cycle, PC, step or watch target ends the trace. Check `reason`, `lost`, `dropped` and `has_more` before relying on the capture.

### Compare interrupt transfers

The replay JSON supplies `reference` and `candidate` objects with `wait` and `resume` PC addresses or map symbols, `max_frames`, a `samples` list of CPU addresses and `segments` of `[label, first_controller_mask, updates]`. Optional `transitions` lists unique one-based update numbers to exclude from ordinary foreground statistics. `active_markers` counts selected PCs outside the wait handler. The frame and update limits are 36,000 each.

`ticks.csv` appends signed savings, a transition flag and interrupt counts. Positive savings are cycles saved by the candidate. `nmi_saved` covers all wait handlers, `active_saved` covers elapsed cycles between resume and the next wait, and `foreground_saved` removes nested interrupt cycles and stays empty on transitions. `summary.json` reports per-segment and total deltas in `paired_savings` and `foreground_savings`. Percentages compare summed cycles against the reference total. A zero baseline gives null. Median averages the middle pair for an even sample count. The 95th percentile uses nearest rank. Empty samples yield null. `schedule_crc32` identifies the original schedule bytes.

```powershell
forge compare original.nes revised.nes replay.json --bus -o audit --json
```

The ordinary comparison measures the input schedule. A second deterministic execution of each ROM checks every wait and resume PC and cycle plus the requested RAM samples. It records physical reads and writes to $2000–$4017, cartridge writes at $8000–$FFFF and OAM and DMC DMA transfers. For each wait, align outer NMIs by ordinal and compare transfer type, direction, address and data in sequence. The handler's nested transfers are included. Instruction addresses and time offsets can differ. `bus.csv` records counts, equality and the first differing event number. `bus-differences.json` shows the two differing transfers, PCs and relative cycles. `--strict` treats any transfer discrepancy as a failure in addition to sampled-state or display differences.

The bus comparison covers wait NMIs. Startup, changes during active game logic, physical execution timing and the contents of unrelated RAM are outside this comparison. The audit fails on overflow. It can hold 65,536 selected records per wait and two million per ROM. Shorten long schedules if necessary.

### Interactive timing files

```powershell
forge profile examples/constraints/pal.ax --frames 10 --nmi-costs -o build/pal.json --html build/interrupts.html
forge compare old.nes new.nes replay.json -o audit --bus --nmi-costs --html audit/waits.html
```

Open the HTML file locally. The page has no network dependencies. Move along the chart with the arrow keys, use Home or End, or enter the one-based record number. **Peak** and **Next flag** find costly or unusual observations. Use **Save CSV** for the filtered rows in the chosen order. Counts, cycle totals and frame numbers come from the same execution as the JSON. Filters apply only to the table and CSV. A profile with no completed NMI still shows its measured frames.

Comparisons start on matched gameplay waits. The two **All interrupts** traces include startup and extra services, so their row numbers can differ from the wait numbers and each other. Change to the foreground metric for game logic. Marked transitions remain available for inspection and are excluded from that mean. The state comparison covers the schedule's RAM samples, OAM and last completed picture. A missing picture is flagged. Add `--bus` for ordered wait transfers and `--nmi-costs` for source line tables. The first transfer mismatch shows its address and value on each side, or which side omitted the event. `--phase all` adds an offset selector and an overview of all phases.

Reports contain basenames, scenario labels, observed controls, addresses, timing data and any included source references. They omit raw RAM snapshots and source text. Treat them as project data. Allow JavaScript to interact with a file you generated. The embedded data is escaped for the script element. A report over 48 MiB returns E8004. Shorten the capture, select fewer offsets or omit line attribution. Use a separate destination ending in `.htm` or `.html`. Timing HTML cannot be combined with branch-count collection.

### Per-interrupt source costs

With `--nmi-costs` the profiler accumulates the measured instruction intervals inside each NMI, including RTI. Source mapping uses physical cartridge offsets. A matching Forge `.debug.json` sidecar adds the source lines to a ROM input. For a CC65 game, pair `--cc65-dbg` with its own debug file. That option applies to the reference in a comparison. Use `--candidate-dbg` to specify the candidate's ld65 input. `--cc65-lines asm` chooses assembly lines for all explicitly imported mappings.

```powershell
forge profile examples/mmc3-two-windows/main.ax --frames 150 --nmi-costs -o build/costs.json
forge compare original.nes candidate.nes replay.json --cc65-dbg original.dbg --nmi-costs -o build/check
```

Each role gets three additional CSV files. Use `reference-costs.csv` and `candidate-costs.csv` for totals. A `service` is one NMI. A `tick` is one gameplay update. The `interval` indicates an interrupt during the wait or during foreground work. In the corresponding `-lines.csv` join the service number to find charges and the `source_id` to `-sources.csv` for a filename and line. An unmapped location has ID 0. Imported C labels are available as markers.

For each service, `cycles` includes nested NMIs. `exclusive_cycles` removes their duration. The latter equals `vector_cycles + oam_dma_cycles + without_oam`. A line's `cycles` includes the OAM stall, which often lands on the first read after writing $4014. Use `without_oam` to compare instruction costs without that stall. DMC delays outside OAM remain in the measured time. Unknown locations are retained in `unmapped_cycles`. NMI time, input waits and foreground time have different denominators.

The JSON response adds `nmi_sources`, an array indexed by source ID, and `line_costs` tuples `[source_id, instructions, cycles, oam_dma_cycles]` in each completed service. `nmi_costs` totals separate all, wait and foreground intervals. Truncated handlers are counted in `nmi.incomplete` and omitted from the attribution totals. Source accounting defaults to 262,144 distinct service and line pairs per ROM per run. Set `--max-nmi-pairs N` with `--nmi-costs` for a budget from 1 to 1,048,576. Larger values require more memory. Reduce the interval if an HTML page would exceed its own limit.

Compare relocations by adding `"fields":[{"name":"player_x","reference":85,"candidate":"player_x"}]` to the replay JSON. Each side accepts a CPU address or symbol, using its own map. The names must be unique and nonempty. A replay can select up to 256 byte columns across shared `samples` and named `fields`. Shared addresses come first. Each ROM's `sample_addresses` lists the resolved columns. The summary includes a mismatch count and first differing tick per named field. `--bus` checks both traces against their own resolved addresses. To compare unrelated local storage intentionally, use a separate raw-address replay.

## Clock alignment and reset

PAL cartridges also accept `--pal-oam counter` (default) and `--pal-oam mesen`. The default advances the OAM address during late PAL VBlank. The comparison mode uses the evaluation sequence tested against Mesen 2.1.1. The modes can produce different sprite data for late DMA. Select the same mode when loading states or verifying audiovisual recordings. Startup origin, NMI polling and sprite refresh are independent. Non-PAL execution rejects an explicit PAL OAM mode.

Use `forge profile examples/constraints/pal.ax --frames 10 --json`. PAL reports include `pal_oam_dma.transfers`, `overlaps` (affected uploads), `refresh_writes` (affected bytes), `first_overlap` and `last_transfer`. Each position records the CPU cycle and PPU scanline and dot at the final bus write plus that upload's affected byte count. The totals include foreground transfers. `nmi.pal_oam_overlaps` counts completed services with a DMA overlap, and each such service's DMA summary appears in `nmis`. Direct writes to OAMDATA and its mirrors add `pal_oam_cpu` with `writes`, `refresh_writes`, `first_overlap` and `last_write`. Each write includes the physical CPU cycle, scanline, dot, bus address, canonical register, value and `dummy` indicator. A read-modify-write drives two bytes. The profile covers foreground writes too. An NMI row covers writes attributed to that handler. Intervals without direct writes omit this field. Use `no_pal_oam_cpu_overlap` in a frame test to require at least one direct write and no direct writes during refresh. See hardware models.

```powershell
forge run demo.nes --phase 3 --headless --frames 60
forge run demo.nes --phase 3 --load-state warm.state --soft-reset --frames 1
forge compare cc65.nes packed.nes replay.json --phase all --workers 2 --bus -o build/sweep
```

`--pad-wiring nes001|nes101|famicom|hvc001` selects the controller port model independently of region. The default is `nes001`. Port one retains the charged bus bits in mask $E0 on the original NES, $E4 on the top-loader and $F8 on the two Famicom models. Port two uses $E0. `famicom` uses AV-style reads. `hvc001` also shifts the controller on repeated DMA reads. This models the input port wiring, without a microphone or extra controllers. Use matching wiring for checkpoints and AV playback.

`--phase N` advances the initial PPU alignment by N master ticks. The default is zero. NTSC accepts 0–11, PAL 0–15 and Dendy 0–14. Use `--region` to override the cartridge profile. Runs, Probe, tests, measured summaries, traces and both passes of a transfer comparison use this setting. Checkpoints require the original timing profile and offset. `--soft-reset` presses the reset button after restoring any state or battery data. RAM survives and timing counters restart.

Use `--startup-origin mesen --nmi-polling mesen` with phase zero to replay Mesen 2.1.1's startup convention and taken-branch NMI poll position. Each independent setting defaults to `native`. Specify the same settings when loading a saved state. These are emulator comparison settings, with no guarantee that a specific physical console agrees.

Use `--ppu-warmup` to test initialization. Writes to $2000, $2001, $2005 and $2006, including mirrors, drive the bus but have no register effect until dot 1 on the first prerender line after reset. This opt-in model uses the selected timing origin and phase. The default accepts early writes for compatibility. Match this setting across state and audiovisual replay. A test can override it with `"start":{"ppu_warmup":true}` or `false`. Assert `timing.ppu_warmup` to check the selected model and `ppu.write_inhibit` to check the current write gate. This is an approximation of console startup, with no simulation of analog power ramps.

`--mmc3-revision a` selects the IRQ counter that requires decrementing to zero. `--mmc3-revision bc` also fires when it reloads zero. Standard mapper 4 and NES 2.0 submapper 2 default to `bc`. Submapper 4 defaults to `a`. Supply the same setting for save states and recordings. Unsupported boards reject an override. Check `mmc3_board` in run, profile and benchmark JSON. Each cartridge in a comparison reports its own effective model. MMC6 without a matching 1 KiB declaration, MC-ACC memory and IRQ reload assumptions and T9552 scrambling are approximations. Their reports have `approximate: true`, a limitation and no selectable revision.

Only `compare` accepts `--phase all`. It runs one independent comparison per alignment with one worker by default. Select 1 through 8 workers for this command. The output directory contains ordered `phases.json`, `phases.csv` and a complete comparison in each numbered subdirectory. Positive paired savings mean the candidate NMI took fewer cycles. A strict run fails on any unexpected state, picture or requested bus mismatch at any offset. This sensitivity experiment uses the integrated core. Verify physical timing separately.

For an offline native example, use `forge doc tidelight.asm` and assemble its contents with `--mapper mmc3 --prg 64 --chr 8 --opcodes official`. `forge doc bus` explains the physical CPU bus view and its validation.

## Hardware lint

`forge lint main.ax --json` follows branch paths in linked code. Its potential warnings include unfinished address pairs, mixed scroll and address writes, NMI re-enabling, DMA from I/O, nonzero OAM offsets, masked MMC3 RAM and indexed dummy reads. The `related` location identifies an earlier access when known. It recognizes mirrored registers and retains only facts shared by incoming paths. Unknown pointer targets, calls and bank changes can discard knowledge. A lint pass cannot certify safe timing.

For Dendy builds, `forge lint main.ax --region dendy --nes2 --json` checks the linked period of short PPUSTATUS waits. W1027 reports `loop_cycles`, `frame_cycles` and `polls_per_frame` at the status read, plus the return edge in `related`. A 13-cycle loop can read 2,728 times per Dendy frame, repeating a VBlank-suppressing alignment indefinitely. Optimized Dendy builds lower the common empty AXIOM high-bit wait to a 9- or 10-cycle loop. Use `-O0` or `@opt(exact)` to inspect the unspecialized form. For assembly, keep a BIT/BPL pair and the address after the branch on the same page. In AXIOM, prefer `nes_boot` from the standard library. The check covers up to 32 same-bank instructions, one conditional branch, absolute status reads and a small set of flag operations and jumps. Unknown control flow, DMA and interrupts can change timing. Verify startup separately.

## Frame-by-frame audio and video verification

```powershell
forge run game.nes --frames 180 --pad right --record-av walk.json --json
forge run game.nes --verify-av walk.json --json
forge run game.nes --replay inputs.json --record-av route.json --json
```

`--record-av` saves the held controller bytes, CPU and PPU timing, sample count, RGBA8 and PCM checksums at every frame boundary. The headless recording contains no samples, screenshots, ROM or saved state. Provide 1 to 36,000 frames or an input file of byte pairs. A recording is limited to 16 MiB. Verification reads inputs and duration from the recording and checks the ROM, timing options, starting state and final checkpoint. Reapply the same `--load-state`, initial battery RAM and timing options if used. Preserve a copy of the starting battery data when recording a game that saves changes. Use the same executable for both runs.

On the first divergence, verification returns exit code 1, the completed count, the observation number, the first differing field and the expected and actual values. Frame observations start at one. Zero identifies the initial state. `run` and `debug` report `audio` for the latest complete mono PCM block. A test step can check `pcm_crc32` alongside `frame_crc32`. The PCM checksum covers the 44,100 Hz float samples in little-endian order before playback volume and host conversion. These checksums detect regressions. They do not establish hardware accuracy.

## Link decisions

Use `forge link main.fobj --library resources.flib --report --json` to inspect which members were included, the symbol that caused each extraction and the packed or discarded sections. The report also appears alongside the image in `.report.json`. This helps distinguish a large reachable lookup table from unused archive data.

Use `--placement-search N` on `build`, `check` or `link` to give the linker 1 to 1,000,000 additional placement probes for `.pack` sections and explicitly movable `.slide` origins after dead-section elimination. The ordinary placement remains the default. An explicit search adds `link.placement` to the report and rechecks each trial against the native linker constraints. A valid alternative can also rescue a failed layout. For project limits, typed cycle and stack budgets and register contracts, `link.placement.constraints` counts validated layouts and rejection codes. These checks cover the root and the library members selected by symbol resolution. The final image still goes through the normal resource checks. Use the same limit to build the cartridge for branch profiling and to consume its profile.

```powershell
forge build game.asm --opcodes official --placement-search 1000 -o game.nes --json
forge asm game.asm --opcodes official -o game.fobj
forge link game.fobj --opcodes official --placement-search 1000 --report -o linked.nes --json
```

Compare `baseline` with `selected`. The `budget_max_sum` field sums individual native `.budget` upper bounds. Separate budgets can be mutually exclusive. The `indexed_crossings` field counts site and index combinations for all 256 possible byte indices. For a specific workload, measure a replay. Check `probes`, `trials`, `verified`, `rejected` and `stop` to see how far the finite search ran. Its result only compares layouts actually explored.

A deliberately tight AXIOM example is `examples/constraints/layout.ax`. `forge check examples/constraints/layout.ax` reports E0162. Add `--placement-search 100 --json` to obtain a layout meeting the 16-cycle deadline. The linker considers only explicitly relocatable sections. It cannot move a fixed `@at` address.

For example, `@bank(0) @slide($90f6,$9100)` lets AXIOM move a routine within eleven specified addresses. Ordinary builds use $90F6. With `--placement-search 100`, inspect `link.placement.slides` for the selected start.

### Measured branch costs in placement

```powershell
forge build game.asm --opcodes official -o nominal.nes
forge profile nominal.nes --frames 5 --collect-branches -o game-counts.json
forge build game.asm --opcodes official --placement-search 100 --placement-profile game-counts.json -o weighted.nes --json
```

The profile weighs taken page crossings in movable code. The result under `link.placement.profile` gives the sampled sites and counts, omitted observations and estimated penalties before and after placement. The estimate holds path frequencies constant. Replay the result under representative input and check cold paths separately.

Use an unsearched build for the placement recording. `--placement-profile` requires `--placement-search` and at least one live `.slide` or `@slide` routine. It works with assembly, AXIOM and object links. E3115 covers malformed profiles, a different nominal ROM, a physical site or target that no longer matches, and missing eligibility. Data without recorded visits remains subject to static checks, including deadlines. If using AXIOM `--profile-use` as well, that pass consumes the matching unweighted instruction profile first. The placement profile must then match the nominal output of that guided compilation. A frequency estimate never authorizes an otherwise illegal placement.

## Linked resource budgets

```powershell
forge check main.ax --memory-map --max-zp 176 --max-ram 1200 --max-prg-bank 7800 --json
forge inspect game.nes --memory-map --json
```

Limit occupied **bytes** with `--max-zp`, `--max-ram`, `--max-sram`, `--max-prg`, `--max-chr`, `--max-prg-bank` and `--max-chr-bank`. The bank limits apply separately to each physical bank. Manifest keys under `[limits]` are `zp`, `ram`, `sram`, `prg`, `chr`, `prg_bank` and `chr_bank`. For example, add `limits.zp = 176` at the top level. The strictest declared value from the command line, source, manifest and selected objects wins. Object compilation records constraints for final linking. Allocation errors stop output publication.

`memory` contains per-region capacity, used, free, shared, largest_gap and max_bank_used. `--memory-map` adds the segments and gaps per bank. The end of each range is exclusive. RAM locations are absolute, PRG and CHR offsets are relative to their bank. CPU stack page $0100–$01FF is outside ordinary RAM. The 32-byte AXIOM zero-page reservation counts once per linked image. Native routines must declare their actual allocations. Numeric equates or untracked pointers cannot tell the linker how many bytes they use. For a .nes file, keep the corresponding CRC-matched debug sidecar to retain the layout.

## Configuration and policy

The project manifest is Forge.toml. Without `source` the driver tries src/main.ax then main.ax. Fields are optional. Cartridge settings in AXIOM supersede manifest defaults. Command-line settings take precedence. PRG and CHR capacities use integer KiB. Allocation limits use bytes.

```toml
source = "main.ax"
opcodes = "stable"
opt = "O2"
checks = false
mapper = "nrom"
prg = 32
chr = 8
region = "ntsc"
mirroring = "horizontal"
battery = false
nes2 = false
submapper = 0
```

Build, check, compile and link accept `--deny-assumptions`. W1024 records each declared private-local promise in `assumptions`. The strict flag rejects reliance on it with E0225, including promises carried by AXIOM objects selected by the linker. This option addresses explicit AXIOM assumptions. Native assembly still requires ABI review.

For UxROM, CNROM and AxROM, NES 2.0 submapper 1 specifies a board without bus conflicts. Submapper 2 combines the CPU and PRG byte with bitwise AND. The default 0 leaves the hardware unspecified and this emulator assumes no conflict. Use `--nes2 --submapper 2` to exercise the conflict board. Unsupported selections raise E0239. See [NESdev submappers](https://www.nesdev.org/wiki/Submapper).

For SL-5020B, use `forge new Split --mapper sl5020b` or `--mapper 12`. For native assembly pass `--mapper 12 --nes2 --submapper 0 --prg 512 --chr 512`. The extra CHR bank control at `$4132` needs dedicated hardware. The Lite checker rejects this extended target. Probe shows both A18 bits, CHR pages 0–511 and the MMC3A IRQ state. See `forge doc std/sl5020b.ax`.

For VRC4a, use `forge new wide --mapper vrc4a` or `--mapper 21`. The template sets NES 2.0 submapper 1. When assembling manually specify `--mapper 21 --nes2 --submapper 1 --prg 256 --chr 512`. Select normal PRG mode at $9004 from $E000 before using the remaining windows. Verify the board revision, address wiring and programmer support for all nine CHR bits before choosing this target.

Use `--mapper`, `--submapper`, `--region`, `--prg`, `--chr`, `--mirroring`, `--battery` and `--nes2` to override supported board settings. Device regions are ntsc, pal and dendy. `--checks` enables dynamic array checks and run-time assertions. Checked arithmetic remains checked independently.

| `--opcodes` | Permitted operations |
|---|---|
| official | Documented executable encodings only. Data can contain arbitrary bytes. |
| stable | Default. Allows approved stable undocumented encodings, including automatic selection when proven safe. |
| manual | Only documented code is automatic. Explicit assembly may request stable extras. Hardware-sensitive instructions also require `--allow-sensitive`. |
| experimental | Includes hardware-sensitive encodings and emits compatibility data. Experimental modeling is profile-specific. |

Intentional halt encodings require manual or experimental policy and `--allow-jam`. The compiler never synthesizes them. `--lxa-mask ff` selects a different immediate LXA model for emulator inspection. Consult `forge doc isa` for individual encodings and their limitations.

## Optimization controls

Omit the flag for O2. `--release` selects O3 when neither project nor CLI gives an explicit level. Local AXIOM attributes can override a function. O0 uses direct codegen. O1 and O2 share local simplifications. O3 enables more register, loop and flag optimizations and short bounded synthesis. Os and Oz share the current size-oriented pass set. Omax increases the default search budget to 16,384 candidate extensions per expression. Cost estimates describe local rewrites. Use actual execution for workload comparisons.

```powershell
forge optimize main.ax -Omax --superopt exhaustive --max-length 2 --work 65536 --report
forge build main.ax --opcodes official -Os
forge build main.ax --opcodes stable -O3 --superopt balanced --cache .forge
```

`--superopt` accepts off, fast, balanced, aggressive or exhaustive. Budgets are 0, 128, 1,024, 16,384 and 65,536 extensions. `--work N` overrides the limit. `--window N` caps the source window at up to 128 primitive steps. `--max-length N` bounds generated sequences at up to 8 steps, default 2 for exhaustive and 4 otherwise. `--memory-kib N` bounds search state storage conservatively in units of one state per KiB. `--time-ms N` adds a wall-clock deadline per search, which can vary by machine. Omit it for reproducibility. `--cache DIR` enables persistent proof reuse. `--no-cache` disables it. The compiler rechecks cached proofs over the full byte domain and rejects steps outside the active instruction grammar. The same deadline covers cache reads, candidate search and verification. Long checks poll at 256-input intervals or less. Filesystem and assembler calls can finish after the deadline. Exhaustive runs bypass persisted records and repeat the traversal. Exhaustive means within the specified finite grammar, cost and resource limits. A timeout or incomplete exhaustive traversal keeps the original sequence.

Every accepted Crucible change includes its input and replacement steps, [cycles, bytes] costs, candidate count and verification mode. Use `--workers 1` through `--workers 32` to evaluate independent unary windows in parallel. Two-input windows use the actual selected instruction stream and run in emission order. The memory limit applies per active search. Code selection remains deterministic under work limits. `--goal balanced` requires no increase to either cost. `--goal speed` prioritizes cycles then size and `--goal size` reverses that order. A negative saving reports a tradeoff. These settings apply to Crucible's local search.

The default `--verify-strategy domain` checks all 256 inputs of each pure byte expression against the typed semantics. `--verify-strategy cpu` also assembles the proposed sequence and runs 1,024 cases in the reference processor, including incoming carry and decimal bits. These checks apply to expressions with no live output flags. The initial read remains present, including on a volatile operand. Automatically selected ALR requires stable or experimental policy on the enclosing unit and function.

### Paired RAM stores

```powershell
forge optimize examples/constraints/stores.ax -Omax --superopt fast --opcodes stable --verify-strategy cpu --max-length 5 --report --json
```

`store_proof` describes two consecutive AXIR writes to distinct internal RAM bytes. Crucible tries a load, optional carry setup, a read-modify-write operation with an accumulator operation, and a store. Under stable or experimental policy it can use SLO, SRE, RLA, RRA or ISC. Official and manual mode select documented instructions. The length limit counts the actual candidate instructions for this search. Each selected sequence must improve the measured cost of the previous lowering under the chosen objective. The scratch stack is internal. No interrupt handler, native block, opaque pointer or hardware-register mapping may be present.

The certificate records the updated address, result address, optional second input, both original postfix expressions, assignment order and selected machine instructions. The domain covers all 256 or 65,536 input states. The output pair and any alias between a read and the result store are part of the proof. The operation may change A and the arithmetic flags. No flags are live across this boundary. In CPU mode the verifier also assembles and executes the chosen instructions under four initial carry and decimal-bit combinations, checks the cycle count, all three bus writes including the dummy write, and verifies the other registers. The original sequence is retained on failure.

## Build measurements

`forge bench demo.ax --iterations 21 --frames 600 --json` reports first and repeated whole builds in microseconds and `median_rebuild_ns` in nanoseconds. Every measured rebuild must emit the first ROM byte for byte. Source loading for the entry precedes the timer. The `stages.timings` entries give the minimum, median, nearest-rank p95 and maximum in nanoseconds, excluding the first build. Inputs include manifest reading and include expansion. Parse includes lexing. Emit includes Crucible. Metadata includes any extra profile-guided assembly and link. Assembly uses the final source. Bindings includes storage validation and input cleanup. Resources includes linked constraints. `source_bytes_per_second` uses the expanded AXIOM or assembler input byte length and its stage median. File-based binary and native includes contribute work but are outside the assembler byte count. Stage medians need not sum to the whole-build median.

## Debug a CC65 program

Pair a trusted game with the debug data from the same ld65 link. The following command opens Probe with the supplied game's original symbols.

```powershell
forge debug game.nes --cc65-dbg game.dbg
forge inspect game.nes --cc65-dbg game.dbg --symbols --json
```

The optional `--cc65-lines c` preference overlays C source ranges on the individual assembly instructions that they contain. This is the default. Use `--cc65-lines asm` to stay with assembly, or `--cc65-dbg` alone on native programs. These flags work for input ROMs with run, debug, test, profile, inspect, disasm and trace. Keep the relative source files near the ROM for the graphical viewer.

The [ld65](https://cc65.github.io/doc/ld65.html) v2.0 debug file has no cartridge checksum. Load it explicitly with its own ROM. Confirm the file pair before interpreting a line. The importer checks physical bounds, instruction widths and conflicting assignments. It ignores typed data spans, uses exact one-instruction assembly spans, and reports ambiguous labels and skipped spans. It cannot authenticate the source or certify opcode policy. A same-length edit can still be mapped to an outdated source line. Use the original matching project and its settings when regenerating the data. Limits include 16 MiB of UTF-8 debug text, 262,144 records, 524,288 line references and an estimated 32 MiB for the mapped listing. Multi-output layouts, trainers and banked CPU addresses wider than 16 bits are unsupported.

## Emulation

For a cartridge with a battery, pass `--sram PATH` to use a raw save file. Explicit NES 2.0 saves concatenate the declared PRG NVRAM followed by CHR NVRAM, up to one MiB each. A PRG-only save retains its existing byte layout. A size mismatch fails before the program runs.

Use `--headless`, `--frames N`, `--cycles N`, `--steps N`, `--watch ADDR` or `--until SYMBOL` to run without a window. With no length, a headless run advances one frame. `--pad right+a` controls port 1. `--replay inputs.json` reads [pad1,pad2] numeric pairs in serial order. `--screenshot PATH.png` saves RGBA output. `--load-state`, `--save-state` and `--sram` take paths. Only load trusted checkpoints compatible with this build and cartridge. Interactive battery cartridges automatically use a neighboring .sav file if no explicit save or state is specified. `--region` can override the detected timing profile. Addresses accept decimal, 0x-prefixed hex or dollar-prefixed hex. Quote dollar addresses in PowerShell.

`forge doc TOPIC` works offline. Topics include start, mmc3, cli, axiom, asm, isa, opcodes, mappers, cartridges, tests, probe, protocol, diagnostics, assets, stdlib, modules, std/nes.ax, std/vram.ax, std/vram_burst.ax, std/mmc3.ax and std/mmc3_pages.ax.

`forge doc license` shows the terms for the tools, game code and graphics, including the full MIT, 0BSD and CC0 1.0 texts. Use `forge doc notices` for dependency notices and `forge doc rust-notices` for the Rust library's HTML notices.
