# Reproducible gameplay tests

Use `forge test main.ax --headless --json`. Pass `--tests PATH` to choose another JSON file. Otherwise the runner reads tests.json beside the input. Each case starts with a new emulated cartridge, applying the same `--region`, `--lxa-mask`, `--sram` and `--load-state` settings. Test runs only read the starting SRAM file. The optional per-case `start` object can set `region`, `lxa_mask` and `load` to override the initial profile and checkpoint. Checkpoints require the matching ROM, profile and format. Every test needs at least one assertion. The process exits with status 1 for a failed expectation.

```json
[
  {
    "name": "right moves the skiff",
    "steps": [
      {"frames": 12, "let": {"before": "skiff"}},
      {"hold": "right", "frames": 10, "max_nmi": 700, "min_sp": 224, "no_late_ppu": true},
      {"expect": "skiff > @before"},
      {"expect": "oam[3] > 120"},
      {"expect": "cpu.halted == false"}
    ]
  }
]
```

Actions within a step follow this order.

1. `reset` power-cycles the machine. `soft_reset` simulates the console button, preserving RAM and held contacts and restarting cycle counts. Use it in a separate step from `reset` and `load`. `load` restores a trusted local checkpoint and `save` records the current state. Put a save in a new step after the work to preserve.
2. `hold` and `hold2` set the two controllers. Omitted buttons release at every step. Values include `none`, `a`, `b`, `select`, `start`, `up`, `down`, `left`, `right`, combinations such as `a+right` and decimal masks as strings. These use NES serial button order with A in bit 0 and Right in bit 7. A game's own polling routine may reverse those bits.
3. `frames` advances at most 36,000 frames. `cycles` runs to an instruction boundary at or just after the requested number of CPU cycles. `until` runs to an address or symbol, with a 30-million-cycle limit. `max_cycles` bounds the work in this step. An `until` search uses the smaller of its normal cap and the remaining step allowance after any frame or cycle advance. Checks stop at instruction boundaries. `max_nmi`, `min_sp` and `no_late_ppu` sample the frame interval and require a positive frame count. NMI maxima require a completed interrupt. A sampled stack threshold cannot prove that every possible workload fits. [`min_vblank_dots`](ntsc.md) checks the minimum measured NTSC margin to pre-render dot 1 in PPU dots across all NMIs in the step. It requires completed services. Use `{"frames":120,"min_vblank_dots":120}` for a 40-CPU-cycle margin.
4. `expect_bus` checks physical CPU transfers over this step. `expect_memory` compares explicit byte ranges after execution. `unchanged` compares byte ranges immediately before and after execution. It checks the stored result, so a write that restores the original value can pass. Use a watchpoint to detect writes themselves.
5. `let` captures named integer observations for later steps. `frame_crc32` compares the lowercase eight-digit CRC of 256 × 240 RGBA bytes. `expect` compares two whitespace-separated operands using ==, !=, <, <=, > or >=. Include spaces around the operator. Unknown keys fail.

Read a symbol as a byte. `ram[5]` uses CPU bus peek, `ppu[$3F00]` reads palette memory, `oam[3]` reads hardware sprite X, and `table[3]` addresses a byte offset. CPU observations include cpu.halted, cpu.cycles, cpu.frame, cpu.sp, cpu.pc, cpu.a, `cpu.x`, `cpu.y` and `cpu.p`. `ppu.scanline` and `ppu.dot` report the current video position. Use `i8[hp]`, `i16[hp]` and `u16[hp]` for signed and little-endian word observations. `bank[$8000]` gives the physical 8 KiB PRG page containing the indicated CPU address. Unmapped addresses are errors. `@name` retrieves a capture. Use a matching .debug.json beside a ROM for symbol access. Direct AXIOM input generates symbols in memory.

`chr_bank[$0C00]` gives the current 1 KiB CHR page, including CHR RAM, for a byte in $0000 through $1FFF. `ciram_bank[$2800]` gives the current 1 KiB CIRAM page for a nametable address in $2000 through $2FFF. Both read the current mapper snapshot without changing any registers. A future PPU fetch may use different latches. Addresses outside these ranges and pages mapped outside the named memory are errors.

For memory assertions `start` is a symbol, integer or quoted hexadecimal address. Each array contains 1–64 ranges, each covering 1–4,096 bytes. They must fit the selected space. CPU addresses span $0000 through $FFFF. PPU addresses span $0000 through $3FFF. OAM covers 256 bytes. The first mismatch gives the address and expected and actual bytes.

```json
{
  "frames": 1,
  "unchanged": [
    {"start":"canary", "count":4},
    {"space":"ppu", "start":"$3F00", "count":32}
  ],
  "expect_memory": [{"space":"oam", "start":0, "bytes":[112,4,0,120]}]
}
```

Each case can override the command’s alignment. This case checks the last NTSC phase. The test report includes the region, phase and period. Failure replays store the phase, startup origin and interrupt polling rule with the initial checkpoint. Set `start.mmc3_revision` to `"a"` or `"bc"` on a standard MMC3 to choose its IRQ reload rule. Restore and replay require the same choice. The case report includes `mmc3_revision` and, for mapper 4, `mmc3_board` with unsupported behavior identified. Set `start.startup_origin` and `start.nmi_polling` independently to `native` or `mesen` for emulator comparisons.

```json
[{"name":"late alignment","start":{"region":"ntsc","phase":11},"steps":[
  {"frames":1,"expect":"timing.period == 12"},
  {"soft_reset":true,"expect":"timing.phase == 11"}
]}]
```

Use `"start":{"region":"pal","pal_oam":"mesen"}` to compare late VBlank sprite DMA against the Mesen profile. The PAL default uses `"counter"`. `timing.mesen_pal_oam` is true only for the alternate. FORGE records the selected PAL mode in test results and failure replays. PAL and NTSC have different timing. A PAL-specific flag on an NTSC or Dendy cartridge is an error.

On PAL, `{"frames":10,"no_pal_oam_overlap":true}` checks all sprite DMA in the measured interval, including foreground work. It requires a positive frame count, PAL timing and at least one completed upload. A failure reports the number of writes on scanlines 265 through 310 and where the first affected DMA finished. Use `no_pal_oam_cpu_overlap` for direct OAMDATA writes, including mirrors and both writes of read-modify-write instructions. It requires at least one direct write. A failure identifies the first affected address, scanline, dot, CPU cycle and whether the old byte was driven. Combine the two checks when the interval must contain both kinds of writes. Keep `no_late_ppu` for the end of VBlank. An upload can collide with PAL refresh while the rest of VBlank is still usable.

Run `forge test examples/constraints/pal.ax --tests examples/constraints/pal.json --headless --json`. The longer loop described in the source demonstrates both E0166 at link time and the dynamic check when that constraint is removed.

Game tests can override `--pad-wiring` with `"start":{"pad_wiring":"nes101"}`. The boolean fields `timing.pad.nes001`, `timing.pad.nes101`, `timing.pad.famicom` and `timing.pad.hvc001` identify the selected wiring. A failure replay includes the setting so the next run uses the same open-bus and held-read behavior.

Enable `--ppu-warmup` or use a test-level `"start":{"ppu_warmup":true}` for the opt-in PPU startup model. `timing.ppu_warmup` reports this setting. `ppu.write_inhibit` is true only while writes to PPUCTRL, PPUMASK, PPUSCROLL and PPUADDR are inhibited. Soft reset starts a new interval. An explicit false test setting overrides a true CLI setting. The failure artifact carries the selection with its checkpoint.

## Investigating a failure

A failing case returns its zero-based step, message, CPU state, available source location, recent history and the prefix of steps through failure. The prefix stops at the failing step. Earlier steps can still include redundant work. `-o failed.json` saves the report.

```powershell
forge test game.nes --tests tests.json --artifacts failures --json
```

On failure, read `tests[i].failure.artifacts`. The `initial` and `state` files capture the start of the case and the failure. The `frame` PNG records the last available framebuffer, which can still show the preceding frame when execution stops mid-frame. The `trace` JSON contains CPU, mapper, source mapping when available, and recent execution. Retry with `forge test game.nes --tests PATH_TO_REPLAY` using the returned `replay` file. Its starting checkpoint is relative to the replay. Test saves are redirected to the artifact directory. External loads retain the original absolute paths. Keep the same cartridge and matching debug map. To inspect the failure checkpoint use `forge debug game.nes --load-state PATH_TO_STATE --gui` with the original region and LXA settings. File names include the ROM CRC32 and zero-based case number. A subsequent run in the same directory can replace those files.

## Profiling a matched pair

`forge compare reference.nes candidate.nes replay.json -o build/comparison` uses pairs of wait and resume program counters and controller segments. Addresses can be integers or names resolved from that cartridge's .map.json. The segment byte is a controller mask in serial order. A segment advances in logical ticks, independent of differences in the time spent loading or waiting. `transitions` lists one-based tick numbers excluded from the regular foreground statistic.

The command writes per-ROM profile JSON, per-tick CSV, differences and summary files. Read the sample and framebuffer counts before interpreting speed. `--strict` fails on any recorded discrepancy. A simple frame replay for `run` or `profile` uses a different format, one [pad1,pad2] integer pair per frame.
## Transfer assertions

```json
{
    "until":"update",
    "expect_bus":[
        {"filter":{"start":"$4014","end":"$4014","access":"w"},"count":1,"values":[2]},
        {"filter":{"kind":"oam_read"},"count":256,"first_address":"$0200","stride":1,"period":2},
        {"filter":{"kind":"oam_write"},"count":256,"first_address":"$2004","stride":0,"period":2},
        {"filter":{"kind":"dmc_read"},"count":0}
    ]
}
```

This step expects a single OAM DMA from page two, with uninterrupted read/write pairs. Begin at the frame wait marker. The capture starts after reset, load, save and controller setup for the current step. It ends after frames, cycles and until are complete. DMA stalls and dummy accesses count. A DMC transfer can delay OAM DMA, so request an exact period only when the test guarantees it.

Each of 1–64 assertions specifies a `filter` using the Probe schema and an exact `count`. Omit stop. The sum of requested counts cannot exceed 65,536 in a step. `first_address` selects the expected first CPU address. `stride` is the signed address difference between adjacent transfers and `period` their cycle difference. `max_span` bounds last cycle minus first cycle, while `max_last_cycle` measures from the start of this step. `values` checks the entire byte sequence. The test rejects a lost transfer or ring overflow, including when a filter requesting zero events sees a burst. A passing case records measured timing in `bus`. Failed checks retain a bounded first page and tail of recorded transfers alongside the replay.
