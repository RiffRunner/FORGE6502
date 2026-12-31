# Probe

Build a project in Studio, then run one of these commands from the project directory.

```powershell
forge debug build/main.nes --gui
forge run build/main.nes --gui
```

Keep the adjacent `.debug.json` map and project sources for symbols, source stepping and the source listing. Probe loads embedded standard library files such as `std/nes.ax` from the executable. The CPU and PPU views also work with standalone ROMs. Press Tab to switch between the game and Probe. Space or F5 toggles execution. F1 opens help, M toggles audio and Esc closes the window.

## Game controls

Both ports can be controlled at the same time. Use the separate numeric keypad for port two. The top row of digits stays available for Probe panes.

| Input | Port one | Port two |
|---|---|---|
| Up, Down, Left, Right | Arrow keys | Keypad 8, 2, 4, 6 |
| A, B | X, Z | Keypad 3, 1 |
| Select, Start | Either Shift, Enter | Keypad 7, 9 |

Opposing D-pad inputs cancel on each port independently. The replay
engine records both ports and ignores live keys during playback. Actual
simultaneous key combinations depend on the keyboard's rollover support.

## Inspect execution

Select a pane with a key or click its tab. Keys 1–8 show code with AXIOM locations, CPU memory, pattern tables and palettes, nametables and attributes, OAM and sprite details, cycle counts, APU state and help. Use the wheel or brackets to navigate. Home follows the current instruction again.

| Pane | Use |
|---|---|
| 9 Stop | Inspect and edit conditional breakpoints and memory watches |
| 0 Diff | Compare the current machine with an F2 snapshot |
| C Cart | Inspect the live PRG, CHR and nametable mappings plus board registers |
| V Bus | Inspect CPU transfers, dummy cycles, OAM and sample DMA in the [bus recorder](BUS.md) |

The Cart pane identifies the mapper 4 variant
and the current `$A001` protection byte. Amber marks a selected IRQ
revision that differs from the cartridge header. Red marks an unsupported
or approximate variant with the specific limitation. For MMC6
the footer shows the master gate or separate low and high half permissions.
`RW` permits reads and writes, `R-` permits reads and `--` blocks both.
The MC-ACC row shows A12 level and the
divider phase. Phase zero counts the next falling edge. The warning stays
visible for uncertain SRAM wiring and reload timing.
The footer shows declared PRG and CHR save
sizes in bytes on supported NES 2.0 cartridges with nonvolatile storage.
Diff uses physical offsets for both `PRG_RAM` and `CHR_RAM`. Its separate
`PATTERN` rows show what the PPU currently sees through the active mapping.

| Action | Keys |
|---|---|
| Step one instruction | I or F11 |
| Enter a call or interrupt and stop on a new mapped source line | S |
| Step to the next source line at this call depth or shallower | D |
| Step into or over at AXIOM lines only on Code | F7 or F8 |
| Browse source text and instruction mappings | F6 |
| Inspect and rewind retained source entries | F4 |
| Open AXIOM local storage or return to code | L |
| Step over a call | O or F10 |
| Step out of a call or interrupt | U or F12 |
| Inspect the call stack or return to stack RAM | K |
| Next scanline or frame | N or F |
| Pause on NMI history or return to the CPU profile | J |
| Run to cursor | G |
| Toggle breakpoint at cursor | B or F9 |
| Add a watch | W |
| Reverse one instruction | Backspace |
| Reverse to the previous source entry | Q |
| Reverse to the earliest retained checkpoint of the previous video frame | H |
| Save checkpoint and highlight RAM differences | F2 |
| Restore saved checkpoint | F3 |
| Start or stop recording | R |
| Replay from recording start | P |
| Continue recorded input after pausing or hitting a stop | Y |

### Follow AXIOM code

Click a source line number to toggle a breakpoint. Click its text to move the cursor. A dot beside a line marks linked code. A red square marks a stop and a gray square marks a disabled one. Several source expressions can share a line. Use I to step between their individual instructions.

S and D start from the instruction at the live PC. They skip unmapped linker code on the way to a mapped location. Starting without a mapping falls back to one instruction. D skips deeper calls and interrupt handlers, but an active watch or breakpoint can still pause the operation. U and D depend on the observed JSR and interrupt stack. A tail jump creates no frame. A plain disk state load has no observations from before the save. F2, F3 and rewind keep in-memory call and PC history.

Use F7 or `step ax` to reach the next AXIOM source entry,
or F8 or `next ax` to also skip deeper calls. Unlike S and D, the
AXIOM-only commands can start in unmapped startup code. They require at
least one linked `.ax` file. The filter follows file extensions in the
source map. Inline assembly mapped to AXIOM still counts. Separate
assembly files still run, can trigger stops and appear in history.
The ordinary 36-million-cycle seek limit applies. F7 and F8 switch
files while browsing text. The commands work from any pane.

If the map has `source_crc32` for a file, Probe checks the exact UTF-8 bytes when loading it, including line endings. A mismatch hides the stale source, shows both checksums and rejects new line targets for that file. Rebuild and reopen the ROM and map together. Binary addresses remain usable. Existing debug locations and S/D stepping still describe the build. Missing files and older maps without checksums cannot establish a source match. The cache reads files on demand and keeps up to sixteen. It does not monitor the disk for edits while paused.

L opens local storage on the Code pane. Brackets turn pages and Home returns to page one. Click a binding to inspect RAM, W to watch writes across its byte range or > to jump to the first linked instruction of its declaration. The arrow appears only when the map contains code for that declaration. `locals function` filters by the declaring function or an inlining destination. The panel shows up to four bytes in ascending address order and labels shared or inlined storage. A shared slot can hold an unrelated value. The map describes allocations and cannot prove liveness or reconstruct every optimized value. Unavailable bindings have no inspectable bytes.

### Browse source text and mapped instructions

F6 opens a source file at the current cursor. Enter `source game.ax:145`
to choose a particular file and line. Use `source :147` within that
file or `source #2:147` with the numbered file shown in the header.
The command accepts a path with spaces. Linked files retain their numeric
IDs. Files with checksums but no surviving code follow them.

| Control | Source browser |
|---|---|
| Arrows, wheel, Page Up, Page Down, End | Select a row or scroll a long line horizontally |
| F7, F8 | Open the preceding or following source file |
| Home | Select the live PC if it has a source location |
| `[`, `]` | Select the previous or next linked line in this file |
| `find show_scroll`, T | Search forward or repeat the search, wrapping to the start |
| Comma, period | Cycle through linked instructions at this line, including inactive banks |
| B or click the line number | Toggle a line breakpoint across its linked instances |
| E | Edit or add a conditional line breakpoint |
| G | Run to the next observed entry of the selected line |
| F9 | Toggle a stop on just the displayed instruction and PRG offset |
| Enter | Open that exact instruction in Code without changing execution |
| F6 | Return to Code at the live PC |

A row with no linked instruction can be a comment, declaration,
generated line or code removed by optimization. The map alone does
not establish which explanation applies. Probe keeps the row selected,
suggests nearby linked lines and refuses to move a stop or a run
target to any of them automatically. From Code, click the text of such
a row to open it in the browser. A checksum mismatch hides the source
and blocks its row controls. Use linked addresses in Code instead.

The search compares literal text with ASCII case folding once per line.
It runs on the display cache. Each disk source must use a supported
extension (`.ax`, `.asm`, `.s` or `.inc`) and contain fewer than 4 MiB
of UTF-8. Probe displays up to 100,000 lines per file and 256 characters
per line before expanding tabs to two spaces.

### Source execution history

F4 or the F4 LOG label pauses on the latest observed source entry.
Index zero identifies the newest retired entry. Enter `history 12`
for an index or `history game.ax:145` for the latest retained visit
to that line. Assembly and AXIOM mappings share this view. The selected
row gives the actual bank, CPU address, call depth, frame, absolute
cycle, retired instruction count and physical PRG offset at entry.
Amber marks a bank that has since switched out. A red row marks a
configured stop, even if its condition was false during the visit.

Elapsed counts cycles from the selected entry up to the next recorded
entry, or the current PC for the newest row. This can include unmapped
instructions, DMA and interrupt entry. A call can split a source line
across several rows. For complete NMI costs use J.

Use Up, Down, brackets or the wheel to select a row. Left and Right
select an older or newer AXIOM entry, skipping assembly. `history ax`
selects the latest AXIOM entry and `back ax` rewinds to it. Use Page Up or Page Down
to move by fifteen and Home or End for newest or oldest. T selects an
earlier visit to that line. A opens the recorded mapping in Code, F6 in
the source browser. B or F9 toggles an instruction stop on the exact
mapping. G runs **forward** to the same physical instruction.

**Enter rewinds** to the selected entry using normal checkpoint replay.
The command forms `back history 12` and `back history game.ax:145`
operate without opening the pane. Rewind discards later history. Merely
browsing or selecting a visit leaves the machine unchanged. The source
index keeps up to 65,536 fixed-size 32-byte records (2 MiB) and evicts
entries as their checkpoints expire. A new timeline starts after reset
or F3. A return into a partly executed source statement continues it.
A deeper call, even to a higher PC on the same source line, starts a new
entry.

## Commands

Press / to pause and type a command. Left, Right, Home, End, Delete and Backspace edit the command. Enter applies it and Esc cancels. Use hexadecimal addresses or symbol names, decimal counts and explicit `0x` prefixes for hexadecimal numbers inside expressions.

```text
goto update
until E935
break nes_wait if a == 1
break game.ax:145 if @scroll_x == 0
goto :145
step
next
step ax
next ax
history ax
back ax
source game.ax:145
find show_scroll
back 12
back source
back frame
locals
eval @scroll_x
watch w 2000-2007
watch rw 51 if x > 0
stops
edit B1 break update if mem[0x51] == 0
edit W1 watch rw 2000-2007 if a != 0
disable W1
enable W1
delete B1
diff 10
cart
mem 100
eval mem[0x51]
cycles 400
scan 241
frame 60
profile
nmis
nmis 12
back nmi 0
volume 65
clear
reset
soft-reset
```

`reset` performs a deterministic power cycle on the supported boards and
preserves battery RAM. `soft-reset` presses the emulated reset button.
It keeps RAM, held buttons, CPU A/X/Y and the selected banks on
ordinary MMC1 and MMC3 boards.
Both commands restart execution
history, profiling and recording. The selected timing phase
applies after either kind of reset and when replaying a recording.

### VBlank service history

Press J or enter `nmis` to pause and inspect the last 148 completed
interrupts. Press J again to see the per-PC counts. The graph runs
from oldest to newest. Select a bar to open the page containing that
service. The list puts the newest RTI at index 0. Brackets move by
twelve rows. Home returns to the newest page. Enter `nmis 24` to show
the page containing index 24. Clicking a row opens its bank-specific
handler location in Code without changing the machine.

| Column | Measurement |
|---|---|
| Frame, start, PC | Public frame at handler entry, absolute CPU cycle at the start of vector entry, first handler address |
| Total | Service cycles including seven cycles of vector entry, DMA, nested services and RTI |
| Own | Total with nested NMIs excluded |
| DMA, DMC | Cycles spent in this handler's OAM DMA transfers and DMC fetches inside those transfers |
| D | Number of outer NMI handlers |
| RTI end | Scanline and dot immediately after the return, before a following interrupt |
| Status | Red `late` for a return outside that frame's VBlank. `BRK` indicates an NMI that hijacked a BRK. `late*` indicates both. |

The graph's horizontal reference shows nominal VBlank length. A short
handler can still finish after the deadline if it starts late. The table
uses the measured return position for the warning. For a check of the
last PPU write, see the separate `ppu_overrun` field in headless profiles.
Only the innermost active handler is charged for each OAM transfer.
IRQ and BRK returns are matched against the NMI stack pointer. Cases
that deliberately repurpose or wrap the stack can defeat that pairing.
After 85 simultaneous NMI entries, another would exceed the CPU stack.
Probe stops and discards the unmatched entries in that case.

Enter `back nmi 0` to rewind to the first instruction of the newest
completed service. U executes through its RTI, subject to enabled
breakpoints and watches. This starts a fresh profile at the chosen
handler, including its seven vector cycles. Any earlier outer handler
is incomplete and does not appear in the new profile. Rewind discards
later execution and recordings. A listed service can outlive its rewind
checkpoint. An unavailable index or expired checkpoint leaves execution
unchanged. As with source stepping, use a matching ROM and debug map.

### Calls and stack RAM

Press K or click **K CALLS** under History. Probe pauses and lists
the active calls, BRKs, NMIs and IRQs, newest first. Choose a row by
clicking, scrolling or pressing brackets. Home selects frame zero.
The strip covers all 256 bytes from `$0100` to `$01FF`. Red marks SP,
cyan marks saved return bytes and gold marks pushed status bytes.
The selected return is mint. Click the strip or press K again to
inspect page one as bytes.

An address such as `8003@0002` means CPU `$8003` in physical 8 KiB
PRG bank 2. Four dashes indicate an address without a PRG-ROM
mapping. Probe keeps the banks from when the frame was created,
including the bank that contained the caller. A gold row indicates
that the saved return location now maps to a different page. A red
row indicates edited return or status bytes. Either may be intentional.
For an RTS, displayed return PCs include the increment the CPU performs
after reading the saved word. The hexadecimal RAM bytes are exactly
as stored. `Nmi*` identifies an NMI that took the vector of a software
BRK. It retains the B flag in the stacked status and sets
`CallInfo.hijacked`. `Nmi!` identifies an NMI that took over an IRQ
entry after the CPU had polled IRQ alone. Its stacked B flag is clear
and `CallInfo.irq_hijacked` is true. Ordinary NMI priority at the poll
retains the `Nmi` label. The three cases share `kind = Nmi`.
See the regional control runs.

| Button | Command | Effect |
|---|---|---|
| K CALLS | `calls 1` | Open the stack and select the caller of the innermost frame |
| Caller | `caller 0` | Show the JSR, BRK or interrupted PC in its recorded bank |
| Entry | `entry 0` | Show the original callee or handler |
| Saved | `return 0` | Show the originally expected return and its bank |
| Live | `live-return 0` | Decode the current saved bytes and show that address in the active mapping |
| Stack RAM | `mem 100` | Inspect the stack page |
| Rewind | `back call 0` | Reverse to the first instruction boundary after the frame was entered |
| U Out | `out 1` | Run through the return of frame 1, subject to stops |

Commands accept an optional decimal index. Omitting it addresses
frame zero. Buttons and U operate on the selected row. The four code
links move the cursor without changing emulated state. Press G to
run to that physical mapping. When an interrupt lands immediately
after JSR, both frames share their first reachable instruction
boundary. Rewind reports the interruption and lands in the handler.
Rewinding to an NMI restarts its timing at vector entry. Rewind still
requires a retained checkpoint and discards the recorded future.

Frames follow the actual page-one pushes and pulls, including a wrap
past zero. Step over follows the lifetime of the call even if the
callee edits its return address. A pull that discards part of a
return or status word removes the frame. A new push that overwrites
an old return evicts the old record. This history holds at most
128 frames. Tail jumps, hand-built stacks and arbitrary reassignments
of SP cannot always be distinguished from a context switch. Step out
can stop before a manually implemented return sequence finishes.
A disk state starts a fresh observation history. F2 and F3 retain the
observed calls and the corresponding source context.

### Stops

Use 9 to pause. Click a row or press brackets to select it. E opens its command for editing. T or a click in the state column toggles it. Delete removes it. Breakpoint IDs begin with B and watch IDs with W. Each list starts at 1 and renumbers after removal. A rejected edit leaves the previous stop in place. Disabled stops retain their conditions. The `clear` command removes logical stops. Use `bus off` separately to stop physical capture.

Breakpoints stop before instruction fetch. Resume steps past the stop that paused execution. B can pin the code cursor to a physical PRG offset. Editing a pinned condition preserves the offset unless the address changes. Logical data watches stop after a matching instruction and exclude DMA, instruction fetches and internal dummy reads. A cycle or scanline step can overshoot by the final instruction and any stalls. The `profile` command restarts cycle counters.

`goto`, `until` and `break` accept a hex CPU address, a linked symbol or a source location.

| Location | Match |
|---|---|
| `E938` | CPU address in any bank |
| `update` | Symbol in its recorded bank when available |
| `game.ax:145` | Every linked copy of that file and decimal line, including inlined copies |
| `:145` | Line in the cursor's current file |

Use a unique directory suffix for duplicate filenames. The stop editor uses map-local file numbers such as `#1:5` for paths containing spaces or characters outside printable ASCII. A line with no linked instruction produces a diagnostic. `goto` selects an active copy if available. Probe can also display switched-out code directly from the PRG bytes. `until` waits for the next matching execution. A line stop tests its condition at an entry to the line, including backward jumps. A return that continues forward on the same line keeps its prior entry. Use a PC stop to target a particular instruction inside the line.

In conditions and `eval`, `@scroll_x` reads one byte from the named symbol. `@main.current` uses a unique physical local slot. Ambiguous and unavailable names are rejected. These are raw, side-effect-free observations. For example, open the constraints locals demo and try `locals main`, `watch w main.current`, then `eval @main.current` after it pauses. Multi-byte expressions need explicit reads of the other addresses.

### Physical CPU watches

Press V to pause. Enter `bus` with the / command line to record all transfers. Enter `bus + kind=oam_write stop` to retain the surrounding transfers and stop on the first DMA write. The matching row is highlighted in red. The status bar retains the first match even after eviction. Use [ to page toward older cycles and ] for newer ones. For one transfer type alone, enter `bus w 0000-07ff kind=dummy_write`. Use `bus clear` to discard history or `bus off` to disable recording. See [cycle stamps, filters and limits](BUS.md).

### Snapshots and bank mapping

F2 saves an in-memory checkpoint plus CPU, controller, mapper and PPU observations. Advance the program and press 0. The Diff pane pauses and lists changed bytes in CPU RAM, OAM, palette, nametable, pattern table and cartridge RAM order. Brackets page through ten changes at a time. The `diff 10` command starts at the eleventh changed byte. PRG RAM and writable CHR memory use physical offsets. PPU addresses reflect active mappings, so a bank change or mirror can affect multiple entries. A visible write can also change the physical view. See the cartridge and snapshot model.

Press C for physical bank numbers and the PPU scroll registers. The Cart pane also decodes MMC1 serial state, MMC3 bank registers and IRQ controls, or the selected UxROM, CNROM or AxROM bank. Other boards show the core's mapped pages where available. A dash denotes an unavailable mapping.

For MMC1, the pane identifies
the RAM layout and active bank. `RAM absent` means no CPU-visible chip.
`RAM off` means the mapper has disabled its chip. `$E000.4` shows the
register bit separately since some revisions ignore it. In the JSON
mapping, `registers.ram_model` names the wiring and `registers.ram_bank`
is the visible page number or `null` if the chip is disconnected.

The Cart pane uses the mapped capacity where known. The storage
reservation in `prg_ram_bytes` can be larger than the chip exposed
by the board. During optional PPU warmup
the left status line displays a gold warning while writes to
`$2000`, `$2001`, `$2005` and `$2006` are inhibited. These writes remain
visible to bus watchpoints. Once the gate opens, the live PPU status
returns automatically.

Reverse execution restores a retained checkpoint and replays to an instruction boundary, including changes on both controller ports within a frame. The ring keeps up to 64 checkpoints within a 16 MiB retained-state budget. Separate bounded indexes retain up to 65,536 source entries and the recording's input changes. Q can reach the start of the current statement from inside it. H selects the first retained checkpoint in the preceding frame, which can be mid-frame. A request outside retained history fails before changing the machine.

Rewind discards the future branch. Reverse stepping and restoring an F2 checkpoint reset cycle profiling and clear the recording. Watches remain configured. Replayed transfers can appear in the Bus pane, but they cannot leave a pending hit on the next live step. The normal game-only fast path without debugging or recording does not accumulate rewind history.

The last interrupt, sprite DMA and pre-vector timing survive an
in-memory restore at the exact edge. Loading a disk state starts a
fresh observation history. Checkpoints preserve current watch settings
and clear discarded hit events. See
replay evidence.

## Recording and replay

R starts or stops a recording from the current instruction. P restores
the starting checkpoint, including held buttons and the in-flight audio
renderer. Probe applies both ports at recorded instruction counts. A
recording can hold 65,536 input changes and 65,536 completed frames.
The first limit reached ends recording. Profiles outside recording and
replay do not compute these checksums.

Space pauses a running replay. A breakpoint or watch pauses it automatically. You can inspect state, edit stops and single-step under recorded input. The header shows `Y RESUME` while paused. Y or `resume` continues playback. P or `replay` restarts it. Pressing Space while already paused returns to live controls. If a watch stops on the recording's final instruction, resuming checks the saved result immediately.

At each completed frame, Probe compares the input bytes, CPU timing,
framebuffer CRC and audio sample count and CRC. It pauses on the first
observed divergence and reports the frame and differing field. At the
final instruction, it repeats the comparison with the current image,
which may be partly drawn, and checks the CPU, mapper, selected PPU state
and memory regions, including switched-out CHR-RAM banks. The latest complete audio block stays available
until the next frame boundary. A partial block at the end of a recording
has no independent checksum yet. CRC equality cannot prove that two
signals or two executions are identical.

F3, reverse stepping and resets invalidate an active recording. Playback
restores the recording's initial checkpoint before reapplying changes.
Loaded states must agree on region, startup origin and phase, NMI polling,
PPU warmup, controller wiring, LXA mask,
PAL OAM mode and MMC3 revision where applicable. Different input sequences or a changed instruction count
can alter a replay even when the final screen looks the same.

New checkpoints preserve fetched sprite slots and pending greyscale
or emphasis changes. An older save made after a mid-field PPUMASK
write may lack the colour boundary. Resume from before that write
when comparing screenshots. See video replay
for the tested compatibility limits.

## Audio controls

Press 7 for the APU scope. It displays the most recent completed audio
block, its CRC, peak and root mean square amplitudes and the count of
samples outside the nominal −1 through +1 range. These values describe
the emulated PCM signal before host processing.

The channel values describe the current instruction boundary.
The mixer can defer the next block. Probe advances copies of the
channel timers for inspection without reading $4015 or clearing an
interrupt. The last completed PCM block can precede that stop.

Console reset starts a new audio stream.
Pending samples and filter tails are discarded. Restoring a checkpoint
instead recovers its original mixer history and last completed frame,
when those were included in the save.

Use − and + (or =) to move by ten percentage points, click the level bar
or enter `/volume 65` to choose a percentage from 0 through 100. M and
a click on the audio status toggle mute independently of the percentage.
Volume starts at 100%. Gain scales the interpolated host samples before
clipping. Neither gain nor mute changes APU execution, DMA, the PCM
checksum or the recorded inputs. Output controls remain available for
inspection when no host device is active.

On Windows the speaker queue holds at most 4,410 source samples
(100 ms). Before starting or recovering from starvation, it waits for
at least 1,102 samples (about 25 ms). Larger host callbacks also require
one callback plus a UI polling interval, up to the queue limit. The
first audible callback usually follows two submitted frames. Pause,
mute and zero volume clear the queue and interpolation history. The
host scheduler uses 60.0988 Hz for NTSC and about 50.00698 Hz for
PAL and Dendy. Only host pacing changes with these settings.

A [headless regression](../forge-cli/src/gui.rs) submits 1,200 video
frames on simulated 120 Hz UI ticks, with a 48 kHz stereo device
requesting 480 frames every 10 ms. Before prefilling, the NTSC schedule
had 123 incomplete callbacks in 1,996. The revised NTSC schedule started
at 20 ms, then had zero incomplete callbacks in 1,994. The PAL/Dendy
schedule started at 30 ms and had zero incomplete callbacks in 2,396.
The recovery probe injects a longer gap, changes the input sign, then
checks for stale interpolation and the correct unsigned silence level.
These are in-memory results. Device latency and OS scheduling, host
lock contention and actual speaker output remain unverified.

## Programmatic observations

`Machine::frame_digest(&mut self)` and `Machine::audio_stats(&self)`
are opt-in observations. They do not clock hardware. Rust exposes CRCs
as `u32`. JSON uses eight lowercase hexadecimal digits. Call
`frame_digest` immediately after a frame advance for a whole image.

| Observation | Fields | Meaning |
|---|---|---|
| FrameDigest | `frame`, `cycles`, `instructions`, `scanline`, `dot` | Current instruction boundary, including any interrupt entry and DMA |
| FrameDigest | `pads` | Two current host contact bytes. The physical serial latches are separate |
| FrameDigest | `frame_crc32` | Current 256 × 240 RGBA8 image in display order |
| Both | `pcm_crc32`, `samples` | Last complete mono PCM frame, with little-endian IEEE F32 sample bytes. Before the first frame both are zero |
| AudioStats | `sample_rate`, `peak`, `rms`, `clipped_samples` | 44,100 Hz, absolute peak, RMS and count of samples strictly outside [−1, 1] |

Compare `Machine::info` separately for hardware configuration. The
observation records execution time and inputs actually seen. It does
not identify the loaded cartridge or distinguish timing modes with
identical observed state.

The [headless GUI tests](../forge-cli/src/gui.rs) change each digest field
category independently, exercise checkpointed mid-frame replay at
nonzero phase and verify host gain and mute without producing sound.
The renderer tests compare PCM bytes on a fresh machine
and a rewound machine. See verification and limits.
