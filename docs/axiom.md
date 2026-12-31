# AXIOM 0.1 language reference

AXIOM describes statically placed data, routines and observable effects on the NES. A unit is UTF-8. Declaration and statement order are significant. One unit can combine AXIOM, native code and binary assets. Run `forge check program.ax --ir` to inspect the typed AXIR after lowering and optimization. `forge compile program.ax --assembly` prints the emitted 6502 instructions.

```ax
target nes { mapper = nrom region = ntsc prg = 32KiB chr = 8KiB }
zp input: u8 = 1
@range(0,15) zp part: u8 = 0
@page @align(256) ram pixels: [u8; 256]
@cycles(max=32) @clobber(a,flags)
fn select() {
    part = ((input & 63) & 15) ^ 2 ^ 2
}
@reset fn boot() {
    select()
    pixels[input] = input
    loop {}
}
```

## Grammar

In the EBNF below, braces denote repetition, brackets denote an optional group, strings in quotes are literal terminals and a vertical bar separates alternatives. Operators bind according to the precedence table below. Put each source include on a line of its own. Include expansion precedes lexing. Other whitespace separates tokens. A semicolon may terminate a declaration or statement. A bodyless native declaration requires its semicolon. Use `return;` when a void return precedes another statement.

```ebnf
file      = { include | { attr } declaration [ ";" ] } ;
include   = "include" path [ ";" ] ;
attr      = "@" id [ "(" attrTokens ")" ] ;
declaration = target | enum | layout | object | function | native
            | graphics | "assert" expr | assembly ;
graphics  = "chr" "(" uint "," uint ")" "=" "incbin" "(" path ")" ;
target    = "target" "nes" "{" { id "=" setting [ ";" ] } "}" ;
enum      = ( "enum" | "bits" ) id "{" variant { "," variant } [ "," ] "}" ;
variant   = id [ "=" uint ] ;
layout    = "packed" id "{" field { "," field } [ "," ] "}" ;
field     = id ":" scalar ;
scalar    = "bool" | "u8" | "i8" | "u16" | "i16" | "q4" | "q8"
          | "ptr8" | enumName ;
object    = region id ":" type [ "=" initial ] ;
region    = "const" | "zp" | "ram" | "reg" | "rom" | "sram" ;
type      = scalar | layoutName | "[" ( scalar | layoutName ) ";" uint "]" ;
initial   = expr | "[" [ expr { "," expr } [ "," ] ] "]"
          | "incbin" "(" path ")" | "table" "(" id "," expr ")" ;
signature = id "(" [ field { "," field } [ "," ] ] ")" [ "->" scalar ] ;
function  = "fn" signature block ;
native    = "native" "fn" signature ";" ;
block     = "{" { statement [ ";" ] } "}" ;
statement = local | place assignment expr | invocation | if | match | "while" expr block
          | "loop" block | "repeat" uint [ "as" id ] block | "break" | "continue"
          | "return" [ expr ] | "assert" expr | "label" id | assembly ;
local     = "local" [ "zp" | "ram" | "reg" "(" ( "a" | "x" | "y" ) ")" ] id ":" scalar "=" expr ;
if        = [ "@" "rare" ] "if" expr block [ "else" ( block | if ) ] ;
match     = "match" expr "{" { "case" expr block } "else" block "}" ;
assembly  = "asm" "{" nativeSource "}" ;
place     = id [ "[" expr [ "," expr ] "]" ] ;
assignment = "=" | "+%=" | "-%=" | "+|=" | "-|=" | "+?=" | "-?="
           | "*%=" | "*|=" | "*?=" | "/=" | "%="
           | "&=" | "|=" | "^=" | "<<=" | ">>=" ;
invocation = id "(" [ expr { "," expr } [ "," ] ] ")" ;
expr      = prefix { binary prefix } ;
prefix    = ( "!" | "~" | "-" ) prefix | "(" expr ")" | uint | place | invocation ;
```

Identifiers start with an ASCII letter or underscore and continue with letters, digits, underscores or dots. Dotted names denote layout fields, enumerators or related names. Names are case-sensitive. Double-underscore prefixes belong to the compiler. Choose names distinct from built-ins, keywords and native instruction mnemonics. Use decimal, `$AB`, `0xAB` or `0b1010` integer literals. Underscores in numeric tokens are ignored. Paths use double quotes with no escape expansion. `//` comments run to end of line. `/* ... */` comments do not nest. Native assembly has its own semicolon comments. A closing brace inside a native semicolon comment cannot close the block.

Settings are single tokens. Attribute arguments are concatenated tokens without nested parentheses. A token that can start a statement also ends the preceding expression if it cannot continue it. Operators at each level are left-associative. From weakest to strongest the binary levels are

```text
||
&&
== !=
< <= > >=
|
^
&
<< >>
+ - +% -% +| -| +? -?
* / % *% *| *?
```

Parenthesize mixed operators in generated sources. The lexer recognizes compound operators before individual symbols. The parser limits nested blocks and expression depth to 64. Include expansion has a depth limit of 32, at most 1,024 input visits, 8 MiB cumulative input and 4 MiB expanded source. Paths resolve under the entry folder, or its project root for a `src` entry under `Forge.toml`. `std/nes.ax`, `std/vram.ax`, `std/vram_burst.ax` and `std/mmc3.ax` refer to embedded sources. Query them with `forge doc std/nes.ax`. The executable reads the entire compilation unit locally.

## Types and expressions

| Type | Stored representation |
|---|---|
| `bool` | One byte. `false` is zero and `true` is one. |
| `u8`, `u16` | Unsigned binary. Two-byte storage is little endian. |
| `i8`, `i16` | Two's complement signed binary. |
| `q4`, `q8` | Unsigned 4.4 and 8.8 fixed point. `q4(1,8)` and `q8(1,128)` each encode 1.5. |
| `ptr8` | Two-byte CPU address of byte storage. The pointer itself resides in zero page. |
| `enum Kind { off, on = 4 }` | Distinct one-byte type. Refer to `Kind.off` and `Kind.on`. |
| `bits Buttons { a, right = 7 }` | Unsigned byte masks `Buttons.a` = 1 and `Buttons.right` = 128. |

Unassigned bit positions and enum values start at zero or follow the preceding value. Repeated names or values fail. Bit positions range from zero to seven. Value 255 is the maximum discriminant. Comparisons and assignment require the same type on both sides. Untyped positive literals default to u8 or u16 when no type is inferred. Unary minus accepts a signed literal. Use `0 -% x` to negate a variable. `u8`, `i8`, `u16`, `i16` and `ptr8` conversions take the low destination bits after extending by the source signedness. `hi(x)` extracts bits 8 through 15, or zero for a byte. Explicit casts from fixed point work on the encoded bits. The fixed-point constructors require constant components. Addition and subtraction work at the stored scale. For fixed-point scale S of 16 or 256, a product encodes floor(left × right / S), a quotient encodes floor(left × S / right) and a remainder is left modulo right on the stored unsigned integers. Rescaling precedes the destination overflow policy. These rules also apply at compile time.

* `+%`, `-%` and `*%` wrap to the destination width. `+|`, `-|` and `*|` clamp at the signed or unsigned endpoints. `+?`, `-?` and `*?` fail compilation on constant overflow and trap on run-time overflow. Plain `+`, `-` and `*` require compile-time constants and a representable result. Dynamic multiply, divide and remainder accept all four integer types and both unsigned fixed-point types. Division truncates toward zero and a nonzero signed remainder has the dividend's sign. Zero divisors and unrepresentable quotients trap at run time or fail during constant evaluation. Signed minimum modulo negative one gives zero. Arithmetic traps run even when optional assertions are off. The trap disables maskable interrupts and parks at `__ax_fault`. For byte division, size-oriented and direct code may use repeated subtraction. Other variable-divisor builds use a restoring division loop.
* Shifts require a constant unsigned byte strictly below the bit width. Left shifts discard excess bits. Right shift propagates the sign bit on signed integers. Complement is `~`. Equality works on matching scalars. Ordered comparisons require numeric values. Booleans use `!`, `&&` and `||`. Logical operators short circuit. Other operands and function arguments evaluate left to right. Storage subscripts evaluate before the right side of a store.
* Constants must be declared before use by other initializers. Arrays use exactly their declared number of elements. `len(table)` is a u16 element count. `addr(table)` returns a pointer. `bankof(table)` is a u8 physical PRG bank. Explicit `@at` ROM addresses fold at compile time. Other ROM addresses resolve at link time. `rom tiles: [u8; 32] = incbin("tiles.chr")` verifies the binary length at link time. Raw assets and native assembly includes resolve from the generated assembly entry path.
* `chr(0, 0) = incbin("tiles.chr")` puts binary graphics directly in CHR ROM. Coordinates are a physical mapper bank number and a byte offset within that bank. The file may extend into successive banks. See `forge doc mappers` for the bank units. The placement gives no CPU address. The compiler rejects CHR RAM, duplicate start coordinates and out-of-range starts. Assembly and linking check the file, final extents and overlaps. Paths use the same root as ROM arrays.
* For a `rom` or `const` array of one through 256 elements, `table(index, expression)` initializes each entry at compile time. The fresh name has type `u8` and takes values from zero through length minus one. The expression must evaluate to the declared element type at each position. It can read an earlier `const` array at a known index. It cannot read a hardware port. Each diagnostic identifies the failing entry. Compilation permits 1,048,576 expression nodes across computed tables. See [the nametable projection](../examples/constraints/table.ax).
* A byte array or pointer index is u8. Dynamic addressing requires at most 256 bytes at the chosen stride. For larger tables use a two-part subscript or a pointer. Constant out-of-bounds indexes fail compilation. `--checks` traps dynamic array violations. Without checks, callers must keep each access within its allocation. There is no general bounds check for pointers. `ptr8(lo,hi)` combines two bytes. `p +% u16(offset)` performs 16-bit wrapping byte arithmetic. Indexed accesses through p use hardware (zp),Y addressing. `unpack(p,index,x,y,z)` evaluates the initial byte offset once and performs successive reads and scalar u8 stores in order. The hardware Y offset wraps modulo 256. The base pointer is read on every access.
* In an optimized, fully typed leaf routine, `if id >= 17 { return false }` can prove that following reads from 17-element ROM tables need no additional bounds trap for that `u8` argument. The compiler keeps the original guard and all table reads. It rejects this proof for a mutable argument, unsafe aliases, opaque effects, unknown interrupt ownership or a test in a sibling branch. Dynamic RAM stores keep their own checks.
* Use `world[u16(column) << 6, row]` to address one byte in a large array when the column is known at compile time. The first argument is a constant u16 element position. The second is a u8 offset in elements. The window length is the smaller of the remaining array length and `floor(256 / element_stride)`. An invalid constant base or offset is an error. A checked dynamic access must fit the window, even if the array continues past it. An unchecked access requires the same guarantee from the caller. Use `row & 63` to constrain a row to the first 64 positions of a larger window. The CPU operand contains the base address plus the first position times the stride. No runtime pointer, extra allocation or bank change is made. Indexed reads and writes still have the hardware page and dummy access behavior. Pointers lack a bound and cannot use this form. See [the column-major demo](../examples/constraints/window.ax).
* `packed Actor { x:u8, age:u16 }` has no padding. `ram hero:Actor` exposes `hero.x` and `hero.age`. `ram actors:[Actor;16]` places adjacent three-byte records. `@columns ram actors:[Actor;16]` places 16 x bytes followed by 16 age words. Access either layout as `actors.x[i]` or `actors.age[i]`. The chosen stride appears in AXIR. Mutable packed records take no aggregate initializer. Pointer fields and nested records are unsupported.

## Memory and execution

The default target is horizontal NTSC NROM with 32 KiB PRG, 8 KiB CHR and stable opcodes. Settings are `mapper`, `submapper`, `region`, `mirroring`, `prg`, `chr`, `battery`, `nes2` and `opcodes`. PRG and CHR sizes use integer KiB with optional KiB suffix. CHR size zero selects CHR RAM on supporting boards. `forge doc mappers` reports board sizes. Region options are ntsc, pal and dendy. Set NES 2.0 when a profile needs its additional fields. A custom native reset can specify `@vectors(nmi,reset,irq)` on the target. In this case, native code initializes memory and AXIOM storage initializers are disallowed.

Use `target_mapper()`, `target_prg_kib()` and `target_chr_kib()` as compile-time unsigned 16-bit values. The first is the numeric mapper ID and the other two are ROM sizes in KiB. A zero CHR result denotes CHR RAM. These functions take no arguments. For example, `assert target_mapper() == 4` and `assert target_chr_kib() == 0` reject incompatible cartridges before graphics upload code is emitted.

The bounded MMC5 profile requires `mapper = mmc5`, `nes2 = true` and independent 128, 256 or 512 KiB PRG and CHR ROM selections. It models submapper zero without battery, cartridge RAM or four-screen memory. Start in the final bank at $E000. Explicitly establish mode 3, the $C000 mapping to the preceding bank, the desired two PRG windows and CHR slots before reading assets. Use `forge new wide --mapper mmc5` for a complete working setup. This target requires an MMC5 board. See `forge doc cartridges` for mapper 4 alternatives.

The [SL-5020B](https://www.nesdev.org/wiki/INES_Mapper_012) profile requires `mapper = sl5020b`, `nes2 = true`, `submapper = 0` and 512 KiB of both PRG ROM and CHR ROM. Place reset in the final bank and initialize the mapper before reading banked data. Use `std/mmc3.ax` with `mmc3_init(64,256)` for the inner bank registers and `std/sl5020b.ax` for `sl5020b_select(low,high)`. The two Booleans select upper CHR halves for the low and high PPU pattern tables. The profile rejects SRAM, battery and four-screen memory. See `forge doc stdlib`.

The VRC4a profile requires `mapper = vrc4a`, `nes2 = true` and `submapper = 1`. Choose power-of-two sizes from 32 to 256 KiB for PRG and 8 to 512 KiB for CHR ROM. The profile has no external RAM. Use `include "std/vrc4a.ax"`, call `vrc4a_init()` while blanked and execute from $E000 until the normal bank mode is established. The last two 8 KiB banks then occupy $C000 and $E000. See `forge doc stdlib` for the two switchable window shadows.

| Storage | Location and behavior |
|---|---|
| `zp` | $0000–$00DF. Declared zero-page variables and static arguments. |
| compiler scratch | $00E0–$00EF foreground, $00F0–$00F7 NMI, $00F8–$00FF IRQ. Reserve these even in custom runtimes. |
| hardware stack | $0100–$01FF, descending. JSR pushes two bytes, interrupt entry pushes three. |
| `ram` | $0200–$07FF. The OAM shadow is explicit. Reserve it with `@at($0200) @page ram oam:[u8;256]` when needed. |
| `sram` | $6000–$7FFF on boards with PRG RAM. Omit initializers for data that must survive reset. |
| `reg` | A CPU-visible address at $2000 or above. A separately reserved portion of page one is allowed with a native reset. Every read and write is observable. |
| `const` | Scalar immediate or read-only PRG array. |
| `rom` | Addressable read-only PRG scalar or array in a physical bank. |

Reserve fixed RAM first, then use first fit in declaration order. `@at(address)` fixes the base. `@align(n)` requires a power of two. `@page` forbids a straddling allocation. `@bank(n)` selects a physical PRG bank. MMC3 normally uses the last fixed bank at $E000, the preceding bank at $C000 and a switchable bank at $8000. Use `@at($A000)` to select the other switchable slot. A physical bank has one consistent switchable window within the AXIOM unit. An ordinary access never performs a hidden bank change. Keep the bank mapped through every access. `@bank(2) @switch(active_bank)` on a void function requests an explicit mapper call and restoration through a u8 zero-page shadow. See `forge doc asm` for the MMC1, UxROM, MMC3 and VRC4a preconditions. Code and data in assembly must reserve shared RAM explicitly in AXIOM. A register's address does not reserve a separate allocation.

`@reset` emits SEI, CLD, LDX #$FF, TXS and explicit RAM initializers, then the source body. A returned reset routine parks in a self jump. No implicit PPU warmup or blanket RAM clear occurs. Storage without an initializer has unspecified contents until set. `@nmi` and `@irq` preserve A, X and Y, and restore the interrupted status with RTI. On a standard reset, missing interrupt entries target a shared RTI. Interrupt routines and reset take no parameters or return values. Multi-byte operations are interruptible. `@mask_irq` uses PHP, SEI and PLP on a normal function. This leaves NMI enabled. Hardware timing at instruction boundaries and pending interrupts still matter.

`@bank(0) @slide($90f6,$9100)` gives the linker a bounded choice for the start of a routine. Supply two unsigned address literals in increasing order. The inclusive interval must contain 2–256 addresses in one PRG bank window. Omit `@at` and `@align` on that routine. With no placement search the first address is used. With `--placement-search N` a trial can move the cursor for subsequent code until the next explicit origin. Review the selected start in `link.placement.slides`. Checked contracts, branch timings and the selected interrupt vectors are recomputed for each candidate. Reserve a fixed address for externally known entry points and audit address constants in data, runtime jump tables and opaque assembly.

`if` and `while` require bool. `loop` has no condition. `break` and `continue` target the innermost dynamic loop. `repeat 8 { ... }` expands a nonempty body 1–256 times at compile time. `repeat 18 as slot { tiles[slot] = slot << 1 }` binds a fresh read-only byte to each zero-based iteration number. The name has no runtime storage. Nested expansions may use different names. A failing iteration includes its number in the diagnostic. Expansion is limited to 65,536 statements per unit. `match` evaluates a byte selector once, compares distinct, same-typed constant cases and runs the first matching block or the required else block. There is no fallthrough. Top-level `assert` is a compile-time assertion. Within functions, `assert` is executed only with `--checks`. Never put necessary effects inside optional assertions. Trap code masks IRQ and spins at `__ax_fault`. NMI can still run.

## Interrupt and transfer code

On Dendy targets, an optimized empty `while (status & $80) == 0 {}` loop over a direct `u8` PPUSTATUS register or its mirror emits LDA, AND and BEQ. Each iteration reads the port once. The taken path costs nine cycles or ten with a page crossing. Neither period divides a 35,464-cycle Dendy frame. A poll exactly at VBlank onset can still miss that edge. The next frame reaches a different point in the loop. The specialization leaves other targets, `@opt(exact)` and effective `-O0` routines unchanged. Use `forge lint` on the final layout for W1027. This operation waits only for a set flag. A cold start must also discard stale status and wait for the PPU to finish warming up.

A custom `@vectors(frame,start,irq_entry)` on the target names exactly three labels in NMI, reset and IRQ order. Define `start` in native assembly. A parameterless AXIOM `@nmi fn frame()` or `@irq fn irq_entry()` can own the corresponding slot. Native reset must establish the stack pointer and initialize storage before enabling interrupts. Use `reg` for volatile addresses, `@view` for part of a declared allocation and `@at` for a physical allocation.

```text
@at($20) zp driver: [u8;16]
@view(driver,2) zp ready: u8
@view(driver,3) zp script: ptr8
@access(write) reg data_port: u8 = $2007
@at($0300) ram row: [u8;4]

@only(nmi) @static_return @stack(max=0) @preserve(x)
fn write_row() {
    local reg(y) first: u8 = row[0]
    broadcast(first, data_port, data_port)
    data_port = row[1]
    data_port = first
}

@nmi @opt(speed) fn frame() {
    @rare if ready != 0 {
        write_row()
        ready = 0
    }
}
```

A view's second operand is a literal byte offset into an earlier `zp` or `ram` array of `u8`. The view occupies the same bytes. It cannot itself own another view or have its own initializer or placement. Overlapping views are aliases. The compiler checks physical extents including overlaps in `@noalias` and disables whole-program RAM value propagation for this unit. Hardware register views and packed field rules remain separate.

The supplied audio driver uses low stack-page RAM. `@assume(stack_reserved) reg audio:[u8;64]=$0140` exposes it as volatile only with custom vectors. This is a programmer obligation. Verify SP initialization, every push, call, nested interrupt and native access independently. The warning W1025 survives objects and libraries. `--deny-assumptions` rejects it.

`broadcast(value, dest1, dest2, ...)` evaluates a `u8` once. It writes 2–256 direct global byte destinations in source order, including repeated addresses. Fixed array indices are allowed. No store or earlier read is inferred to be harmless. This is useful for the paired PPU and mapper writes where repeated stores carry meaning.

Use `local reg(a)`, `local reg(x)` or `local reg(y)` to bind a mutable byte to a physical register with no RAM slot. A transfer routine accepts no arguments or result. It can copy fixed bytes, assign literals, broadcast, compare a bound register with a literal unsigned byte and exit with `return;`. It supports all six unsigned comparisons. `repeat` may expand these operations. Every read from a hardware port is explicit. The register test never reads that port again.

A bound X or Y byte can step by one in place with `id +%= 1` or `id -%= 1`. The equivalent `id = id +% 1` and `id = id -% 1` have the same effect. Each step emits INX, DEX, INY or DEY. It takes two CPU cycles, wraps modulo 256, updates N and Z, leaves A and carry intact and performs no data read or write. This lets a run of consecutive tile numbers use a single source read per pair.

```text
@access(write) reg pixels: u8 = $2007
ram ids: [u8; 16]
@only(nmi) @preserve(a,x)
fn row() {
    local reg(y) id: u8 = 0
    repeat 16 as i {
        id = ids[i]
        pixels = id
        id +%= 1
        pixels = id
    }
}
```

This loop expands to 16 groups of LDY absolute, STY absolute, INY and STY absolute. The 32 writes cost 224 cycles excluding the initial immediate load, call and return. Choose tile pairs whose second number follows the first modulo 256.

```text
@access(read) reg input: u8 = $4016
@access(write) reg output: u8 = $2007
@only(nmi) @opt(speed) @preserve(x,y)
fn sample() {
    local reg(a) value: u8 = input
    @rare if value >= $80 { return; }
    output = value
}
```

A direct memory-to-memory copy and a literal store to memory use A. They displace a captured value. Reading that binding after a possible displacement gives E0241. Reload it first or use X or Y. An early return excludes that path from the join. Storing an already captured register and comparing it with an immediate leave A intact. The compiler checks all continuing paths, including both arms of a guard. E0234 covers incompatible or overlapping bindings. E0235 rejects register-to-register copies, dynamic indexing, indirect addressing, unsupported expressions, loops, calls and assembly in a transfer routine. No implicit spill or reread is permitted.

`--locals` reports register bindings separately with a null slot and address. A register assignment describes the value when loaded and used. At arbitrary instruction boundaries that register can already hold a later value. Separate compilation preserves these bindings and renumbers memory slots across selected objects.

`@static_return` specializes one emitted direct call site in the same PRG bank. Both functions use typed code. The callee is a leaf with no parameters or result. It cannot be a handler, a switched entry or a native API. Execution jumps to the callee and back to a fixed continuation. Never call this routine through a function pointer or an external assembly entry. The linker checks the direct jumps, addresses, banks and ordinary extra entries in the same bank. The helper's cycle bound includes the outgoing jump. The caller pays the entering jump and the helper bound. The convention saves two stack bytes per invocation. Break at `__call_NAME`, `__return_NAME` or `__resume_NAME` to observe it.

`@rare if cond { ... }` predicts that the true arm runs infrequently. Both arms retain their language semantics. `@opt(speed)` may move the true arm behind a nearby jump or return, preserving its instruction order and source locations. The compiler can ignore hints, including on raw code, repeated nesting and complex control flow. Feedback layout in the same routine yields to explicit moves. The cycle checker uses a topological ordering for acyclic paths and still rejects unbounded loops. A reordered interrupt can have code after RTI. In that case `__rti_NAME` locates the return opcode and `__end_NAME` remains the exclusive end of the whole body.

For a straight row of register guards the speed selector can group rare arms behind one or more jumps. It bounds the search at 128 guards. It considers arm order, short branch range and the three-cycle cost to skip each group. Estimated savings describe the path that takes no rare branches. A taken branch can cross a page. Check the final linked bound or measure that path separately.

By default the handler saves A, X and Y on the hardware stack. With `@opt(speed)` the selector can leave an untouched index register alone, or protect it only around calls that might change it. This requires a known instruction stream, a bounded set of direct calls and no potential stack-page sprite DMA. The same setting can reuse arithmetic flags for logical zero checks and keep a repeated immediate in a saved index register across guards, repairing the value on rare calls. A leading empty `case 0 {}` of a byte `match` allows immediate fallthrough on zero. The selector is sampled exactly once, including for a volatile register. These scheduling choices affect timing. Use cycle and resource constraints on the linked program for guarantees.

## Ordered byte stores

`pack(out, first, y, tile, attr, x)` writes four bytes starting at the byte index `first`. Use any number of sources from one through the array length. The destination is a contiguous `ram` array of 1 through 256 `u8` elements. The index is a `u8` expression evaluated once. Sources may use immediate bytes, scalar `u8` reads, `~`, `&`, `|`, `^`, constant shifts, wrapping addition and subtraction, and saturating addition and subtraction. Assign calls, indexed reads or potentially trapping operations to locals first. Each source is evaluated immediately before its store, from left to right, including repeated reads of volatile ports. The operation has no atomicity guarantee.

```text
@at($0200) ram oam: [u8;256]
zp slot: u8
zp tile: u8
fn cursor() {
    local x: u8 = 120
    pack(oam, slot, 95, tile, 0, x)
}
```

A constant span outside the buffer is a compile error. With `--checks`, an invalid dynamic span traps before the first payload read or write. Without bounds checks the caller ensures that the entire span fits. The backend issues absolute stores for a fixed base and otherwise uses absolute,Y stores with successive displacements. In the latter case the last memory operand can cross a page. Ordinary indexed stores take five cycles including their dummy read. Keep the buffer in RAM. When a static proof covers the whole span, the compiler can omit the runtime branch. For example, `(slot & $F0) | 8` in a 256-byte array always leaves at least eight bytes, including at index 248. The index expression and each volatile read still execute.

For interleaved fields use `pack_stride(oam, slot, 4, y, y, y +% 8, y +% 8)`. This writes the four sprite Y coordinates at offsets 0, 4, 8 and 12 relative to `slot`, preserving the intervening bytes. The distance is a compile-time `u8` from 1 through 255. The address span covers `1 + (count - 1) × distance` bytes. A distance of one has the same semantics as `pack`. The same ordering and range rules apply. Evaluate the offset once. Evaluate each payload immediately before its write, including repeated reads of the same register.

## Lexical locals

```ax
fn move_one() {
    local zp old_x: u8 = player_x
    local stepped: u8 = old_x +% speed
    if stepped > old_x {
        local ram delta: u8 = stepped -% old_x
        distance +%= delta
    }
    player_x = stepped
}
```

A mutable local requires a scalar type and initializer. Evaluation occurs each time execution reaches the declaration, before introducing the binding. Its name lasts until the enclosing block ends. It cannot shadow an existing name, escape through `addr`, or name an array. An expanded unit can contain up to 4,096 bindings. Explicit `zp` or `ram` placement is mandatory for the allocator when written. A pointer needs zero page. With no placement the allocator tries zero page in descending order of static reference counts, then ordinary RAM, respecting the byte limits.

Storage uses fixed slots. At optimized settings, equal-size values with disjoint lexical intervals in one routine can share a slot. Routines in the same execution context can share slots if neither can call the other. The allocator separates interrupt contexts and avoids sharing with exact or O0 functions. Native code, external entry points, pointers or register mappings with possible RAM aliases disable automatic sharing. Use `forge check main.ax --locals --json` to inspect binding lifetimes and allocation. The interval numbers refer to expanded statements, independent of optimizer changes to machine locations.

### Private storage across an opaque boundary

```ax
@only(foreground)
@assume(private_locals)
fn advance() {
    local zp next: u8 = column +% 1
    column = next
}
```

In a mixed native and AXIOM program this is an opt-in promise that the function’s locals are private, no untracked pointer or interrupt observes or mutates them, and no hidden entry or call can overlap their lifetimes. It permits an optimized function to reuse storage with other consenting functions or disjoint local intervals when the visible call graph permits. Declaring only one member of a pair is insufficient. The visible call graph, interrupt contexts, storage class and size checks still apply. `@opt(exact)` and `-O0` keep separate slots. Inline assembly in the annotated routine is rejected.

The compiler issues W1024 for this assumption even when no sharing occurs. Review `assumptions` in the build report or set `--deny-assumptions` to make any such promise an error. The promise never validates `@range`, removes volatile access or authorizes elimination of stores in opaque code. Use a closed program for automatic lifetime proofs.

## Register views and memory contracts

```ax
@access(read) reg status: u8 = $2002
@access(write) reg oam_page: u8 = $4014
zp published: u8
ram sampled: u8

@reads(status,published)
@writes(sampled,oam_page)
@noalias(published,sampled,status,oam_page)
fn take_frame() {
    sampled = status
    oam_page = published
}
```

Use `@access(read)`, `@access(write)` or `@access(rw)` on `reg`. The default is `rw`. The permission belongs to that named view. This lets one physical port have separate views for its read and write roles. Every typed use must agree with the declaration. A compound assignment needs both directions. A dynamic indexed store also needs both directions, because the CPU first reads a tentative address. A fixed in-bounds index can use a direct store.

On functions `@reads(...)` and `@writes(...)` specify independent allowlists of named global objects. An omitted list is unconstrained. An empty list, such as `@writes()`, permits none. Include each packed field by name. The proof includes calls, array indices, runtime checks even when disabled, and implicit global initializers at reset. It considers both branches before optimization. Conditional effects can therefore require permission even if a condition is always false. Stack, argument slots, locals, internal scratch, instruction fetches, DMA source accesses and device reactions to writes are outside the list. Reading `addr` requires no load of that object. An indirect dereference, native call, inline assembly, automatic bank switch or potentially crossing dynamic register access blocks certification. Each walk has 8,192 work units across routines, edges and effect entries. A compilation has 2,097,152 units for access proofs. Exceeding either budget fails closed.

`@noalias(a,b,...)` proves disjoint CPU addresses for 2–64 global regions, including each byte of interleaved or columnar fields. It accounts for PPU register mirrors and refuses pointer targets, ROM, cartridge-controlled decoding and ports beyond $4017. The proof applies to legal indices and to the named register locations. It does not imply device independence or atomicity. A DMA write can read a separate page. Review the physical bus trace for those interactions.

`forge check game.ax --effects --json` shows direct source effects before optimization. Add `--symbol take_frame` for a transitive summary. An empty `unresolved` array means the typed walk completed. `indexed_bus_reads` identifies register views with possible tentative reads. `disjoint` reports the checked group for the selected function, without combining separate claims. `oam_dma` reports whether the walk found a transfer. `dma_ram_pages` lists its possible internal RAM pages after mirroring. Source contracts never authorize removing volatile operations.

## Calls, hardware contracts and optimization

Use `@only(foreground)`, `@only(nmi)` or `@only(irq)` to restrict the routine's typed call graph. `@stack(max=16)` additionally checks peak hardware stack bytes on the same paths used for cycle certification. This includes nested call return addresses and handler entry where applicable. The incoming caller's return address is excluded from an ordinary callee's contract.

For separate compilation, `@registers($10) fn answer(k:u8)->u8 { return k << 1 }` consumes its argument in A and stores it at $10. Supply one through three input bytes. Assign a distinct zero-page base in each module. The caller declares `native fn answer(k:u8) -> u8;`. A lone, unplaced AXIOM procedure module joins the current CODE segment. Link-time checks verify selected module contracts, register signatures and AXIOM RAM overlaps. Use a source include when sharing a reset initializer or a complete interrupt call graph. Handwritten assembly remains an explicit ABI boundary.

Ordinary functions store arguments in disjoint static zero-page slots named `function_parameter`. Temporaries may use the stack. The return value uses A for the low byte and X for a high byte. Functions use direct JSR/RTS unless an eligible compile-time specialization removes the call. Calls can change A, X, Y and status flags. Recursion and functions reachable from multiple interrupt contexts are rejected. A direct native call is an explicit trust boundary.

```ax
@link(game_pad_poll) native fn poll(port: u8) -> u8;
native fn wait_for_dma();
zp pad: u8
fn update() {
    label before_poll
    pad = poll(0)
    wait_for_dma()
}
```

`native fn` calls an assembled label with up to three parameter bytes in A, X and Y in declaration order, low byte first. Results use A or A/X. Assume register, flag and memory clobbers. The caller must supply a compatible routine and preserve stack balance, scratch reservations and mapper state. `label` anchors the next instruction without emitted bytes. `asm { ... }` is a native block and an optimization barrier. `forge doc asm` describes the dialect. Scope marker directives are private. A native implementation, raw pointer or assembly block can bypass typed storage guarantees.

* `@range(lo,hi)` requires an initialized `zp` or `ram` scalar and a proof for every assignment, including interrupt paths. An untracked alias or code block can invalidate the proof. Failure to prove a bound produces a diagnostic. The compiler never silently assumes the requested range. The `flow.ranges` field in AXIR records each interval, the number of assignments checked and the number using path facts. For example, `if cursor < 15 { cursor +%= 1 } else { cursor = 0 }` preserves `@range(0,15)`. Byte proofs consider all admitted values using finite sets and a deterministic work budget. A guard fact can survive an unrelated call when the known transitive write set excludes the byte. Loop entry, an unknown write or a possible interrupt write invalidates the transient fact. A handler which only reads that byte can observe it without invalidating the guard. Cartridge RAM availability depends on the board, so SRAM reads cannot justify the proof. Array bounds rely on invariants valid for the whole routine and arithmetic facts about the index expression.
* `@cycles(max=48)` or `@budget(cycles=48)` asks the linked checker to bound a routine. It handles forward control flow and single-entry counted loops. In a counted loop LDX or LDY loads a literal immediately before the loop. The body can include forward conditional branches. All paths must reach the same counter increment or decrement, optional comparison against a literal, and BNE to the first body instruction. The longest path is recomputed for each iteration. A store that could remap executing code blocks certification. The analysis checks counter writes and computes the exact 1–256 trip count including wrap. Each iteration uses the linked address and known index for page and DMA timing. The cost includes its return and reachable direct calls, conservative page penalties and up to 514 cycles per potential OAM DMA. Handler bounds include seven entry cycles. The caller's JSR into the annotated routine is outside the bound. Other loops, unresolved calls, indirect control flow and dynamic stack changes can prevent certification. DMC contention and asynchronous nested interrupts are outside this static estimate.
* [`@vblank(reserve=32)`](ntsc.md) on an NTSC `@nmi` requires the linked handler and 32 extra CPU cycles to fit before pre-render dot 1. Choose the reserve for entry delay and DMA contention. Verify it with `forge profile game.ax --phase all --strict --frames 120`.
* `@oam_by(2540)` limits the cycle of the last possible OAMADDR or OAMDATA write, including mirrors and completion of a possible sprite DMA. `@ppu_by(2190)` covers all PPU register writes and sprite DMA. Choose these values for your own timing constraints. You can combine both annotations with `@cycles` or use either alone. They measure from routine entry with the same seven-cycle handler charge and exclusions as `@cycles`. Each deadline is inclusive. A zero limit forbids that class of write. Every reachable branch must satisfy it.
* Linked `constraints` include `last_oam_write_upper` and `last_ppu_write_upper`. A null value means no corresponding write was found. A missed bound produces E0166 or E0167. Unknown indices and pointers are conservative. Reads have their ordinary timing and side effects but these two limits cover writes only. The latest write and the longest path can occur on different branches.
* [PAL example](../examples/constraints/pal.ax) places sprite work before the PAL refresh window. Its worst sprite transfer ends by cycle 2,523, a later mask write by 2,529 and the entire interrupt by 2,551. Raising the second loop count to 150 would still fit the whole-handler budget but fails `@oam_by(2540)`. Include room for latency before the vector and any DMC steals. Check the actual phase with `forge profile`.
* `@clobber(a,x,flags)` is an allowlist and `@preserve(carry)` forbids changes. Recognized resources are a, x, y, flags, carry and sp. The check tracks possible writes conservatively, including temporary ones. The ordinary stack must balance on all analyzed paths. Conflicting constraints are errors.
* `@opt(exact)` selects O0, `@opt(speed)` O3, `@opt(size)` Os and `@opt(super)` Omax for that routine. Exact mode retains the direct lowering and constant evaluation. Use explicit native encodings for byte-perfect placement. `@noinline` blocks compile-time call specialization. `@opcodes(official)` can tighten a routine's policy. The assembly layer also enforces the enclosing policy independently.
* AXIR represents values separately from writes, calls, checks and control flow. At O3, Omax, Os and Oz, structured SSA can track a foreground scalar even when the program has interrupts and volatile ports. The program must have no pointers, imported code, custom vectors, raw assembly or register aliases to RAM. A loop header discards reaching constants. Interrupt handlers and their callees can read or change globals between instructions. Their referenced locations stay outside this propagation pass. `flow.tracked_ram` records whether the whole unit can be analyzed. `flow.dma_ram_pages` identifies pages visible to interrupt DMA, folded through CPU memory mirrors. For example, a write of $0A to $4014 observes page two. All bytes of an object that overlaps a visible page are protected. An unknown page protects all eight internal pages.
* An equality edge or a `match` case can establish a constant. A branch ending in a return, break or continue does not contribute values at the following join. A call retains only global facts outside its proven transitive write set. Duplicate calculations in a straight run of global writes can read a still-live result or zero-page copy. Calls, volatile accesses and control flow end the run. The `flow` object in `forge check --ir` records `path_constants`, `common_values`, `zero_page_copies`, `retained_across_calls` and `interrupt_observed`. Each counter counts decisions during lowering. Further simplification may remove instructions.
* A dynamic register subscript stays indexed when this pass discovers its value. A temporary address read on the 6502 bus can trigger hardware effects. Crucible verifies pure unary windows across all 256 input bytes and eligible two-operand windows across all 65,536 pairs. Flags must be dead at the expression boundary. A composite read-modify-write sequence needs a permitted encoding, verified semantics and exclusively owned ordinary RAM. An unrelated port or a transfer from a disjoint page can coexist with that rewrite. Interrupt-visible operands, incomplete alias information and unknown DMA sources block it.

This release has static storage, no local heap, no garbage collector, no hidden task scheduling and no system calls on the console. It does not infer general pointer safety, schedule arbitrary cycle-critical raster code, prove the behavior of native runtime calls or certify every path of an unbounded loop. Use independent replay on the chosen cartridge profile.
## Optimized entry points and indexed accesses

At O3, Omax, Os and Oz a closed program with a reset entry can inline a foreground routine with one call site. Eligible routines have no arguments, result, calls, labels, early returns or loops. Caller and callee must use the same optimization setting. Routine placement, opcode policy, interrupt and resource annotations restrict this transformation. Use `@noinline` on a required externally callable entry point. Library units without reset retain their entry points. The AXIR call graph records source relationships. Check `flow.inlined_into` or the `inlined_into` symbol field to find the owning routine when an entry has been folded into its caller.

An unused local store can disappear only if evaluating the initializer is safe to omit. Checks, hardware accesses, calls and potentially trapping arithmetic are retained. Loop liveness includes possible reads on later iterations. The optimizer records removed source spans in `flow.elided_local_stores`. A physical slot can hold the value of a different binding outside its interval.

On byte arrays the compiler can select an indexed accumulator operand, retain Y through a byte store and reuse an unchanged ordinary index. Cached indices are tied to the physical address, and are discarded on unsupported writes, calls or unknown control flow. The selector avoids cached values an interrupt can write, and preserves the checked subscript path with `--checks`. At forward branches it records both possible paths. A join keeps only facts established on every incoming edge. It reuses an accumulator load only with matching N and Z and skips carry setup only if C already has the required value. Loop entries clear these facts.

A foreground byte local can consume one NES serial input bit with `sample = (sample << 1) | (pad_port & 1)`. For a direct register at $4016 or $4017, optimized code can load the port once, shift D0 into carry and rotate that carry into the private byte. The processor performs the two writes of ROL on the local. The selector rejects explicit assembly, external routines, custom vectors, unchecked interrupt store hazards, uncertain interrupt access and DMA that could expose the local or the old expression temporaries. O0 and `@opt(exact)` retain the ordinary expression. The replacement uses 11 cycles in zero page and 12 in absolute RAM before interrupt or DMA stalls.

## Linked allocation assertions

```axiom
target nes {
    mapper = mmc3
    prg = 128KiB
    chr = 8KiB
    max_zp = 128
    max_ram = 1KiB
    max_prg = 64KiB
    max_prg_bank = 7900
}
```

The linker checks `max_zp`, `max_ram`, `max_sram`, `max_prg`, `max_chr`, `max_prg_bank` and `max_chr_bank`. A bare count uses bytes. KiB multiplies by 1,024. A bank limit applies even if total cartridge space is ample. The limits count allocated bytes, including explicit reservations, compiler scratch, generated vectors and mapper code. Unallocated holes remain free. Inspect contiguous gaps with `--memory-map`. The stack uses its own `@stack` contract. Link-time checks apply to declared storage, so an assembly address without a reservation still needs a manual audit. A successful IR export on its own does not check a final link.
