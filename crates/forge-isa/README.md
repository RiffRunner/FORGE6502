# FORGE6502 instruction database

`forge_isa::OPCODES` indexes the 256 RP2A03/RP2A07 encodings by byte. `opcode(byte).details()` exports JSON-serializable metadata, including aliases, register and flag sets, bus sequence, compatibility and evidence. Mnemonics are case-insensitive. `lookup` chooses documented encodings when one exists for the given mnemonic and addressing mode.

## Encoding policy

| Class | Count | Official | Stable (default) | Manual | Experimental |
|---|---:|---|---|---|---|
| Official | 151 | Yes | Yes | Yes | Yes |
| Stable undocumented | 85 | No | Yes | Explicit | Yes |
| Hardware-sensitive | 8 | No | No | Explicit and acknowledged | Explicit |
| JAM | 12 | No | No | Explicit and acknowledged | Explicit and acknowledged |

The conservative hardware-sensitive set is $8B XAA, $AB immediate LAX, $93/$9F AHX, $9B TAS, $9C SHY, $9E SHX and $BB LAS. The immediate mask and high-byte store effects can depend on the physical CPU and bus conditions. LAS is excluded conservatively due to its stack effects. No current optimizer proves the necessary conditions to introduce a sensitive encoding. The stable set includes non-immediate LAX, SAX, DCP, ISC, SLO, RLA, SRE, RRA, ANC, ALR, ARR, AXS, alternate SBC and NOP variants. The link verifier rejects automatic NOP reads outside guaranteed internal RAM.

## Bus and semantic model

A, X, Y and S denote the accumulator, index registers and stack pointer. Each fetch reads PC implicitly. A value in the status flag sets denotes a logical bit, with B and bit 5 handled when serializing the status to the stack. The CPU retains D. Arithmetic is binary for all D values. Register and memory results wrap to 8 bits. PC wraps to 16 bits. The stack address is $0100 OR S.

Bus notation uses R for read, W for write, DR for discarded read and DW for the old-value write of a read-modify-write. Each is an observable event. EA denotes the effective address. The uncorrected address uses the base high byte before a page carry. An event followed by a question mark occurs only on the indicated condition. JAM has two entry cycles followed by a halted bus sequence until reset. The optional verifier follows the reference trace, reading $FFFF, $FFFE twice and then $FFFF repeatedly.

`Cpu::step(&mut bus)` executes one instruction or one halted read through a user-supplied `Bus`. A plain 64 KiB byte array also implements the trait. `step_with_profile` accepts a mask model for XAA and immediate LAX. The default reference mask is $EE. A second mask $FF or a custom byte permits sensitivity testing. Stores use the high byte of the base address plus one as a mask and may replace the effective high byte on carry. The verifier excludes RDY stalls, asynchronous interrupts and DMA. The integrated system emulator is a distinct implementation.

## Validation

The public conformance suite exercises instruction encodings, CPU results and bus accesses. Run it from the source root.

```powershell
cargo test --locked -p forge-isa
```

Timing and addressing follow the [6502 instruction reference](https://www.masswerk.at/6502/6502_instruction_set.html), [NESdev CPU notes](https://www.nesdev.org/wiki/CPU) and [addressing-mode tables](https://www.nesdev.org/wiki/Addressing_modes). The implementation checks [bus-cycle behavior](https://github.com/iliak/nes/blob/master/doc/6502_cpu.txt) in the reference interpreter. The [undocumented instruction reference](https://www.nesdev.org/wiki/CPU_unofficial_opcodes) informs the classification.

## Linked cycle analysis

`Opcode::timing(pc, operand, index)` takes the opcode address, raw operand in little-endian order (signed displacement encoded in the low byte for a branch) and the applicable X/Y value before execution when known. Its `min` and `max` cycle counts exclude DMA. The branch penalty compares the taken target with PC + 2, including address wrap. Absolute indexed loads from a page-aligned base cannot incur a crossing. An unknown indirect pointer retains the possible penalty unless Y is known to be zero.

The result's `worst_case()` adds 514 cycles for writes that may initiate [OAM DMA](https://www.nesdev.org/wiki/DMA). Consecutive read-modify-write writes generate one transfer, using the last written page. Indirect destinations and hardware-sensitive store-high addresses remain conservative. DMC DMA, interrupt preemption and other external stalls are excluded. JAM reports entry timing alone.

The offline `timing` test compares against the CPU stepper over 1,048,576 branch executions, all 65,536 low-operand and index pairs on every page-sensitive indexed read, and 589,824 instruction probes for possible writes to $4014. These checks validate timing metadata and bus destinations. The reference stepper itself does not perform DMA.
