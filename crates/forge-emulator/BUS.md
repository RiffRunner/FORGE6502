# Probe CPU bus recorder

The recorder observes transfers made by the CPU, OAM DMA and sample DMA
in the integrated emulator. Capture starts after the current instruction
boundary. It is disabled on startup. The RAM viewer, assembler listing
and expression evaluator use side-effect-free peeks. None of those
peeks produces a record. Enabling capture makes no extra device reads.

## Using the Bus pane

Press V to pause and inspect the CPU bus. Press /, type a command and
press Enter. Use I to step or Space to run. The newest record appears
first. Page Up or [ moves to older records. Page Down or ] moves toward
the newest. Home returns to the newest records. The program stops at
the end of the instruction containing the first matching transfer.
Probe selects the corresponding page and highlights the row in red.
If a subsequent transfer has already evicted the row, the notice still
reports its value, address, cycle and PC. The displayed registers
include all later transfers in that instruction.

| Command | Effect |
|---|---|
| `bus` | Start a new capture of every CPU cycle |
| `bus + w 4014 stop` | Keep that context and pause on the next OAM DMA request |
| `bus kind=oam_write stop` | Capture just DMA writes to OAM and stop on the first |
| `bus r 4016-4017` | Record physical controller reads, including discarded reads and DMA stalls |
| `bus w 0000-07ff kind=dummy_write` | Record the original values written during internal RAM read-modify-write instructions |
| `bus pc=update-draw opcode=20` | Record cycles belonging to JSR within an inclusive PC range, using the debug symbols |
| `bus pc=8000-80ff opcode=06 value=80 stop` | Stop on any transfer of $80 by ASL zp in that PC range |
| `bus capacity=16384` | Start an unfiltered capture with 16,384 records of history |
| `bus clear` | Erase rows, pending stop and loss counters while retaining the configuration |
| `bus off` | Disable capture and release its memory |

Addresses, opcode and value use hex or known symbols. Capacity is decimal.
`r`, `w` and `rw` select directions. One command supplies a single rule.
All terms within a rule must match. A new `bus` command replaces the
configuration. `bus +` appends a rule. Both start a fresh recording.
A transfer that satisfies several rules is recorded once. Any matching
`stop` applies. Rejected configurations preserve the prior recorder.
The `clear` command affects ordinary breakpoints and data watches only.

## Interpreting a record

| Kind | Direction | Meaning |
|---|---|---|
| `opcode`, `operand` | r | Opcode fetch or subsequent instruction byte |
| `read`, `write` | r, w | CPU data, pointer or stack access, including the request written to $4014 |
| `vector` | r | One byte of an IRQ, BRK or NMI vector |
| `dummy_read` | r | Discarded read, including an incorrect page before index carry or a discarded PC fetch |
| `dummy_write` | w | Original byte written before the modified byte in a memory read-modify-write instruction |
| `dma_halt` | r | Read on which the CPU accepts a DMA halt |
| `dma_dummy` | r | Read during DMA alignment or sample fetch setup |
| `dma_hold` | r | Continued controller read without another shift. The recorder repeats the halt byte |
| `oam_read`, `oam_write` | r, w | DMA source read and destination write at $2004 |
| `dmc_read` | r | Sample byte fetched during DMA |

`addr` is the CPU address before mirrors are decoded. `value` is the
CPU-side read byte or the supplied write byte before any device-specific
masking. `cycle` counts completed CPU cycles. The first transfer in a
step is at the preceding CPU state’s cycle count plus one. Derived
timestamps extend the core’s wrapping 32-bit counter to the host’s
64-bit timeline. A rewind or load can move that timeline backward.
`pc` and `opcode` identify the enclosing instruction. DMA that stalls
an opcode fetch is grouped with the instruction awaiting the fetch.
The interrupt entry after an instruction is grouped with that instruction.
An interrupt hijacking BRK retains BRK’s PC and opcode.

Capture does not cover power-up or reset cycles, the PPU’s separate
VRAM bus, the electrical state of pins, or cycles after the debugger
latches JAM. `dma_hold` models an asserted line without performing
another controller read. Counting every `r` at $4016 as a separate
controller shift would overestimate the shifts. See the [DMC
collision checks](VALIDATION.md#controller-reads-during-dmc-audio) for targeted coverage.

With original Famicom wiring, an
extra controller clock during DMA appears as `dma_dummy`. The NES
and AV-style profiles report `dma_hold` for that cycle. When the
refill also decodes the same port, the first halt is a sampled pin
value without an extra shift in the Mesen 2.1.1 model. Use the
subsequent bus records and `register_read` to distinguish this case.

## Simultaneous PRG output during a write

On explicit AND-conflict boards,
`write` and `dummy_write` records at `$8000–$FFFF` carry an optional
`prg_drive` byte. This is the ROM's contribution at that address on
this cycle. The mapper sees `value & prg_drive`. The filter, logical
watch and `value` field still report the CPU byte. No second bus record
or cycle is added. The field is absent on other boards, read cycles,
RAM accesses and writes to other devices.

Probe displays `WR&11>01` for a CPU write of `$13` when the selected
ROM byte is `$11`. `OLD&11>11` identifies the old-value write of a
read-modify-write instruction. Use `bus w 8000-ffff` to see both writes
and any change of the ROM byte between them.

## DMC reads that also decode an internal register

When the 6502 stalls inside `$4000–$401F`, the internal register decoder
can combine the held CPU address's upper bits with the low five bits
of a DMC fetch. For example, `$C415` can also select `$4015`. The CPU
performs one DMA cycle and reads the cartridge byte. The DMC receives
the status byte in this case. Reading status clears a pending APU frame
interrupt even when the program asked for controller input.

`BusEvent.dmc_overlap` exposes the collision. The JSON property is
absent on all ordinary transfers. This example shows selected fields
from a stalled controller read during the NROM test.

```json
{
  "cycle": 9449, "addr": 50197, "value": 255, "access": "r", "kind": "dmc_read",
  "dmc_overlap": { "register": 16405, "register_read": true, "sample": 16 }
}
```

- `addr` and `value` identify the external cartridge transfer. Physical
  filters match these fields. Use `bus kind=dmc_read` to see both
  sources. A watch on `$4015` alone will miss the `$C415` transfer.
- `register` names the simultaneous internal decode. `register_read`
  indicates a distinct internal access. It is true for status even when
  the CPU is already holding `$4015`. It is false if the same controller
  output stays asserted through the DMA fetch. The CPU's resumed read
  then advances the serial port once. A different controller can be
  clocked by the DMA independently of the held port.
- `sample` is the resulting byte loaded into the DMC. The graphical Bus
  pane keeps `FF` in the data column and shows `DMC+4015>10` on this
  row. A label such as `DMC=4016>E0` identifies a continuously asserted
  controller output. The pause notice uses the same notation. The
  filter name remains `dmc_read`.

This models [the NES DMA decoder](https://www.nesdev.org/wiki/DMA)
during standalone DMC halts with the standard NES controllers.
A status read consumes the internal byte. For controllers the model
keeps cartridge bits on the port's undriven lines and applies a bitwise
AND elsewhere. On the default NES-001 those lines are D7 through D5.
A continually asserted output uses the existing data
latch for its internal contribution, following the
[Mesen 2.1.1 convention](https://github.com/SourMesen/Mesen2/blob/2.1.1/Core/NES/NesCpu.cpp#L420-L483).
This is a deterministic digital approximation. Device-specific pin
contention, original Famicom wiring, expansion devices, this decoder
during simultaneous OAM DMA, and instructions fetched out of I/O
space on PAL have no hardware validation here. The PAL operand
controls defer the halt to the following opcode fetch.

The `hvc001` setting uses Mesen's extra clocks during stalled reads.
For an all-ones cartridge sample at $C416 during a $4016 read,
the wiring test places A and Select on
port 1. With AV-style wiring, the internal decode holds the address,
the sample becomes $F8 and the CPU resumes with $F9. On `hvc001`
the two dummy reads consume A and B. The internal decode clocks
Select, so the sample becomes $F9 and the CPU resumes with $F8.
This is an observation on the selected NTSC and Dendy test alignments.

## Aborted DMC transfers

A sample stop can change the CPU's position by one clock even when
the DMC fetch count is unchanged. [NESdev's DMA description](https://www.nesdev.org/wiki/DMA#Bugs)
distinguishes two stop conditions. A clear of bit 4 of `$4015`
explicitly stops the reader. Finishing a one-byte non-looping sample
just before a shifter reload can also stop the reader during its next
halt request. In the latter case the cursor follows the
[Mesen 2.1.1 convention](https://github.com/SourMesen/Mesen2/blob/2.1.1/Core/NES/APU/DeltaModulationChannel.cpp#L87-L108)
of returning to the configured start address.

A stop scheduled on the preceding APU cycle takes effect after two
or three CPU clocks, depending on parity. The debugger reports the
countdown as `apu.dmc.stop_delay`. It is zero when no stop is
scheduled. Save states retain the countdown, including when DMA is
pending. An idle countdown is omitted on disk
and remains numeric zero in Probe. A console
reset clears it. Changes to a live countdown do not retract a
register access that already took place.

For example, with NTSC Mesen-origin timing and the synthetic rate-15
fixture, the first reload would attempt to halt the CPU at cycle 806.

| CPU event | Observation |
|---|---|
| Stop at cycle 803 or 804, CPU reads at 806 | One `dma_halt` at 806. CPU repeats the access at 807. No second `dmc_read`. |
| Stop at 803, CPU writes to zero page at 806 | Write proceeds at 806. No halt or second fetch. |
| First and only byte fetched at 803, CPU reads at 806 | One `dma_halt` at 806. No second sample byte. |
| First and only byte fetched at 803, pad data read at 806 | The halt and resumed read see the same pad bit. The serial port advances once. |

On a canceled standalone DMC halt there is no intervening sample
address to deassert the pad output. The recorder shows the held
address and data on the halt cycle and the read that completes on
the next CPU cycle. Logical read breakpoints see one completed
instruction access. This is the standard NES controller model used
by [Mesen](https://github.com/SourMesen/Mesen2/blob/2.1.1/Core/NES/NesCpu.cpp#L324-L345).
The original Famicom controller wiring, exact chip revisions,
aborted DMA combined with OAM, and the optional one-byte hardware
glitch that duplicates a complete transfer are outside these checks.

## Rust and JSON

Use `Machine::set_bus_trace(Some(config))` before advancing the CPU.
`None` disables capture. `BusConfig::default()` captures every transfer.
An example selecting all accesses with a stop on the original value of
an ASL zp at $10 follows. Numeric JSON fields are decimal.

```json
{
  "capacity": 4096,
  "filters": [
    {},
    {
      "start": 16,
      "end": 16,
      "access": "w",
      "opcode": 6,
      "kind": "dummy_write",
      "stop": true
    }
  ]
}
```

`BusFilter` accepts optional `start` and `end`, defaulting to 0 and
65535. To match a single address set both to that address. A lone `pc`
matches one PC. `pc_end` requires `pc`. Add `value` and `opcode` to
compare bytes. `access` defaults to `rw` and `stop` defaults to false.
Use `validate()` to check one rule and `accepts(&event)` to apply it to
a saved event. A driver that implements stops calls `bus_hit()` after
each `step()`. This consumes the first pending match, independently of
the logical `hit()` API. Bulk methods continue running until their
own termination condition.

`bus_tail(n)` iterates over the most recent retained transfers in
chronological order. `bus_events(after, limit)` returns JSON records with
`id` strictly greater than `after`. Start with zero and pass the returned
`next` while `has_more` is true. Each event has `id`, `cycle`, `pc`,
`opcode`, `addr`, `value`, `access` and `kind`. Only an overlapping DMC
fetch also has `dmc_overlap`. IDs start at one and
increase once per recorded match. Changing the configuration resets
IDs. Reset, checkpoint restoration and `clear_bus_events()` clear rows,
pending hits and counters but preserve the filter configuration and
continue the ID sequence. A checkpoint contains no bus history.

The ring holds 1–65,536 entries, with 4,096 by default and at most
64 filters. A page returns at most 4,096 entries. The envelope includes
`enabled`, `capacity`, `retained`, `oldest` and `newest`. `dropped` counts
evicted matches. `lost` counts raw cycles beyond 2,048 observations
in one instruction including DMA. Treat nonzero `lost` as an incomplete
trace, even if the active filter would have matched few cycles.
