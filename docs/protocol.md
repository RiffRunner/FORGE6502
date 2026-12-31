# FORGE6502 stdio protocol 1

Run `forge serve --stdio` in a trusted local project. One process owns one build cache and one independent emulation session. The server reads UTF-8 JSON Lines and writes one response line per request, in order. Closing standard input ends the server. It opens no port. Paths refer to local files with the privileges of the process. Use a separate workspace and operating-system permissions if an untrusted client supplies requests.

After `load`, request `frame_digest` or `audio_stats` without advancing emulation. The digest includes frame number, cycles, instructions, scanline, dot, controller bytes, sample count, `frame_crc32` and `pcm_crc32`. The audio report gives sample rate, sample count, peak, RMS level, clipped sample count and PCM checksum for the latest completed audio block. Use `frames` before sampling a sequence at whole frames. CRC strings use eight lowercase hex digits.

```jsonl
{"version":1,"id":1,"method":"check","path":"main.ax","opt":"O2","opcodes":"stable"}
{"version":1,"id":2,"method":"symbols","offset":0,"limit":12}
{"version":1,"id":3,"method":"load"}
{"version":1,"id":4,"method":"frames","count":12}
{"version":1,"id":5,"method":"snapshot","name":"before"}
{"version":1,"id":6,"method":"pad","buttons":"right"}
{"version":1,"id":7,"method":"frames","count":10}
{"version":1,"id":8,"method":"memory","address":"skiff","count":1}
{"version":1,"id":9,"method":"diff","name":"before","limit":5}
{"version":1,"id":10,"method":"screenshot","path":"build/after.png"}
```

A successful memory request in the generated Lumen Relay game returns `{"version":1,"id":8,"result":[150]}`. A failed request returns `error` instead of `result`. Diagnostics carry a stable code and message. Source failures can include file, span, certainty and an array of suggested edits. A failed request leaves the server running. Requests and responses have a 1 MiB limit. Keep the serialized id within 256 bytes. For paginated methods, specify zero-based `offset` and `limit`. The default limit is 32, the usual maximum is 2,048. Results include `total`, `offset` and `items`. Reduce the limit if a response would exceed the byte cap.

## Source and build requests

Every request must use numeric `version` 1. `method` is a string. The first source request defaults to main.ax. Supply a file path with `path`. Send `source` to override its text in memory. Omit both to reuse the last successful unit. A disk-backed unit rereads the entry. A virtual unit retains the last accepted text. AXIOM includes can also live in memory. Native assembly, binary data and manifests use disk. The built-in standard library remains read-only. Changes to dependency bytes, the manifest or build options invalidate the cached build. Reuse is whole-unit, with a fresh compile when inputs differ. Optional fields include `opt`, `opcodes`, `superopt`, `work` as strings and `checks` as a boolean.

| Method | Request fields and result |
|---|---|
| version | Executable, architecture and protocol version. |
| cart | For a Lite cartridge check, supply `path` or both `prg_kib` and `chr_kib` as integers. With neither, returns the catalog. Optional `mapper` is a profile name or numeric ID. Inspect `status` and `conflicts` before `within_rom_limits`. Uses the file on disk and leaves the loaded project and debugger unchanged. |
| assets | Set `path` to the source and `out` to the destination directory. The required `action` is `convert` to write or `verify` to compare without writing. Optional `options` accepts an object or a settings path. Independent of the project cache. |
| explain | `code` selects a diagnostic explanation. |
| check | Parse, type, optimize, assemble and link in memory. Reports resource totals, CRC32, revision and cache_hit. |
| documents | Page entry and AXIOM include paths, origins, revisions and byte counts. |
| locations | Page original and expanded line numbers and byte starts in expansion order. |
| edit | Supply `revision` and `edits`. Checks the changed virtual entry and updates the cache only on success. |
| build | Same work as check and writes a cartridge and maps in build/. |
| compile | Writes a relocatable .fobj. A library member need not have a reset routine. |
| source, format | Page the entry's lines or their formatted form. Returns the original revision and byte count of the returned document. Use an explicit std/nes.ax path to read a built-in source. |
| ast | Complete expanded syntax tree, subject to the response cap. |
| effects | Page objects with `name` and `direct` source effects, or supply `name` for a transitive summary. Inspect `reads`, `writes`, `indexed_bus_reads`, `unresolved` and optional `disjoint`. |
| ir | Page optimized routines with typed actions. |
| assembly, listing | Page assembler lines or linked instruction rows. |
| cfg, call_graph | Linked per-instruction control-flow rows, or typed function edges. |
| symbols, symbol, type | Page symbol and address pairs. The latter two take `name`. Symbol includes a signature or native binding where available. Type queries return a data declaration. |
| dependencies, optimizations | Read input paths or page the transformation log. |
| lint | Page static diagnostics. |
| locals | Page the fixed local bindings with lexical lifetime, slot and ownership data. |
| context | Build summary with paged symbols, signatures and dependencies. Optional `frames` adds measured idle timing. |
| analyze | Summary, paged diagnostics and optionally `frames` of idle execution, up to 3,600 from reset. |
| test | Supply the test array in `tests`. See `forge doc tests`. |
| load | Load the current source or a `path` ending in .nes into a fresh machine. Compilation alone leaves the current machine untouched. |

A revision is the eight lower-case hex digits of the entry's UTF-8 CRC32. It is a stale-edit check. For an edit send an ordered array of up to 1,024 objects such as `{"start":14,"end":15,"text":"8"}`. Offsets are bytes of the same original entry, the end is exclusive and edits must not overlap or split a UTF-8 character. Send `source` on a check for a full replacement. Edits do not write the source file. Sending `path` explicitly reopens the disk file.

On a new AXIOM build, `parse` reports `mode`, `unit_bytes`, `parsed_bytes`, `reused_bodies` and, for a block replacement, `function`. All sizes refer to the expanded unit. `body` reparses one function body including its braces. `unchanged` reuses syntax when the expanded text matches byte for byte. `full` parses the entire unit. Only the last parsed unit is kept. Type checking, optimization, assembly, linking and contracts run again for all three modes. If `cache_hit` is true the previously linked build was reused and `parse` is absent. A failed build keeps the previous accepted project and clears the syntax snapshot.

`load`, `test` and measured `analyze` or `context` requests accept `"ppu-warmup":true` to inhibit writes to four PPU registers through startup. The default is false. A non-boolean value fails the request. The load response includes `ppu_warmup` and `ppu_write_inhibit`. Inspect `info.ppu.write_inhibit` for the active gate after stepping or resetting. Save states and reverse execution retain the chosen timing profile.

PAL execution accepts `"pal-oam":"counter"` (default) or `"pal-oam":"mesen"` in the same startup options. Look for `pal_oam` on the loaded state or the profile. Only select this option for PAL. If you change it, start a fresh session or load the cartridge again. Checkpoints and recorded audiovisual tests must use matching settings. Profiles include `pal_oam_dma` for PAL with upload and affected-byte counts and the final bus coordinates of the first overlapping and most recent transfers. `nmi.pal_oam_overlaps` counts completed NMI services with any DMA overlap. The overall DMA counters include foreground uploads. For direct CPU writes to OAMDATA the profile and affected NMI rows include `pal_oam_cpu` with `writes`, `refresh_writes`, `first_overlap` and `last_write`. The latter two entries include `cycle`, `scanline`, `dot`, `register`, `addr`, `value` and `dummy`. A first overlap can be null. With no such writes the profile omits the object.

Use `"pad-wiring":"nes001"` on load to select the default controller port. Other choices are `nes101`, `famicom` (AV) and `hvc001` (original). `pad_wiring` in state and profile responses records the active setting. Checkpoints preserve that choice through reverse execution.

On a standard MMC3, `load` accepts `"mmc3-revision":"a"` or `"mmc3-revision":"bc"`. For the effective revision read `mmc3_revision` from the response. Mapper 4 also returns `mmc3_board` with `submapper`, `model`, `default_revision`, `overridden`, `approximate` and `limitation`. Profiles retain this information and reverse steps preserve the selected model. A null revision indicates a board without that option.

Instruction rows contain file offset including the NES header, physical bank, CPU address, source filename, one-based line, assembly text and base cycles. The `location` in a CPU response is null without a matching CRC and mapped instruction. Optimized-away values have no runtime location. AST and IR spans refer to the expanded unit. Linked rows and front-end errors map back to included sources. Build debug maps record `source_crc32` per text input, including native assembly. If selected modules supply conflicting revisions for one path, `source_conflicts` names that path and its revision is omitted. ROM equality alone does not imply source line equality.

Omitting `path` keeps options from the last successful build. A new explicit `path` selects a fresh set. Pass `null` to clear a previous option, including `profile-use`. Use booleans for `checks` and `deny-assumptions`. The latter rejects explicit unverified storage assumptions with E0225. An ordinary build report includes `assumptions` with W1024 records. Counts, work limits and `max-zp`, `max-ram`, `max-sram`, `max-prg`, `max-chr`, `max-prg-bank`, `max-chr-bank` can be unsigned numbers or numeric strings. An existing `profile-use` path is tracked as a dependency.

The `context` result and compact `analyze` accept `max-tokens` as an unsigned number, with 4,000 by default and 64,000 maximum. It bounds compact UTF-8 JSON bytes in `result` excluding the outer protocol envelope. `truncated` marks omitted fields or shortened arrays. Add the returned number of `items` to `offset` until reaching `total`. `compact` is a boolean. If space is tight, the NTSC VBlank summary in `ntsc_vblank` keeps the pass result, counts, minimum slack and first failure location while omitting detailed event data. Request a larger budget for full timing details.

Additional string-valued build options are `workers`, `memory-kib`, `time-ms`, `max-length`, `window`, `verify-strategy` and `goal`. See `forge doc cli` for bounds and proof semantics. Optimizations can include a structured proof with exact machine-cost changes and the number of CPU cases.

For a linked source build, `"placement-search":1000` adds a finite search over packed positions to `check` and `build`. Values in 1..1000000 count additional gap probes. Inspect `result.link.placement`. Omit the key to keep the current value within a session, or send `null` to restore default placement. A new source path resets inherited options.

To weight taken page crossings, provide `"placement-profile":"samples.json"` alongside `"placement-search":1000`. Collect the counts from the corresponding nominal cartridge with `forge profile --collect-branches`. Inspect `result.link.placement.profile` for the estimate. Profile contents participate in cache invalidation. Clear the profile with `null` before removing the search budget or compiling a relocatable object. Failed builds leave the last successful project available.

## Cartridge planning

~~~jsonl
{"version":1,"id":4,"method":"cart","mapper":4,"prg_kib":512,"chr_kib":512}
{"version":1,"id":5,"method":"cart","path":"Cloudwake-Express.nes","mapper":"mmc3"}
~~~

This is a read-only size check against the [Lite profiles](cartridges.md). Status is `catalog`, `within_limits`, `review` or `unsupported`. A valid request with no matching profile returns a result with `unsupported`. Invalid requests or damaged files return an error. A conservative build gate requires `status == "within_limits"`. Every response that evaluates a profile has `hardware_verified: false`. There is no communication with a programmer or a console.

## Editing more than one document

Send `documents` on `check` to stage included AXIOM text alongside the entry. A successful build keeps the buffers for subsequent requests without `path`. Paths resolve relative to the entry under the include rules. A new file may use an existing project directory. Each request may name a file only once. The session holds up to 128 included buffers totaling 4 MiB. An unsaved buffer may be present without being used. The `documents` query reports `included` for each one.

```jsonl
{"version":1,"id":1,"method":"check","path":"main.ax","source":"include \"state.ax\"\ninclude \"tick.ax\"\n@reset fn main(){update() loop{}}","documents":[{"path":"state.ax","source":"zp pos:u8=3"},{"path":"tick.ax","source":"fn update(){pos +%= 1}"}]}
{"version":1,"id":2,"method":"documents"}
{"version":1,"id":3,"method":"edit","documents":[{"path":"state.ax","revision":"179a035a","source":"zp hero:u8=3"},{"path":"tick.ax","revision":"311d1504","edits":[{"start":12,"end":15,"text":"hero"}]}]}
{"version":1,"id":4,"method":"source","document":"tick.ax","exact":true}
{"version":1,"id":5,"method":"symbol","name":"hero"}
{"version":1,"id":6,"method":"locations","limit":3}
```

An `edit` checks each included document’s current revision. For a new missing file use `revision: null`. Use either `source` for a full replacement or `edits` for byte ranges. Use `source: null` to drop a buffer and read from disk. Supply an entry revision and `edits` in the same request to update the entry too. For a documents-only edit an optional entry revision guards against concurrent entry changes. On a stale revision, path error or compile or link error the last accepted entry and included buffers survive unchanged. A successful edit does not save sources, rebuild sidecars or restart the emulator. Use `build` to publish outputs and `load` to replace the machine. An explicit new `path` starts a fresh set of include buffers and options.

For `source` and `format`, set `document` to an included path. `exact: true` returns `line`, `text` including the line terminator, `start` and exclusive `end` per item. Use the raw `source` form for edits. The formatter reports offsets for its output. Revisions always refer to the original. A symbol or local binding’s `source_location` maps to its original file, revision and byte span when known. The `locations` page translates expanded AST or IR positions. Lines and byte columns start at one. File byte offsets start at zero. Path and revision are also present on located front-end errors.

## Timing in a session

`load`, `test` and measured `analyze` or `context` requests accept a numeric `phase`, independent `startup-origin` and `nmi-polling` strings (`native` or `mesen`), a `region` string and a hexadecimal `lxa-mask` string. These machine settings belong to the request and do not become cached build options. For example, `{"version":1,"id":2,"method":"load","path":"demo.nes","region":"ntsc","phase":11}` uses the last of twelve NTSC offsets. A rejected load retains the current machine. Reverse replay uses its original timing and CPU settings. `info` reports `phase` and `phase_period` in master ticks, plus `startup_origin` and `nmi_polling`.

When loading a compiled .nes file, supply `"cc65-dbg":"game.dbg"` for an ld65 v2.0 source map. Optional `"cc65-lines":"c"` or `"cc65-lines":"asm"` selects the line preference. The load response's `cc65` object contains coverage, ambiguous symbol count, skipped spans and `rom_pair_verified:false` because the format lacks a ROM checksum. The setting is specific to this load. Use `source_listing` to page the resulting map.

## Probe requests after load

Use a number, a numeric string (decimal, $hex or 0xhex) or a mapped symbol in `address`. A missing symbol is an error. Execution is instruction-granular. CPU-cycle, scanline and frame targets may finish after the boundary by one instruction or a DMA stall.

| Method | Request fields and behavior |
|---|---|
| cpu, info, mapper | CPU and source position, full hardware information, or mapper registers and mapping. |
| disasm | Optional `address`, `count` up to 1,024. |
| history, calls | Recent execution and compact call stack. |
| source_listing | Page the machine's actual linked instructions, in physical ROM order. This stays attached to the loaded machine when another project is edited. |
| nmi_history | Completed NMIs, newest return first. Reports absolute start, handler entry, exit, cycle cost, DMA cost, nesting, return scanline, dot and deadline status. |
| nmi_costs | Break down one retained NMI by `group`, either `line` (default) or `instruction`. Choose `index` from `nmi_history`, default 0. The most expensive rows come first. |
| reverse_nmi | Restore the first handler instruction after the vector, using the same `index` and `budget` as `nmi_history`. The response includes the previously completed `service`. |
| source_history | Mapped entries from checkpoint replay, newest first. Filter by `language`, `file` and `line`. Accepts `budget`, `offset` and `limit`. |
| reverse_source | Restore the state immediately before a source entry executes. Use the same filters and `budget` as `source_history` and choose an `index`, default 0. |
| call_frames | Active frames with PRG mappings and stack bytes, innermost first. Accepts `offset` and `limit`. |
| reverse_call | Rewind to the entry of active frame `index`, default 0. The `budget` counts replay instructions. |
| memory | `address`, optional `space` of cpu, ppu or oam and `count` of 1–4,096 bytes. Debug reads have no bus side effects. |
| poke | Write a byte `value` to internal CPU RAM at `address`. |
| pad | Set `buttons` such as `a+right` or `none` on `port` 0 or 1. Persists until changed. |
| replay | Supply `inputs` as up to 3,600 [pad1,pad2] integer pairs, one per frame. |
| reset | Power-cycle the loaded cartridge. Battery data survives. |
| soft_reset | Press reset while keeping CPU RAM and controller contacts. Restart cycle counters and trace. |
| step, cycles, frames | Advance `count` instructions, CPU cycles or frames. Default one. Limits are 1,000,000, 100,000,000 and 3,600 respectively. |
| run, until | Execute until a stop, optional `budget` in cycles, or an address for until. Optional `bank` on until restricts the mapping. |
| cursor, scanline | Supply `file` and `line` for a linked source line, or `line` alone for a scanline. |
| source_step | Advance to the next mapped line entry. Set `"language":"axiom"` to skip native instructions and `"over":true` to skip nested calls and interrupts. |
| over, out | Step an instruction and follow observed nested frames to their return, or run until the current frame ends. |
| breakpoint | `address`, optional `condition` or `remove:true`. Up to 512 PC stops. |
| watch | `address`, optional inclusive `end`, `access` of read, write or rw, and optional `condition`. |
| watches | Read or atomically replace the watch list with `items` containing start, end, access, condition and enabled. Maximum 64. |
| stops, clear | Inspect or clear PC breakpoints, logical watches and physical trace configuration. |
| bus_config | Read or replace the physical CPU bus configuration. `config:null` disables it. |
| bus_events | Fetch transfers with an ID greater than `after`, at most `limit` rows. |
| bus_clear | Empty the ring and pending stop, preserving filters and monotonic event IDs. |
| eval | Evaluate a side-effect-free `condition` such as `a == 1` or `mem[0x51] > 0`. |
| snapshot, diff | Save one of 16 named snapshots or compare current state to `name`. Diff pages use `changes`, `counts` and `next`, with up to 4,096 changes. Includes CPU, inputs, PPU, mapping, RAM, OAM, palette, visible pattern, nametable and PRG RAM. `chr_ram` offsets address physical writable CHR, including hidden banks. A visible write can be counted in both pattern and CHR RAM views. Snapshot comparisons require matching hardware profiles. |
| screenshot | Save the current 256 × 240 frame as PNG to `path`. |
| save, restore | Write or read a trusted, compatible checkpoint using `path`. |
| reverse | Undo the preceding machine-changing command. Retained checkpoints are capped at 32 commands and 32 MiB. |
| reverse_step | Replay the previous execution checkpoint up to `count` instructions earlier. Default one. The optional `budget` counts replay instructions. Use reverse across input changes and non-execution commands. |
| trace | Execute and return up to 1,024 traced instructions. |
| profile | Advance `frames`, default 60, maximum 3,600. Paged frames, NMIs, instruction hotspots and named function aggregates share offset and limit. |

Each `call_frames` row includes the caller, entry and expected return PCs with their recorded physical offsets. Offsets are PRG-relative. The `*_location` fields contain the matching linked instruction rows, whose first element includes the 16-byte file header. Missing debug data or a non-ROM address gives a null location. A CPU address can refer to different code after a bank switch. `mapping_changed` checks the expected return mapping. `return_changed` compares the live stack bytes with the original return PC. RTS adds one to its stored address. Status fields are null for an ordinary call. An interrupt saves status as well as a return address. On NMI entry, `hijacked` indicates that BRK initiated entry and `irq_hijacked` that a hardware IRQ initiated entry. Both fields are false for a normal NMI. The declared static-return convention uses two absolute jumps and creates no hardware call frame. Inspect its `__call_NAME`, `__return_NAME` and `__resume_NAME` labels to follow it.

The debugger observes up to 128 frames. Disk state files omit call and PC history. In-session checkpoints retain both. `out` follows the current observed frame even with pushed registers or a wrap across $0100. If no frame was observed it uses a two-byte return estimate. `reverse_call` can cross consecutive execution checkpoints back to the first reachable instruction boundary after a push. An immediate interrupt may share that boundary with a call. The rewind cannot cross an input change or an expired checkpoint. Use `reverse` to undo a state edit. Breakpoints and watch settings remain active for subsequent forward commands.

Use run, until, cursor, scanline, over, out or source_step for stop-aware execution. Their responses include a reason of budget, breakpoint, watch, bus or target. Logical watches exclude DMA, instruction fetches and dummy reads. PC stops match before the next instruction after at least one step. Step, fixed frame, cycle, replay and instruction trace requests also stop after a matching data transfer. Profiling runs its full interval and can return an observed_hit. Each function cost aggregates executed instruction samples in its own linked interval. Separate interrupt overhead and unmapped native code can keep these totals below total_cycles.

When using `profile` set `"nmi-costs":true` to collect line charges in one forward pass. In every completed event, `line_costs` contains tuples `[source_id, instruction_count, cycles, oam_dma_cycles]`. Use the response's `nmi_sources` dictionary for `[path,line]`. Source ID 0 means unknown. The dictionary contains only IDs present on that page. Per-event charges exclude nested NMI bodies, so summing the rows with `vector_cycles` gives `exclusive_cycles`. Choose a shorter interval if a report exceeds the response limit. Use `nmi_costs` for a detailed retrospective query on a single observed service. The optional `"max-nmi-pairs"` integer requires `"nmi-costs":true`. Its default is 262,144 service and line pairs. Use 1 through 1,048,576. This budget applies before pagination.

## Replay a vblank

These requests load the MMC3 Starter from the source tree, stop at its update routine, step over an AXIOM statement and inspect the most recent NMI. The last request rewinds to the first handler instruction.

```jsonl
{"version":1,"id":1,"method":"load","path":"examples/mmc3-two-windows/main.ax","startup-origin":"mesen","nmi-polling":"mesen"}
{"version":1,"id":2,"method":"until","address":"update","budget":5000000}
{"version":1,"id":3,"method":"source_step","language":"axiom","over":true}
{"version":1,"id":4,"method":"nmi_history","budget":100000}
{"version":1,"id":5,"method":"nmi_costs","index":0,"budget":100000,"limit":5}
{"version":1,"id":6,"method":"reverse_nmi","index":0,"budget":100000}
```

The source and NMI history requests replay a contiguous suffix of execution from the oldest retained checkpoint within `budget`. The unit here is instructions per replay pass, default one million and maximum 100 million. Rewinding or attributing costs may take two passes. The history boundary reports `start`, `state_change`, `retention` or `budget`. A controller change, poke, restore or reset ends the replay window. Read-only requests preserve the live state, watches and checkpoints. Successful rewinds discard the future. Re-query indices after changing execution.

Source navigation accepts `language` of `any` or `axiom`. The latter skips native and unmapped instructions and requires at least one linked .ax instruction. The default steps one instruction when starting from unmapped code. Mapped stepping follows changes of file or line, descending loop edges and deeper calls. Use `over` to stay at or above the caller. File filters match whole paths, treating slash and backslash as equivalent. Starting a replay inside a source line counts that first observation. History retains the most recent 32,768 matching entries and up to 4,096 completed NMIs. `matched` counts entries in the replay window before that cap, `total` counts accessible rows. A handler already active before the window opened lacks an observed entry and is excluded.

NMI cost includes the seven-cycle vector through RTI. `exclusive_cycles` removes nested NMIs. In the cost breakdown, add `vector_cycles` to `instruction_cycles` to obtain the full service. The latter includes DMA stalls on the instruction that experienced them. DMA is a subset. Only add the line costs once, even when an NMI nests another handler. Unmapped rows have null file and line. `prg_offset` in instruction mode excludes the 16-byte header. Every cost query checks the observed duration against its replay and returns an error on disagreement.

A write to $4014 requests DMA. The stall usually appears on the following opcode's first read. Use `"sort":"without_oam"` to find the most expensive code after removing this stall. The default sort is `cycles`. Each line and the response include `without_oam`, which counts instruction time excluding OAM stalls. Keep vector charges separate. In instruction mode the reported opcode is the PRG byte at that physical offset. Executing code outside PRG gives a null opcode.

## Physical CPU bus

```jsonl
{"version":1,"id":1,"method":"load","path":"game.nes"}
{"version":1,"id":2,"method":"bus_config","config":{"capacity":4096,"filters":[{"start":"$4014","end":"$4014","access":"w","stop":true},{"kind":"oam_write"}]}}
{"version":1,"id":3,"method":"run","budget":2000000}
{"version":1,"id":4,"method":"step","count":2}
{"version":1,"id":5,"method":"bus_events","after":0,"limit":32}
```

An empty config records every transfer. Up to 64 filters combine by OR. Within a filter all supplied conditions must hold. `start` and `end` are inclusive CPU addresses defaulting to 0 and 65535. For one address set both. `pc` selects one instruction address or the first address of an inclusive range ending at `pc_end`. Both accept numbers, numeric strings and mapped symbols. `opcode` and `value` are unsigned bytes or numeric strings. `access` is r, w or rw. `kind` may be opcode, operand, read, write, vector, dummy_read, dummy_write, dma_halt, dma_dummy, dma_hold, oam_read, oam_write or dmc_read. `stop:true` selects the first match, even if it later falls out of a small ring. A watch stops at an instruction boundary, so the transfer may precede the CPU snapshot by several cycles.

Capacity ranges from 1 through 65,536. Event IDs start at one per configuration. Replacing the configuration drops earlier rows. Reset, restore, reverse and bus_clear clear retained events. A page reports oldest, newest, next, has_more, dropped (ring evictions), lost (instrumentation overflow) and events. Use next as the following after value, with limit 1 through 4,096. A zero limit returns counters. Each event records id, cycle, pc, opcode, addr, value, access and kind. Memory inspection by Probe is side-effect free.

The protocol intentionally leaves host window creation and live audio to the regular run/debug commands.
