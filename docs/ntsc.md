# Check an NTSC VBlank deadline

Use a short input sequence first. Inspect one phase in detail, then repeat the same input on all twelve modeled NTSC CPU/PPU alignments.

```powershell
.\forge.exe profile game.ax --phase 0 --frames 60 --strict --json
.\forge.exe profile game.ax --phase all --frames 60 --strict --json -o phases.json
```

The second command prints the overall result and writes one bounded summary per phase. A strict timing failure exits with status 1 and still writes the report. Fix invalid inputs or output-path conflicts before starting a sweep. The checks use the integrated emulator. They cover the sampled frames and inputs. They do not certify a physical cartridge, every possible input or every board revision.

## Reserve time for the interrupted instruction and DMA

On an NTSC AXIOM program, put `@vblank(reserve=32)` on the `@nmi` routine. Choose the number of additional CPU cycles appropriate to your game. For example, given the NES standard library and an initialized sprite page, this handler asks for 32 cycles beyond its static service bound.

```text
@nmi @vblank(reserve=32)
fn upload() {
    nes_oam_addr_port = 0
    nes_dma_port = 2
}
```

The compiler includes the seven-cycle vector, interrupt prologue, handler, worst ordinary OAM DMA stall, epilogue and RTI in the service bound. It rejects an unproven bound. The service bound plus the requested reserve must fit **before** the end of VBlank. The interval runs from dot 1 of scanline 241 to dot 1 of scanline 261. At three PPU dots per CPU cycle, 6,820 dots permit 2,273 whole cycles and leave one dot.

When profiling AXIOM source or a ROM with matching `.debug.json` metadata, FORGE checks the recorded handler address, service bound and reserve. Entry delay is measured from the start of VBlank to the beginning of the seven-cycle vector. The reserve pays for this delay and extra DMA stalls, including DMC sample fetches. Ordinary OAM stalls have already been counted. A reserve is exceeded if `entry_delay_dots + 3 * extra_dma_cycles` is greater than `3 * reserve_cycles`, even if that particular RTI was early. Raw ROMs can still be checked for actual deadlines. A null `reserve_cycles` means no static reserve was available.

## Read the result

* `ntsc_vblank.completed` counts recorded returns. A strict pass requires at least one complete NMI, no unfinished service, no entry outside VBlank, no nested or conflicting interrupts and no missed deadline. Startup frames with NMI disabled are allowed. Use enough frames to reach the game's active loop.
* `min_rti_slack_dots` is the smallest remaining time after RTI. `min_video_slack_dots` uses the last PPU register or sprite DMA write. A zero margin is late. If no video write occurred the video margin is null and RTI is still checked.
* `max_reserve_used_dots` uses the delay and extra DMA from the **same** interrupt. `min_reserve_slack_dots` is negative if that cost exceeded a declared reserve.
* `--phase all` runs phases 0 through 11 from independent resets. Read `phases` for individual summaries and `counterexample` for the first failing phase and its earliest failing service. Later phases still run. Repeat with that numeric `--phase` to inspect the `nmis` array, including `ntsc` timing per service. `--strict` adds the top-level pass flag. Without it, inspect `ntsc_vblank.passed`.
* Use `--pad` for a held input or `--replay` with an array of controller byte pairs, one pair per frame. Keep the ROM, frame count, replay, origin, PPU warmup and polling settings unchanged when reproducing a failure. Snapshot, SRAM, HTML, branch collection, marker and detailed NMI cost outputs need an individual phase.

## Use the same check in a game test

```json
[{"name":"VBlank margin","steps":[{"frames":10,"min_vblank_dots":120}]}]
```

`min_vblank_dots` requires a positive frame count and NTSC timing. Every measured RTI and every available final video write must leave at least that many dots. The strict checks above still apply at zero. The last measured summary appears under `tests[].ntsc_vblank`. A margin of 120 dots leaves 40 CPU cycles. A `max_nmi` limit alone cannot account for late interrupt entry.

## Silent DMC and sprite DMA example

The repository includes [an AXIOM fixture](../examples/constraints/ntsc.ax) and [its tests](../examples/constraints/ntsc.json). Run these commands from the repository root with the executable on PATH.

```powershell
forge profile examples/constraints/ntsc.ax --phase all --frames 10 --strict --json
forge test examples/constraints/ntsc.ax --tests examples/constraints/ntsc.json --headless --json
```

The fixture loops a single zero byte at `$C000` with the DAC initialized to zero. This stresses the memory bus without a melody or a changing DMC output. Inspect `oam_dmc_reads` and `max_extra_dma_cycles` to check that the transfers really overlapped. To reproduce a reserve failure, change `reserve=32` to `reserve=0` in a separate copy and repeat the profile.
