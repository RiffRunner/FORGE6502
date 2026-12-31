# Native assembly and linking

This syntax accepts traditional 6502 mnemonics, zero-page and absolute addressing, low and high byte expressions, local labels, and common ca65-style data directives. It defines its own object format and macro syntax. ca65 objects, linker scripts and full ca65 source compatibility are outside the supported interface.

```asm
.segment "ZEROPAGE"
counter: .res 1

.code
reset:
    sei
    cld
    ldx #$ff
    txs
    lda #0
    sta counter
@loop:
    inc counter
    jmp @loop
nmi: rti
irq: rti
.vectors nmi,reset,irq
```

## Syntax

One instruction or directive per UTF-8 line. A global or local label ending in a colon may precede an instruction. A semicolon or two slashes introduce a comment outside quotes. Symbols are case-sensitive. A label beginning with @ or a dot is scoped to the most recent global label. Mnemonics and register names ignore case. `LDA $08` forces a short operand where supported and `LDA $0008` requests absolute encoding. For symbols, the linker chooses zero page when possible. `LDA.b variable` and `LDA.w variable` force a width. `ASL` and `ASL A` select the accumulator. A bare parenthesized address is legal only for `JMP ($1234)`. Write `LDA.b (base+1)` for grouped direct addressing, or `LDA ($10),Y` for indexed indirection.

```asm
size = 1 << 4
.equ limit, size * 3
.define enabled 1
.macro countdown value
    ldx #\value
%%again: dex
    bne %%again
.endmacro
.if enabled
    countdown limit
.else
    nop
.endif
.include "shared.s"
    rts
.align 256, $ff
data: .byte $10, %00000001, -1, 'A', "text"
.word data, data + 2
tiles: .incbin "graphics.bin", 16, 128
.assert (<data) == 0, "data must start on a page"
```

The prefix `%%` makes a local macro name unique per invocation. Macro names cannot shadow directives or CPU mnemonics. Parameters must be distinct. Includes and macros restore the caller's local label scope when they return. Conditional blocks support `.if`, `.ifdef`, `.ifndef`, `.elseif`, `.else` and `.endif`. Both `.if(ON)` and `.if ON` work. A skipped arm never evaluates expressions or opens files. A test of `.ifdef @local` resolves in the current global label scope.

A leading label binds the current location before any included text, binary bytes or macro expansion. Writing `entry: .include "entry.s"` is equivalent to putting the label on the preceding line. An included `.org` or bank change after that label can move the first emitted instruction. If the label should point into a new bank, place it after the bank change. File paths resolve against the containing source. Binary offset and length are optional nonnegative byte counts. Included data remains data even if its bytes match opcodes. Conditional directives, macro definitions and compiler markers occupy their own lines.

### Common assembly conventions

| Input | FORGE behavior |
|---|---|
| `* = $8000` | Same as `.org $8000` in the current segment |
| `.byt`, `.db`, `.byte` | Emit bytes. Quoted strings use UTF-8 without a terminator |
| `.hex 00FF 7E` | Emit hexadecimal pairs as raw data. Each whitespace-separated group must contain an even number of hexadecimal digits |
| `.asciiz "start"` | Emit one ASCII string followed by a zero byte. Embedded NULs are rejected |
| `.addr`, `.dw`, `.word` | Emit little-endian words |
| `.lobytes`, `.hibytes`, `.bankbytes` | Emit bytes 0, 1 or 2 from each expression |
| `.import`, `.export` and `.global` | Check the declaration against the translation unit. Ordinary global names still resolve automatically |
| `.importzp`, `.exportzp`, `.globalzp` | Also check that the symbol lies in $0000–$00FF after final placement |
| `.forceimport` | Require one or more names, even without a reference from emitted code |
| `lda z:addr`, `sta a:addr,x` | Force direct zero-page or absolute width. Specify only one width override |
| `.setcpu "6502"` | Accept the 6502 declaration. The cartridge configuration and opcode policy remain authoritative |
| `.macpack longbranch` | Enable the eight conditional jump macros used in CC65 listings |
| `.pushseg`, `.popseg` | Suspend the current segment and return to its updated cursor after other sections are emitted |
| `.mapsegment "HUD", prg, 62, $d800, $e000` | Bind subsequent selections of a custom segment to a physical bank and CPU address interval |
| `.proc update` or `.proc update: near` through `.endproc` | Emit an entry label and give the body its own symbol namespace |
| `.scope Counters` or `.scope` through `.endscope` | Group declarations under a named or private namespace without emitting an entry label |
| `:` with `:+`, `:++`, `:-` or `:--` | Bind an unnamed label. Count forward or backward in expanded source order. Repeated `>` and `<` are also accepted |
| NESASM `.inesprg`, `.ineschr`, `.inesmap` and `.inesmir` | Unsupported. Configure the cartridge in `Forge.toml` or with build flags |

The syntax supports common [ca65](https://cc65.github.io/doc/ca65.html) source conventions. Linker scripts and foreign object formats still require translation.

Namespace members use simple identifiers. Inside the body use `update` for a local label. In an expression outside the body use `player::update`. Objects, maps and name-only directives use the dotted spelling `player.update`. Procedure entry names and named members retain FORGE's ordinary global visibility. An unnamed scope and unnamed labels stay private to the translation unit. Unnamed labels preserve the current `@local` scope. Macro and repeat expansion contributes to the same unnamed-label count as surrounding statements.

Use one namespace level with a name of at most 63 bytes. Close the block within the same source, expansion and pack boundary. Place import and export declarations outside. Use `::name` in expressions to refer to a global even when a same-named local exists. A numeric assembly-time condition cannot use an unqualified name before its declaration in the current namespace. This prevents a later definition from changing a value already used by the parser. Relocations can refer to members declared later. Nested namespaces, far procedures and ca65 visibility rules require translation.

### Repeats and macros

```asm
.macro transfer source, destination
    .local again
    ldx #3
again:
    lda source
    sta destination,x
    dex
    bpl again
.endmac
    transfer {table,x}, $0200
    rts
table:
    .repeat 2, row
        .repeat 4, col
            .byte (row << 4) | col
        .endrep
    .endrepeat
```

An invocation with complete identifier parameters substitutes them outside strings, character literals, hex constants and longer identifiers. If the definition uses a backslash before any parameter, **all** parameters in that definition use the older escaped syntax. Braces protect an entire comma-containing argument. `.local` declares up to 64 private names at macro top level. The expansion has its own identity even when a library in the same link uses the same macro. Macro definitions end with `.endmac` or `.endmacro`. Optional arguments, computed macro names and nested macro definitions are unsupported.

`.repeat count[,index]` accepts a resolved integer from 0 to 65,536. The optional index is zero-based and visible to expressions inside the body, including nested count expressions. An inner counter shadows the outer one until `.endrepeat` or `.endrep`. Counters never enter the object symbol table. Repetitions keep original source lines. A macro expansion maps to its invocation. Includes, macro expansion and repetition share the nesting, line and byte limits.

For generated labels the standalone form `.ident(.sprintf("page_%02X", i)):` is accepted. It takes a single integer expression between zero and $FFFFFFFF. Use one decimal (`%d`, `%u`) or hexadecimal (`%x`, `%X`) conversion and optional zero padding of one through eight digits. The result must be a valid ordinary identifier. It enters the normal label scope directly. It cannot inject instructions, directives or multiple statements.

### Linkage declarations

`.export answer:absolute=42` defines and checks a constant. A plain export requires a definition in that object. An import rejects a definition in the same object. `.global` accepts either. Use a `zeropage` address class or the `zp` directive suffix for a checked byte address. The `absolute` class permits widening through $FFFF and still allows the linker's zero-page shortening. Force a width at each use for cycle-sensitive code.

Unused imports do not extract library members. The zero-page check is an ordinary link assertion in each section that defines or references the symbol. Discarding the last use drops that assertion and any dependency it would cause. `.forceimport` and `.retain` deliberately add dependencies. Declarations do not make every other label private. Use distinct global names in separate translation units.

### Expressions

Numbers use decimal, `$` or `0x` hexadecimal, `%` or `0b` binary and ASCII characters in single quotes. Expressions support grouping, unary `+ - ! ~ < >`, multiplication, division, remainder, addition, subtraction, shifts, comparisons, bitwise operators and logical `&&` and `||`. Arithmetic uses checked signed 64-bit integers. Shift counts are 0 through 63. Unary `<` and `>` extract low and high bytes, so use `#>(table+1)` to include addition. A standalone `*` is the current location. `bank(label)` evaluates to the physical bank index. Layout directives must resolve when encountered. Forward references work in instruction operands, constants, data, assertions and vectors. `.byte` and `.word` accept signed or unsigned values fitting their width. Words are little endian.

`.lobyte(v)`, `.hibyte(v)` and `.bankbyte(v)` select bits 0–7, 8–15 and 16–23 of an integer. `.loword(v)` and `.hiword(v)` select bits 0–15 and 16–31. `.bank(symbol)` is the physical cartridge bank. Infix `.mod`, `.shl`, `.shr`, `.bitand`, `.bitor`, `.bitxor`, `.and` and `.or` use the precedence of the corresponding native operators. `.not(v)` tests for zero, while `.bitnot(v)` complements all 64 bits. Parenthesize mixed arithmetic and bitwise expressions when porting code because operator precedence can differ across assemblers.

## Instructions and constraints

`SBC #1` selects $E9. `SBC@$EB #1` or `.opcode $eb, 1` preserves the alternative encoding. `.opcode` takes the numeric operand, with a destination address for branches. `.exact on` prevents long branch expansion until `.exact off`. Otherwise out-of-range branches widen to an inverse branch over a three-byte JMP after zero-page shortening settles. The linker permits at most 96 layout passes and six million node visits during layout.

`.macpack longbranch` explicitly enables `jeq`, `jne`, `jmi`, `jpl`, `jcs`, `jcc`, `jvs` and `jvc`. These expand even with ordinary relaxation disabled. A previously defined bare label in the same PRG placement can use a two-byte branch for displacements from −127 through −2. The −128 boundary, forward labels, numeric targets and expressions use the inverse branch over an absolute JMP. Use a label in place of a current-location expression. The parser rejects colliding macro names. Other macro packs require explicit source definitions.

`.opcodes official` narrows the active policy. `.opcodes default` restores the inherited policy. Includes, macro expansions and explicit blocks inherit restrictions and restore their caller's settings on exit. For instance, combining stable and manual permits explicit stable instructions while all automatic instructions must be documented. Every resolved instruction is checked again at link, including branch relaxation and generated mapper code.

Native assembly is explicit. A compiler calling `assemble_generated` delimits user assembly with `.explicit` and `.endexplicit` on separate top-level lines. The caller must reserve both markers in its user input. The assembler rejects markers introduced by includes, conditionals, labels and macros.

```asm
.budget 6
    lda #$80
    sta $2000
.endbudget
```

A `.budget` bounds execution from its first instruction up to the region end or first RTS/RTI, including that return. The linker follows both edges of each ordinary forward conditional branch on the final layout. It adds the crossing penalty only to a taken branch crossing a page. Forward jumps, including relaxed branch pairs, can target an instruction in the region or its exact end. Unproven loops, indirect jumps, traps, unknown calls, data, changes of segment or origin, and budgets spanning multiple objects fail validation. A symbolic JSR may call a proven fixed routine. A generated `.farcall` may reach a proven switchable leaf. Either can use a separate object or library. See [Bank calls](#bank-calls).

```asm
.budget 29
    ldx #3
sample:
    lda $10fd,x
    dex
    bne sample
.endbudget
```

With the branch and target on the same page the three indexed loads cost 5, 4 and 4 cycles. The two taken branches and final untaken branch cost 8 cycles. Initializing and decrementing X takes 8 more. A different placement can change this bound.

A backward conditional requires a proven outcome on every iteration. The condition must immediately follow INX, DEX, INY, DEY or an immediate CMP, CPX or CPY with a known register. Increments and decrements establish sign and zero. Comparisons also establish carry. The analysis follows exact counter wrap, nested loops, forward exits and inverted branches over backward JMPs inserted during relaxation. Each iteration pays its actual page-crossing and potential DMA costs. Unknown input or a path bypassing the test can prevent certification. Analysis stops after 1,048,576 instruction positions per budget or 4,194,304 across a link. Exceeding the work limit leaves the contract unverified and fails the build.

The bound propagates known bits of A, X and Y across immediate loads, transfers, immediate AND/ORA/EOR and accumulator ASL/LSR. Constant index increments and decrements wrap as bytes. Other register writes invalidate those facts. Joins retain only facts shared by all incoming paths. These facts can eliminate page penalties and rule out some indexed writes to $4014. A possible [OAM DMA](https://www.nesdev.org/wiki/DMA) adds 514 cycles, including indirect and hardware-sensitive stores whose destination cannot be proven safe. DMC steals, IRQ or NMI preemption, mapper changes during execution and the calling convention at return are outside the proof. The API `analyze_cycles(&[Line])` returns conservative lower and upper cycle bounds for one contiguous PRG region and checks widths rather than trusting cached cycle values.

## Placement

| Board | PRG KiB | PRG bank KiB | CHR KiB | CHR bank KiB |
|---|---|---|---|---|
| NROM 0 | 16 or 32 | entire image | 0 or 8 | 8 |
| MMC1 1 | 32 to 256 | 16 | 0 or 8 to 128 | 4 |
| UxROM 2 | 32 to 256 | 16 | 0 | 8 |
| CNROM 3 | 16 or 32 | entire image | 8 to 32 | 8 |
| MMC3 4 | 32 to 512 | 8 | 0 or 8 to 256 | 1 |
| MMC5 ELROM 5 | 128 to 512 | 8 | 128 to 512 | 1 |
| AxROM 7 | 32 to 256 | 32 | 0 | 8 |
| SL-5020B 12, submapper 0 | 512 | 8 | 512 | 1 |
| VRC4a 21, submapper 1 | 32 to 256 | 8 | 8 to 512 | 1 |

Sizes must be powers of two. Zero CHR means 8 KiB CHR RAM. ELROM, SL-5020B and VRC4a require NES 2.0. Other listed targets also support legacy iNES. Dendy timing requires NES 2.0. Simple headers cover the listed capacities, with 8 KiB of battery-backed PRG RAM when requested. No submapper-specific extension is inferred.

Set `--nes2 --submapper 1` for UxROM, CNROM or AxROM with no bus conflicts or `--nes2 --submapper 2` for boards with AND-type conflicts. Variant 0 leaves the wiring unspecified. VRC4a has its own mandatory submapper 1. All other submapper requests fail validation. This uses the [NES 2.0 header](https://www.nesdev.org/wiki/NES_2.0) and [discrete board assignments](https://www.nesdev.org/wiki/Submapper). The default omits `submapper` in serialized targets, preserving legacy configurations.

For a cartridge that needs zero-filled PRG gaps, put `.prgfill $00` on its own line at the top level of a native assembly unit. The argument is an assembly-time integer in 0 through 255. Omit it to inherit the choice of other selected units. All explicit requests in linked objects and selected archive members must agree. A discarded archive member has no effect. Place the directive outside includes, macros, inline code, namespaces, views, segment stacks, cycle budgets and packed blocks.

The setting applies to every unoccupied physical PRG byte. It leaves CHR, explicit reservations, alignment, vectors and generated bank-switch bytes unchanged. Gaps remain available for placement and are never executable. The verifier checks the final gap bytes. Memory reports include `prg_fill` only when explicitly selected. Native export preserves this choice with the directive.

Use `.bank 3, $a000` for a physical PRG bank and CPU address. `.org $a120` seeks inside the current window. Unwritten PRG bytes default to $FF and CHR bytes default to zero. `.chr 4, 16` starts 16 bytes into CHR bank 4. CHR data may span consecutive banks. `.res count[,fill]` reserves uninitialized RAM or emits bytes in a ROM segment. RAM reservations reject a nonzero fill. Initialize RAM explicitly in startup code. .align uses a power-of-two boundary. CODE, RODATA, DATA and STARTUP share the current PRG cursor. ZEROPAGE or ZP allocates $0000–$00FF, BSS or RAM allocates $0200–$07FF, and XRAM or SRAM allocates $6000–$7FFF when supplied by the board. CHR or CHARS selects CHR ROM. BANKn starts bank n at its default window. VECTORS selects the last six bytes. Overlaps, partial vectors and overflows fail the link.

`.vectors nmi,reset,irq` writes the final six bytes without changing the active cursor. If absent, the linker warns and infers matching symbol names or the first instruction in the final bank, defaulting missing handlers to reset. Prefer explicit vectors. Reset must enter $C000 or above for [UxROM](https://www.nesdev.org/wiki/Programming_UNROM) and MMC1, $E000 or above for [MMC3](https://www.nesdev.org/wiki/MMC3), MMC5 ELROM, SL-5020B or VRC4a, or $8000 or above otherwise.

[MMC1 power-on modes](https://www.nesdev.org/wiki/Programming_MMC1) can vary. Multi-bank MMC1 and AxROM get a reset stub at $FFF0, a local RTI handler at $FFF6 and vectors at $FFFA in each non-final bank missing a vector table. A shared jump lives at $FFF5 in the final bank. This costs 13 bytes per generated table and stub, plus three bytes for the jump. AxROM writes to a conflict-safe $FF. MMC1 writes bit 7 to [reset the serial register and select mode 3](https://www.nesdev.org/wiki/INES_Mapper_001). The final bank enters the requested reset handler directly. That handler must initialize any mapper state it depends on. Supply complete upper-window vectors and handlers in a bank to override its stub. Reserve these locations in the lower window too, where the same physical bytes are visible as $BFF0 and above on MMC1.

CHR labels carry the physical bank number and a bank-relative offset even after a contiguous include crosses 64 KiB. For a multi-bank interval use `(bank(end)-bank(start))*bank_bytes+end-start`, with `bank_bytes` set to the CHR unit in bytes. `.org` in CHR is relative to the selected `.chr` bank. CHR alignment uses the physical offset from the beginning of CHR ROM. Cartridge RAM reservations need MMC1, MMC3 or an explicit battery-backed configuration. AxROM uses mapper-controlled single-screen mirroring.

### Mapper 5 ELROM

The Direct Pages example targets a separate
[MMC5 board](https://www.nesdev.org/wiki/ExROM). Require `--nes2` and
submapper zero. Choose horizontal or vertical mirroring and initialize
`$5105` to `$50` or `$44` respectively. This profile has no cartridge RAM,
battery, trainer or four-screen option. The two ROM capacities may differ.

Both [MMC5 bank modes](https://www.nesdev.org/wiki/MMC5) use mode 3.
The program sets up the registers. In particular, write `$5116`
before reading the penultimate bank. The final bank starts at `$E000`
and holds all three vector targets. The linker checks ordinary writes to
the mode and PRG registers there. A store to `$5114` or `$5115` needs bit 7
set for ROM. Partial register facts suffice when a dynamic bank number
is combined with `ORA #$80`. The following initialization is for 512 KiB
PRG ROM, 8×8 sprites and vertical mirroring.

```asm
.bank 63
reset:
    sei
    lda #3
    sta $5100
    sta $5101
    lda #$ff
    sta $5117
    lda #$be
    sta $5116
    lda #$80
    sta $5114
    lda #$81
    sta $5115
    lda #$44
    sta $5105
    lda #1
    sta $5130
    lda #$ff
    sta $5120
    lda #0
    sta $5130
idle:
    jmp idle
unused:
    rti
.vectors unused, reset, unused
.chr 511,1023
last_pixel: .byte $a5
```

The high page bit is captured when writing a pattern selector.
The final `STA $5130` leaves slot 0 mapped to page `$1FF`.
Use `$5116 = $8E` at 128 KiB PRG, `$9E` at 256 KiB, or `$BE` at 512 KiB.
Keep `$5117 = $FF`. The two lower PRG windows use `.bank n,$8000` and
`.bank n,$A000` in separate physical banks. The native linker can
place `.pack chr,bank=511` on a 512 KiB CHR target.

The verifier rejects indirect stores, hardware-sensitive writes,
ambiguous indexed writes that can reach PRG or mode registers or
absent RAM, and known writes to `$6000..$7FFF`. It tracks direct control
transfers involving known low-window banks. Mode and PRG guards discard
register assumptions at vectors, call targets, backward or cross-window
entries and ROM-indirect destinations. A RAM-indirect jump, a computed
return or an interrupt handler that modifies registers outside the
calling convention can change the reachable state. This local check
does not establish initialization on every dynamic path or prove every CHR access.
Keep mapper initialization and changes explicit. Generated switchable
gates and `.pack switch` are unsupported here.

### Mapper 12 SL-5020B

This [board](https://www.nesdev.org/wiki/INES_Mapper_012) uses a separate CHR A18 latch. Choose `--mapper sl5020b --nes2 --submapper 0 --prg 512 --chr 512 --mirroring vertical` or horizontal mirroring. This profile requires 512 KiB each of PRG and CHR ROM. It excludes cartridge RAM, a battery, four-screen storage and the unrelated submapper 1. An ordinary MMC3 cartridge still has a 256 KiB CHR ROM limit.

Program the MMC3-style CHR registers with the low eight bits of each 1 KiB page. Write $4132 with D0 for PPU $0000–$0FFF and D4 for $1000–$1FFF. Each bit selects pages 256–511 for its entire half when set, or pages 0–255 when clear. This grouping follows PPU A12 even with CHR inversion enabled. Software must plan compatible groups of pages and initialize the latch itself.

The MMC3 PRG placement and bank-call rules in this guide apply here as well. Set PRG mode 0 before calling. The R6 and R7 shadows must be distinct, initialized zero-page bytes. The generated gates leave $4132 untouched and restore the PRG bank. A callee that writes $4132 must arrange its own CHR restoration.

### Mapper 21 VRC4a

This ROM-only profile uses [NES 2.0 submapper 1](https://www.nesdev.org/wiki/Submapper)
and requires `--mapper vrc4a --nes2 --submapper 1`. Set `--prg 256 --chr 512`
for the largest supported cartridge. Choose horizontal or vertical mirroring.
The board requires its own mapper hardware. An MMC3 cannot acquire the
extra CHR address line through a header change.

The [VRC4 register map](https://www.nesdev.org/wiki/VRC2_and_VRC4) uses
CPU A1/A2 on this board. Low register offsets are `+0,+2,+4,+6`.
Legacy mapper 21, submapper 0 and VRC4c submapper 2 are rejected. The
linker assumes standard PRG mode, with the final two 8 KiB banks at
`$C000` and `$E000`. Reset enters the final bank. NMI and IRQ vectors
must target resident code. Write zero to `$9004` during reset before
using `$C000` or enabling interrupts. The program initializes all
mappings it needs. The linker inserts no implicit reset code.

| CPU port | Use |
|---|---|
| `$8000`, `$A000` | Select 8 KiB PRG pages in the respective windows. The low five bits select up to 32 pages. |
| `$9000`, `$9002` | Mirroring. Initialize to 0 for vertical or 1 for horizontal. |
| `$9004`, `$9006` | Both PRG swap and external RAM enable must remain clear. |
| `$B000` through `$E006` | Eight 1 KiB CHR slots, two per 4 KiB register group. For each slot write four low bits at offset 0 or 4 and five high bits at offset 2 or 6. |

For instance, `LDA #$0F` / `STA $E004` then `LDA #$1F` / `STA $E006`
maps physical page 511 into PPU `$1C00–$1FFF`. Program both halves while
rendering is off or during VBlank to avoid displaying the intermediate
page. Bank timing and PPU safety are the caller's responsibility.

The verifier checks mode-register aliases, including the ignored address
lines. It rejects PRG latch writes outside resident code, cartridge RAM
stores, read-modify-write operations on mapper registers and unresolved
writes that could reach restricted ports. Direct and statically resolved
indexed stores are supported. The selected-bank check tracks both low
windows separately and checks known mappings against physical instruction
entries and symbolic operands. Dynamic selections whose values are unknown
remain the programmer's responsibility.

### Temporarily selecting another segment

```asm
.bank 7,$e000
reset:
    lda #$12
    .pushseg
        .zeropage
        value: .res 1
    .popseg
    sta value
    rts
```

This MMC3 example assumes eight PRG banks. The saved cursor is recomputed on each placement pass. Re-entering a suspended segment and appending data advances its cursor. Switching to another physical bank, window or the separate vector section preserves the suspended position. Explicit `.bank` and `.chr` selections still seek to the requested origin. A segment stack saves placement state only, so labels and opcode policy retain their ordinary scopes. Close each pair in its original file or macro expansion, with at most 32 active pairs. Keep stack operations outside `.pack` and `.budget`.

## Named fixed segments

Use a placement preamble to assemble ca65 libraries that refer to project-specific linker segments. This example binds three custom names and then selects them from unchanged includes.

```asm
.mapsegment "FGAPI", prg, 62, $D800, $E000
.mapsegment "FGNMI", prg, 63, $EB00, $F000
.mapsegment "FGZP", zp, $D3, $D4
.include "api.inc"
.include "service.inc"
```

Each interval includes its start and excludes its end. Use `prg, bank, start, end` for a single CPU window or `zp`, `ram` or `xram` followed by the two addresses. Arguments must resolve at assembly time. A declaration binds subsequent `.segment "FGAPI"` directives in that source unit and its includes. The optional suffix `: zeropage` or `: absolute` checks the address class. Each name has a separate cursor, including through `.pushseg` and `.popseg`. A repeated selection appends after the previous bytes. `.org` may seek only within that interval. Actual occupied bytes and explicit reservations are checked for overlap during linking. Unused parts of the interval remain available to other allocations.

Declare the same range in every object using that segment. Objects share the cursor in link order, including selected archive members. A conflicting placement fails the link. Maximum 256 distinct custom names per assembly and per link. Segment names fold ASCII case, and built-in segment names remain reserved. This gives an explicit subset of segment placement. It does not parse an ld65 configuration, synthesize RAM copy routines or import ca65 object files.

## RAM views

An AXIOM declaration such as `@at($20) zp state: [u8; 4]` can share its storage with named fields in an assembly library.

```asm
.zeropage
.org state
.ramview state
frame: .res 1
score: .res 2
flags: .res 1
.endramview
.code
```

The compiler reserves the owner before allocating temporary values. Rust integrations can call `Object::reserve_ram("state", 0x20, 4)` for a matching assembly symbol. `.ramview` checks the fixed owner in this same object and leaves its bytes allocated exactly once. A plain equate cannot grant ownership. Compiler scratch, shared ABI blocks, duplicate owners and absent owners fail verification. The view permits holes, provided every named, nonempty `.res` lies inside the owner and none overlap another view. `.org` and the current segment still determine addresses. No stores or initializer bytes are generated.

A view may surround a source include, including one that selects its own RAM segment. Close the view in the same file. Keep `.pack`, `.align`, `.fill` and initialization values outside it. Detailed memory reports include `ram_views` sorted by CPU address, with `owner`, `name`, inclusive `start` and exclusive `end`. Summary reports count the owner and omit the aliases. Flattened native export preserves the occupied addresses and drops symbolic view names along with the other source names.

## Automatic placement

Use `.pack region[,alignment][,bank=N][,page][,discard]` and `.endpack` on their own lines. The first item is a label. The linker fits the whole block into one free interval, then resumes the caller's ordinary cursor and local label scope. Explicit sections retain priority even when declared later. Alignment defaults to 64 for `dmc` and 1 elsewhere. Supply a power of two up to 32768. Alignment uses CPU addresses for PRG and RAM and physical offsets for CHR. `page` keeps the entire block in one 256-byte page.

Use `.pack chr,16,bank=6` to place tiles in a free interval of CHR ROM bank 6 or `.pack switch_a,bank=2,page` for a one-page MMC3 or VRC4a routine in physical PRG bank 2 at $A000–$BFFF. The bank number must be known at assembly time. A constrained block never spills into another bank. RAM rejects this option. A fixed or DMC bank request must name the last bank. DMC sections still receive priority, then constrained sections before flexible peers. The optional `requested_bank` field in the link audit retains the requirement even when the section was discarded and has no final bank.

```asm
.pack zp
index: .res 1
.endpack
.pack fixed,16,page
colors: .byte $0f,$11,$21,$31
.endpack
```

| Region | Placement |
|---|---|
| `fixed` | Final PRG bank, including the upper mirror on 16 KiB NROM. Multi-bank AxROM needs explicit placement |
| `dmc` | One hardware sample in the final fixed PRG bank, aligned to at least 64 bytes and fully inside $C000–$FFF9 |
| `switch` | Switchable $8000 window on MMC1, UxROM, MMC3 mode 0 or VRC4a. Exclude the final two banks on MMC3 and VRC4a |
| `switch_a` | MMC3 mode 0 or VRC4a $A000 window, sharing the same physical pool as `switch` |
| `chr` | One physical CHR ROM bank. Split larger assets into labelled units |
| `zp`, `ram`, `xram` | $0000–$00FF, $0200–$07FF or board-provided $6000–$7FFF. Allocate with `.res` |

Use separate blocks for instructions and data. A block must be nonempty. Keep `.org`, `.bank`, `.align`, `.segment`, `.chr` and vector declarations outside blocks. Close each block within its file or macro and keep cycle budgets wholly inside or outside the block. Fixed code must end with a JMP, RTS, RTI or an intentionally enabled halt. Reading switched data still requires the right bank to be mapped.

Switched code requires `.farcall` from the fixed last bank. It must end in RTS and preserve the stack and mapper. Writes may use zero page or absolute CPU RAM at $0000–$00FF and $0200–$07FF. For indexed stores the full 256-address range must fit a single allowed interval. Indirect stores, high-byte-dependent stores and RAM mirrors fail verification. Direct external entry, vectors and statically resolved indirect jumps into switched code are rejected. Keep general routines under explicit `.bank` control.

A switched routine with branches has one entry at its first instruction. Forward branches, direct local JMPs and proven counted loops stay within this block. The linker checks all control targets, including both generated instructions after branch relaxation. The cycle analyzer separately proves bounded execution from the entry, with the same loop rules and limits as `.budget`. Calls, indirect jumps and unproven loop exits require manual placement.

The linker places address-constrained `dmc` blocks before other automatic blocks. Within each group it places larger blocks first, breaking ties by larger alignment and source order. It prefers the smallest fitting gap, then least leading padding, lower bank and lower address. Relaxation repeats placement when instruction widths or positions change. The plan considers explicit RAM allocations, physical mirrors, vectors, mapper bootstrap bytes and the shared UxROM conflict byte. The search caps active blocks at 4096 and gap tests at eight million across passes. This heuristic can miss a feasible arrangement. For E3113, reduce alignment, split a block, choose another region or pin a section explicitly.

For an optional second pass, give `build` or `link` a positive search budget
such as `--placement-search 1000`. With up to 64 live packed sections, the
linker tries a bounded set of alternatives and checks the complete image
for each one. It can reduce indexed read penalties and retry a failed fit
before reporting E3113.

When a group of routines must stay in one PRG bank but its starting
address has some flexibility, replace `.org first` with `.slide first,last`.
This authorizes up to 256 consecutive starting addresses. Ordinary builds
retain `first`. Search can move the origin to avoid page penalties after
checking instruction identity, branch targets and vectors. Review pointers stored as raw addresses.

### DMC samples

```asm
.pack dmc
snap: .incbin "snap.dmc"
.endpack
snap_addr = (snap - $c000) >> 6
```

Each `dmc` block holds only data. The [APU DMC format](https://www.nesdev.org/wiki/APU_DMC) requires a 64-byte start boundary and a length of `16 × $4013 + 1` bytes, from 1 through 4081. Load `snap_addr` into $4012 and the corresponding length code into $4013. The [WAV importer](../forge-assets/README.md#link-placed-dmc-samples) can emit the block and all four register symbols, including assertions to catch later edits. Include a sample only once.

Keep the mapped bank resident for the entire DMA interval, including repeats. The linker uses the upper mirror for NROM-128. On [MMC3](https://www.nesdev.org/wiki/MMC3) it uses only $E000–$FFF9, which remains fixed across PRG mode changes. For [MMC1](https://www.nesdev.org/wiki/Programming_MMC1) the linker warns that software must maintain PRG mode 3. Multi-bank AxROM has no fixed slot and fails automatic placement. An address and length test enumerates all 256 values of each hardware register independently, including starts close to vectors.

### Optional blocks and indirect references

`discard` makes a block eligible for removal. A live reference to any of its labels or equates keeps the entire block. The linker follows references transitively across objects and archive members, including expressions, byte extractions, `bank(label)`, assertions and vectors. An unreferenced cycle of optional blocks disappears together. In objects already selected, the standard `reset`, `nmi` and `irq` names are conservative roots. A live `.retain name[,name...]` pulls in the named symbols without emitting bytes. A missing symbol then fails the link.

Raw numbers, imported binary bytes, implicit PPU fetches and pointers assembled dynamically from unrelated values have no symbol dependency. Prefer `.word hidden` for a relocatable pointer. If `jump.bin` contains `00 81`, this 32 KiB NROM example needs both retention and an address check.

```asm
; Application object
reset: jmp (ptr)
ptr: .incbin "jump.bin"
.retain hidden

; Separate archive member
.pack fixed,256,discard
hidden: jmp hidden
.assert hidden==$8100
.endpack
```

Without retention the member can disappear. Without the assertion another routine at $8100 could satisfy the instruction-boundary check. For a banked destination, assert `bank(hidden)` as well and arrange the runtime mapping. A PPU example appears in [Tidelight](examples/packed.asm).

## Discrete bank selectors

`.chrselect expression` selects one 8 KiB CNROM CHR bank. `.prgselect expression,shadow` selects one 16 KiB UxROM PRG bank at $8000 and updates a caller-owned zero-page byte. Use a numeric bank index or `bank(label)`, including a label in a different object or live packed section. Link-time checks validate the board, bank range, direct bank-label kind, zero-page address and executing PRG window. A standalone numeric constant has no origin information.

```asm
; UxROM, 64 KiB PRG with CHR RAM
.zeropage
selected: .res 1
.bank 2,$8000
level: .byte 42
.bank 3,$c000
reset:
    .budget 9
    .prgselect bank(level),selected
    .endbudget
    lda $8000
done: jmp done
.vectors reset,reset,reset
```

Each selector loads A with an immediate bank number and writes A to the ROM address of that same immediate byte. The CPU and ROM drive identical data during the store, so a bitwise AND preserves the value. UxROM also stores A to the specified shadow before writing the latch. Its code must execute in the fixed upper bank. Use the same shadow in subsequent `.farcall` operations. The value and latch change in separate writes. Callers must prevent interrupt handlers from racing the sequence or clobbering A. Coordinate a CNROM change with video timing if rendering is enabled.

| Operation | Bytes | Nominal CPU cycles | Register effects |
|---|---:|---:|---|
| `.chrselect bank(tile)` | 5 | 6 | A, N and Z reflect the bank |
| `.prgselect bank(level),shadow` | 7 | 9 | A, N and Z reflect the bank |

These counts exclude interrupt and DMA stalls.


Generated bank changes appear as `selector` segments in the memory map. Verification rechecks each operand, the immediate address, the PRG slot, the selected bank and the sequence boundaries. It rejects a direct control transfer, interrupt vector or resolvable ROM indirect jump into a later instruction that skips setup. This also protects the interior of linked `.farcall` gates and the store in generated boot stubs. Entry through dynamically written RAM pointers and fabricated return addresses remains outside static verification. Flattened native listings retain the instructions but lose the generated-sequence tags on reassembly.

## Bank calls

```asm
.bank 1, $a000
worker: inc $20
    rts
.bank 63, $e000
dispatcher:
    .farcall worker, $10, $80
    rts
```

.farcall requires the fixed last bank, a switchable target label and a zero-page shadow holding the current bank number. It saves the shadow, selects the destination, invokes the routine with JSR, and restores the shadow and bank. A and flags are clobbered. The caller initializes the mapping and matching shadow, reserves three stack bytes plus callee use and prevents interrupt handlers from racing mapper writes.

MMC3 uses PRG mode 0, selecting R6 for $8000 or R7 for $A000. The optional third argument $80 selects CHR inversion. The last selector remains active. The linker can omit reselection for a proven packed leaf or a manually placed straight-line leaf with writes known to use zero page before placement. The final byte verifier follows both edges of every branch and checks stack and mapper preservation independently of timing. MMC1 requires mode 3, standard 256 KiB-or-smaller wiring, an idle serial register and enabled PRG RAM. All UxROM far calls share one $FF ROM byte reserved in the fixed bank to avoid bus conflicts. Arbitrary mapper state is never inferred.

VRC4a uses a 19-byte gate in the final $E000 bank. A gate costs 32 cycles in addition to the callee, including JSR, the bank save and both latch writes. Reserve and initialize a separate shadow for each of $8000 and $A000. Keep the active mode, both latch shadows and the return stack intact in callees. The optional MMC3 mode argument is unavailable here.

Executable verification checks generated mapper setup against the bootstrap template and vectors, verifies far-call instruction rows and mapper parameters, and checks for a callee in the selected physical bank. An MMC3 short call also requires a fresh proof of the callee's behavior. A valid instruction at the same CPU address in a different bank cannot satisfy that proof. A flattened native listing contains ordinary explicit instructions. Its numeric operands carry no record of the original mapping assumptions.

### Timing the complete call

```asm
; MMC3 mode 0. Enter with R7 matching its reserved shadow at $15.
.budget 429
    .farcall draw, $15
.endbudget
    rts

.pack switch_a,256,bank=1
draw:
    ldx #31
@row:
    txa
    sta $0200,x
    dex
    bpl @row
    rts
.endpack
```

The loop and callee RTS cost 391 cycles. The generated MMC3 sequence costs 38 cycles including the bank save, selector, shadow updates, JSR and bank restoration. The caller's final RTS is outside the contract. This link accepts 429 and rejects 428.

The entry must be the first instruction in a `.pack switch` or `.pack switch_a` block. Manual placement, interior entries, data and jumps into the middle of the generated sequence fail this proof. Neither replacing the call with equivalent user instructions nor disassembling a ROM carries the required provenance. The linker computes each target's bounds by physical PRG bank and CPU address after placement. It caches that result only for the current link. Backward branches, indexed page crossings, conditional exits and both halves of relaxed branches use the actual linked addresses.

Reserve the shadow and allow three unused stack bytes. The generated instructions preserve X and Y but the callee may change them. Treat A and arithmetic flags as clobbered. Enter with the correct mapper mode, bank, MMC3 CHR inversion and idle MMC1 serial latch as applicable. Do not let an interrupt or another routine modify the mapper or shadow during the call. A routine using SEI still needs a safe NMI arrangement. Nominal bounds exclude asynchronous interrupts, DMC steals and changes to mapper state outside the program. Caller analysis discards condition flags across every call. It retains A, X or Y facts only if the complete sequence, every callee and every branch path leave that register untouched. A bank call always invalidates A. Hardware-sensitive instructions invalidate all three. Every visited caller instruction counts toward the work limit, including the generated sequence. Packed routine analysis has a separate 4,194,304-position link limit and the same 1,048,576 per routine. A bound too large for 32 bits fails validation.

| Mesen 2.1.1 NTSC fixture | Generated instructions including JSR | Routine through RTS | Complete call |
|---|---:|---:|---:|
| MMC1 mode 3 | 80 | 30–32 | 110–112 |
| UxROM | 32 | 30–32 | 62–64 |
| MMC3 mode 0, R6 | 38 | 30–32 | 68–70 |
| MMC3 mode 0, R7, inverted CHR | 38 | 30–32 | 68–70 |

### Nested fixed routines

Relay gives a complete MMC3 example. A symbolic `JSR frame` reaches a `.pack fixed` entry. Its `JSR batch` reaches another fixed routine, which calls a switched leaf. The linker calculates the callees first, once per physical bank and address. It then composes their costs through the caller's own branches and loops. An inner `.budget` checks its own interval independently. Numeric JSRs lack provenance. Branches or jumps escaping a callee, recursive call cycles, non-entry targets, traps, stack mutation and indirect stores block this proof. Ordinary fixed sections outside these call chains keep their usual assembly semantics.

Each fixed callee must end in RTS. Direct control edges stay inside its own code. In addition to the ordinary RAM writes allowed for switched leaves, fixed routines can write directly to $2000–$4014 or $4016–$4017. Indexed writes must stay inside one permitted interval for every index. The linker excludes $4015 because it may start DMC playback. These restrictions protect the return address and mapper. They do not establish that game-specific I/O sequencing is safe.

Each fixed JSR requires two stack bytes plus peak nested use. Each generated bank call requires three. The linker rejects chains that need more than the full 256-byte hardware stack. The caller must ensure that the reported space is actually unused at each site, allowing for its own stack contents, RAM aliases, and interrupt frames. A proof reaching 256 assumes the entire stack is available. The separate analysis work limit for packed routines is shared by fixed routines and switched leaves.

## Relocatable objects

`assemble(name, source, &cfg)` produces a versioned Serde object containing source locations, postfix relocations, policy provenance and included bytes. An equate such as `alias = worker + 1` retains the physical address space and bank of `worker` through alias chains. Subtracting addresses from the same bank yields a scalar. Direct control transfers to CHR or to mixed-bank expressions are rejected. An explicit numeric target carries no bank provenance and relies on the final executable map.

`Object::imports`, `exports` and `relocation_count` expose dependencies without cloning a complete relocation list. Use `Object::validate()` or `checked_relocations()` to obtain structural diagnostics before inspecting serialized objects. The convenience method `relocations()` returns an empty vector on structural failure. `Object::map_locations` maps generated positions to source positions before serialization. Returning `None` preserves an existing position.

`Object::source_crc32` records a checksum of the UTF-8 bytes for a native entry and each active source include, keyed by the exact source file name. Each value is an eight-digit lowercase CRC32 including any BOM and original line endings. Binary assets are dependencies only. Generated entry text is excluded so the frontend can record the original AXIOM revision. Old version 1 objects without the field load an empty map. Use this information to detect stale local source. Paths in externally supplied objects and hashes are untrusted.

`Library::new(objects)` creates a static library. `link_with_libraries(&roots,&libraries,&cfg)` takes the transitive closure of live references in deterministic order. `link_with_selection` also returns zero-based `(library, member)` pairs in extraction order. The first library match wins. Duplicate symbols in selected members fail at link. Selected members retain ordinary sections and explicit RAM reservations. Only blocks marked `discard` are eligible for removal. Object-level imports and exports describe all candidates before this step.

Each object starts on the current CODE cursor even if the preceding object ended in CHR, RAM or VECTORS. Macro names generated by `%%` are private to that object. The prefix `__macro` followed by a decimal number and underscore is reserved.

### Explaining library and packing decisions

```powershell
forge link boot.fobj --library render.flib --report --json -o game.nes
```

`link_with_audit(&roots, &libraries, &cfg)` returns the same linked image as `link_with_selection` and a serializable `LinkAudit`. In CLI output, read `link.selected` for the zero-based extraction pairs in order. `link.roots` names the inputs. Unit numbers start at zero for those inputs and continue with extracted members in extraction order.

`link.members` follows input library and member order. An unused member has a null unit and trigger. An extracted member names the first trigger, including the requesting unit, source file, line, column, symbol and reference kind. The resolver processes units in input order, queues each unit's distinct live symbols in lexicographic order and follows new requests in queue order. Each trigger describes one causal edge. A symbol may have additional callers.

`link.sections` covers every `.pack` inside the linked units, including discarded blocks. A reason of `required` means the block was unconditional. `reference` identifies a live use. `vector_root` records a conventional interrupt or reset name. `unreachable` means no live reference reached an optional block. Kept sections show the final size after branch and zero-page relaxation, start address and physical bank. RAM has no bank. CHR addresses are bank-relative. Unplaced sections have null placement fields because they never underwent relaxation. Unselected archive members contribute no sections. Compare `--memory-map` for the full set of ordinary and automatic allocations.

`link.budgets` lists verified native cycle contracts in retained code. Each entry records the unit, opening directive location, physical bank, CPU address interval with exclusive end, instruction count, requested limit, cycle bounds and number of instruction positions visited during analysis. Repeated positions count again. A contract with no instructions has no bank or addresses. The field is absent if the link retains no native cycle contracts. Threshold failures stop the link.

For regions containing generated bank calls, `farcalls` lists the sites in caller order. `from` is the start of the generated sequence. `target_bank` and `target` identify the physical bank and CPU entry. `gate_cycles` includes the JSR. `callee` gives the leaf bounds through its RTS. `bounds` is their combined per-invocation interval. Instruction and analysis position counts describe only the caller region.

For direct JSR sites, `calls` records the same addresses, callee and total interval, and `stack_bytes` includes the two-byte return address plus nested use. `link.routines` contains each checked fixed routine once in callee-first order, including any `calls` and `farcalls`. Its `extra_stack_bytes` excludes its own incoming return address. Empty collections are omitted. Unreachable call sites may appear in this structural report. The path analysis charges only calls reached from the region entry.

## Verification boundaries

Executable links reject statically resolved control transfers into $2000–$5FFF and into $6000–$7FFF on boards with no declared cartridge RAM. The linker uses object-level packing annotations to check access to automatically assigned switchable code. Those annotations and the dependency graph are unavailable in a raw ROM. Recheck the original link when auditing those guarantees.

For BRK, the verifier checks the potential RTI continuation at PC + 2. One skipped signature byte may contain any value. A program using BRK as a terminal trap still needs an instruction at the continuation in executable output. A final JMP to a reset or recovery routine is sufficient. Inferred vector symbols, `.vectors` and aligned `.word` entries in the physical vector table retain their target bank checks. Manually split vector bytes carry only a numeric address once linked.

The linker checks which writes can replace the executing bank. For example, `STA $7F00,X` can reach $7FFF at most. On [MMC3](https://www.nesdev.org/wiki/MMC3), an even bank-select write leaves the $A000 slot unchanged. A mode swap from a non-fixed R6 bank can expose only that bank or the second-last bank in the same slot. A `.budget` rejects a possible remapping of its own remaining instructions. For standalone `analyze_cycles`, the caller must guarantee a stable mapping.

`link_executable(&objects,&cfg)` and `Image::verify` validate the cartridge header, physical listing offsets, byte coverage, fill, vector tables, instruction widths and opcode policy. Code may contain any operand values. Data may contain arbitrary byte values. Direct branches, calls, jumps and fallthroughs into PRG must reach instruction starts. The verifier also checks indirect jumps through immutable PRG pointers with a known bank, using the NMOS page wrap. Symbolic branches and calls cannot target another physical bank in the same CPU slot. Use `.farcall` from a fixed bank for a switched target.

`link` and the library APIs also support isolated instruction fragments. With neither `reset` nor a vector table, such fragments may refer to unwritten locations. They still cannot jump into declared data or operands. Always call `Image::verify` on a fragment or library link before writing a runnable cartridge.

### Checking a known bank after a write

The [mapped transfer pass](src/verify/selected.rs) starts at verified code offsets, decodes operands again from physical ROM and uses known register bits to follow mapper writes. A resolved transfer must land on an instruction in **the selected physical bank**. Code at the same CPU address in another bank cannot substitute. E3111 reports the bank, source and address. For example, a write to the mirrored MMC3 ports below selects R6 bank 1 in PRG mode 0. The call fails if the first byte of bank 1 is data.

```asm
.bank 1,$8000
.byte $60
.bank 2,$8000
rts
.bank 7,$e000
reset:
    lda #6
    sta $9ffe
    lda #1
    sta $9fff
    jsr $8000
    rts
```

* On a 64 KiB MMC3 cartridge this example needs `lda #2` to call the code in bank 2. The checker follows R6, R7 and swaps of R6 with the penultimate bank. The graphics inversion bit can remain unknown. It tracks selectors written from $E000–$FFFF.
* On [standard MMC1](https://www.nesdev.org/wiki/INES_Mapper_001), a known bit-7 write clears the serial latch and fixes the last bank at $C000. Five subsequent low bits arrive least significant first. The fifth address selects the destination register. The pass checks all four PRG modes up to 256 KiB, including a control change that replaces the executing 16 KiB slot. Before synchronization it assumes no serial position. Adjacent read-modify-write cycles contribute only the original data bit. A bit-7 reset on the second write still takes effect. See the [hardware discussion](https://forums.nesdev.org/viewtopic.php?start=15&t=25223), [Mesen implementation](https://github.com/SourMesen/Mesen2/blob/master/Core/NES/Mappers/Nintendo/MMC1.h). Board variants with a CHR-controlled outer PRG bit and mapper-dependent PRG RAM enable are outside this transfer proof.
* On UxROM it follows mapping changes executed in $C000–$FFFF. On AxROM each 32 KiB bank is checked separately, including the immediate fetch after a store replaces the bank containing that store. A switch ends the source path. Further code in the destination starts with unknown registers.
* With submapper 2 the ROM byte visible during the write masks the CPU value. INC and other read-modify-write instructions first latch the old value. The final write sees the resulting mapping. With unspecified wiring a selection requires agreement between direct and AND wiring.
* Calls and backward branches discard register and mapper facts on continuation. Forward branches and jumps within the scanned window carry facts across data gaps. At joins, only common facts survive. The pass checks both branch edges structurally, without predicting flags or pruning unreachable code. Resolved PRG pointers use the NMOS page wrap. A link also checks the intended bank of symbolic absolute reads, direct transfers and ROM jump pointers where known. An indexed read qualifies if the index is known or the entire 256-byte range fits one window. A raw image cannot reconstruct such source intent.

When mapping remains unresolved, at least one possible bank must have an instruction at the destination. Passing this check does not establish which bank will execute. Return addresses, RAM code, mutable indirect vectors, writes through unresolved pointers and mapper register races require execution tests.

An object records whether instructions were explicit. As with symbol and source metadata, this declaration cannot authenticate its author. Keep the input objects or original source for audits. `Image::compatibility_report` separates automatic and explicit encodings. Linear `decode` and `disassemble` require the caller to select code ranges.

## Reassembling a linked cartridge

```powershell
forge build examples/mmc3-two-windows/main.ax -o game.nes
forge disasm game.nes --native -o game.asm
forge build game.asm -o rebuilt.nes
```

`Image::native_source(&cfg)` first checks the linked executable. It sorts the listing by physical offset and emits a complete standalone native assembly file. The listing preserves bank windows, exact instruction encodings, local opcode scopes, vector bytes, data, CHR and occupied RAM ranges. Adjacent RAM reservations coalesce into a single interval. Long constant runs use `.res` and other data uses `.hex`. The exporter assembles and verifies the text before returning it. It compares all ROM bytes, occupied physical ranges, CPU addresses, instruction boundaries and RAM ranges. No original include files are needed for the exported text.

`native_config(&source)` reads a first-line `; forge-native-v1` comment followed by a complete JSON `Config`. An ordinary source file yields `None`. Invalid or incomplete metadata fails with E3114. The comment describes the original target. It cannot authorize a JAM or sensitive instruction. Use the appropriate policy and acknowledgements when rebuilding a native file containing those instructions. The library's `assemble` uses the configuration supplied by its caller.

`native_from_debug(&rom, &cfg, &debug)` requires a v1 debug sidecar with complete physical memory ranges and instruction records. The CLI also requires the matching build report. The library checks the ROM header and CRC32, decodes each listed instruction, reconstructs the physical segments and compares the resulting full memory map before calling the same export path. Nine-field instruction rows carry explicit provenance and local policy. Seven-field legacy rows without provenance receive automatic-instruction checks, so they cannot authorize a manual undocumented encoding. Rebuild source when an older file lacks physical memory ranges. A CRC checks for accidental mixups. For an audit, retain the trusted original source or objects, since a sidecar can be deliberately rewritten.

This is a flattened assembly representation. Instructions in the new file are explicit. Macro bodies, original labels, source locations, optimization intent, RAM ownership, mapper proof annotations and cycle contracts cannot be inferred from the linked bytes. Position-dependent operands remain absolute. Editing code lengths requires updating addresses. Raw ROMs without suitable metadata can still be inspected with range disassembly. The exporter declines an image that would exceed the ordinary assembly limits.

## Memory accounting and bank changes

Call `Object::reserve_ram(name, address, bytes)` to declare absolute storage and `reserve_shared_ram` for a shared ABI block. These declarations leave segment cursors, symbol definitions and ROM contents unchanged. The linker combines a shared name only when every declaration uses exactly the same interval. Any other overlap, including a native reservation, fails with E3112. Only selected library members consume space. Use `Object::allocations()` to inspect declarations. It returns an empty slice for older version 1 objects without the optional field. Native RAM reservations resolve separately at placement time.

After linking, `Image::memory_summary(&cfg)` reports capacity, used, free, shared and alignment bytes, the busiest bank's used count and the largest contiguous gap wholly inside one bank. Its occupancy bitsets use one bit per physical byte and it omits segment vectors. `Image::memory_map(&cfg)` adds sorted per-bank segments and gaps. Segment ends are exclusive. The report tracks physical space even if a bank appears in multiple CPU windows or chunks arrive out of address order.

| Region | Coordinate system | What counts |
|---|---|---|
| zp | CPU $0000–$00FF | Fixed, shared, native reservations and alignment |
| ram | CPU $0200–$07FF | Same, excluding the stack page |
| sram | CPU $6000–$7FFF | Available on MMC1, MMC3 or a board configured for battery RAM |
| prg | Offset within each physical bank | Executable code, data, vectors, bootstrap, trampolines, conflict bytes, alignment and explicit fill |
| chr | Offset within each physical CHR ROM bank | Data, alignment and explicit fill, split at bank boundaries |

ROM banks carry the first file offset. PRG segments also carry their initial CPU address. Moving the origin alone leaves a free gap. An explicit reservation occupies bytes even if its fill matches the surrounding ROM. The report excludes the cartridge header, uninitialized CHR RAM, stack use, aliases declared only as numeric constants and direct writes with no corresponding allocation. Unused bytes can still be inaccessible under the current mapper state. Call `Image::verify` for a separate executable and byte audit.

After verification, `Image::may_remap(line)` uses the same write-address analysis as native cycle budgets to check whether the instruction can change its own executing PRG slot. `may_remap_indexed(line, Some(value))` accepts a proven pre-instruction index byte. The native checker also tracks known index bits. An indirect or unstable store stays conservative. On MMC3, a write confined to an even bank-select register can swap $8000 and $C000 without disturbing $A000. A negative result concerns that slot only. It does not prove the state of other banks or the absence of visible I/O.

## Input limits and validation

Includes must be relative regular files under the entry source directory. A source in `src` under a `Forge.toml` project may reach siblings within that project. Directives reject device names, absolute paths, stream syntax and escapes through `..` or resolved symlinks. Filesystem checks assume a stable local tree with no concurrent path replacement. Treat the source directory and serialized provenance as trusted inputs when granting filesystem access.

`overlay_path(entry, current, raw)` allows one absent AXIOM filename under a checked existing directory for an editor buffer. A new file must have an `.ax` extension. Missing intermediate components, parent traversal, trailing dots or spaces, and dangling links cannot create a virtual file. The caller must supply its contents. The ordinary `include_path` API and native includes still require an existing regular file.

`dependency_path(entry, logical, overlay)` rechecks a recorded include before a cache hit. Pass the original logical path as stored in `Object.dependencies` and set `overlay` only if the editor supplied that document. The result identifies a regular file by canonical path or an unsaved buffer by canonical parent and filename. Each path component must remain inside the project, even when two junctions lead out and back to the original file. Compare both the target and its bytes before reuse. Embedded standard modules, manifests and explicit profiles have separate loading rules. In `forge serve` the snapshot has a 48 MiB aggregate file limit. A failed snapshot leaves the completed build available and forces a new build on the next query.

The assembler limits combined source, expansion and full binary reads to 16 MiB, even when only a slice of a binary is emitted. It allows 4,096 includes, nesting depth 32, 300,000 lines, 65,536 bytes per line and 255 bytes per identifier. An expression has at most 1,024 postfix tokens and depth 64. A link accepts 4,096 objects, 300,000 nodes and a deterministic 128 MiB accounting budget for expanded structures, source names and relocations. These are work bounds. Peak process memory depends on allocation and input format. Callers must also cap the serialized byte stream before decoding JSON.

The layout follows the [iNES](https://www.nesdev.org/wiki/INES) and [NES 2.0](https://www.nesdev.org/wiki/NES_2.0) specifications and the documented [MMC1](https://www.nesdev.org/wiki/INES_Mapper_001), [MMC3](https://www.nesdev.org/wiki/MMC3) and [AxROM](https://www.nesdev.org/wiki/AxROM) mappings.
