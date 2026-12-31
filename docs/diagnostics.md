# Diagnostic index

Query a single entry with `forge explain E0162 --json`. Machine errors include a file and a one-based line and column when those are available. AXIOM spans use UTF-8 bytes and an exclusive end. Correlate the code with the location and message.

```text
E0001  Close the block comment with */.
E0002  Close the native assembly block. A right brace after a semicolon comment is ignored.
E0003  The lexer found an unsupported token. Check the identifier alphabet and operator.
E0010  Expected punctuation or a fixed keyword. Inspect the span and the proposed insertion, if present.
E0011  An identifier must begin with an ASCII letter or underscore.
E0012  Use an unsigned integer literal in 0 through 65535.
E0013  Declare the enum before use or select a supported scalar type.
E0014  Terminate the attribute with a closing parenthesis.
E0015  Supply each attribute once.
E0016  Put native instructions inside an asm block.
E0017  Use a single target block per expanded unit.
E0018  Remove the repeated target setting.
E0019  Put executable statements inside a function and check the declaration keyword.
E0020  Move the attribute to a declaration that accepts it.
E0021  Split a large unit, expression, or nested block into smaller parts.
E0022  A statement must assign, call, control execution, assert, label or emit native code.
E0023  Check the literal digits, prefix and integer range.
E0025  Choose a unique type name.
E0026  A field or enumerator is repeated.
E0027  Use distinct byte discriminants or bit positions in 0 through 7.
E0028  Add at least one field or variant.
E0029  Packed storage must be mutable and fit the selected region.
E0030  Supply a quoted path to incbin on a fixed-length u8 ROM array.
E0031  Assembly scope markers are emitted by the compiler and reserved.
E0100  Check target field spelling, mapper name, sizes and region.
E0101  This attribute name or argument form is invalid here.
E0102  This hardware constraint requires a 16-bit unsigned constant.
E0103  Choose a power-of-two alignment.
E0104  Reserve a positive number of bytes within the region.
E0105  No valid placement. Check collisions, page boundaries, alignment and capacity.
E0106  Check the declaration order, spelling, inclusion and visibility of the name.
E0107  Declare the function or provide a typed native binding.
E0108  Match the arity. Interrupt and reset routines cannot be called directly.
E0109  Use a single array subscript on array values.
E0110  The constant subscript exceeds the array bounds.
E0111  Choose a literal representable in the requested type or use an explicit constructor.
E0112  Check the number of conversion arguments.
E0113  A procedure with no result cannot supply a value.
E0114  For run-time negation, use a subtraction with an explicit overflow policy.
E0115  Use ! on booleans. Bitwise complement requires a number.
E0116  Choose an operation supported by this type. Add u16 offsets to pointers with +%.
E0117  Shifts require a nonnegative constant less than the width in bits.
E0118  Choose wrapping +%, saturating +| or checked +? arithmetic for a run-time value.
E0119  Legacy 0.1 diagnostic for unsupported run-time arithmetic. Current builds accept all integer and fixed-point scalar widths.
E0120  Select matching types or use an explicit conversion.
E0121  The expanded statement count exceeds 65536. Reduce repeat factors or use a loop.
E0122  Assign to a placed variable, field or indexed element.
E0123  Move mutable data into writable storage.
E0124  Use a separate read and write on indexed operands. Avoid repeated hardware reads.
E0125  Use a nonempty repeat body and count 1 through 256.
E0126  Place break or continue inside a while or loop.
E0127  Match the presence and type of the declared return value.
E0130  A compile-time operation overflows. Choose a wider type or an explicit overflow policy.
E0131  The compile-time divisor is zero.
E0132  This operator has no compile-time evaluator.
E0133  Rename a reserved or duplicate declaration.
E0134  Use one parameterless void handler per vector. With @vectors use a native reset. The @nmi and @irq names must match their slots.
E0135  Keep either the cycles or the budget annotation.
E0136  The allocation size is zero or overflows its representation.
E0137  An initializer must reduce to a compile-time value.
E0138  Supply one initializer per element or one hardware address for reg.
E0139  This hardware region crosses the end of CPU address space.
E0140  A custom reset routine must initialize mutable storage itself.
E0141  The compile-time assertion is false or cannot be proven.
E0142  Parameters and their static storage slots need distinct names.
E0143  Return the declared result on all paths.
E0144  Choose speed, size, exact or super for the optimization intent.
E0145  Replace recursion with a bounded loop and explicitly allocated state.
E0146  Split a routine reached from multiple interrupt contexts to prevent reentry.
E0150  Choose official, stable, manual or experimental as the opcode policy.
E0151  A page-constrained object exceeds 256 bytes or straddles a page.
E0152  An executable needs @reset or explicit vectors.
E0153  Check include depth, cycles and the project-local path.
E0154  Reduce the expanded source size, line count or number of includes.
E0161  The routine cannot be certified. Inspect loops, dynamic stack changes and call targets.
E0162  The conservative cycle bound exceeds the contract. Inspect the linked path and DMA cost.
E0163  Use a, x, y, flags, carry or sp as a machine resource.
E0164  Emitted code can modify a restricted resource. Inspect callees and flag writes.
E0165  The computed peak stack usage exceeds the selected maximum.
E0166  The bound through the last possible sprite write exceeds @oam_by. Allow for OAM DMA, address mirrors and entry overhead. Move sprite work earlier and rerun the PAL overlap check.
E0167  The bound through the last possible video write exceeds @ppu_by. Include OAM DMA. Move other work after the last PPU access or reduce its cost.
E0168  Use @vblank(reserve=N) with a nonnegative number of CPU cycles on an NTSC @nmi function.
E0169  The NTSC handler and requested reserve exceed 2,273 whole CPU cycles. Include the seven vector cycles and sprite DMA. Reduce the upload or move work to the foreground.
E0170  Select a named field on a packed record.
E0171  Dynamic addressing exceeds a byte offset. Use array[constant_base, offset] or ptr8.
E0172  Supply a compatible named object for addr, len or bankof.
E0173  Supply two constant components that fit the fixed-point format.
E0174  A match selector must be a one-byte scalar.
E0175  Each case must be a constant of the selector's type.
E0176  Remove the duplicate case value.
E0177  Store ptr8 in a zero-page scalar.
E0178  Select unique, non-pointer fields for a packed record.
E0180  A write may exceed the declared interval. Narrow the expression or adjust the bound.
E0181  A range proof needs initialized, unaliased scalar storage with tracked writes.
E0182  Use @mask_irq on ordinary functions only.
E0183  The clobber and preserve constraints contradict each other.
E0184  Align the fixed address and use a power-of-two alignment.
E0185  Configure PRG RAM before allocating sram.
E0186  Use @at on physical internal RAM. Avoid addresses in its mirrors. Page-one register views require explicit native stack reservations.
E0187  A switched call requires a supported board, physical bank, shadow and void result.
E0188  The automatic bank trampoline requires foreground execution.
E0190  A native binding accepts at most three argument bytes in A, X and Y.
E0191  Labels cannot duplicate another symbol or use a compiler prefix.
E0192  Supply a byte pointer, a u8 index and writable byte destinations to unpack.
E0193  Assign one consistent MMC3 CPU window to the switchable bank.
E0194  The call graph does not establish the required foreground, nmi or irq context.
E0195  Supply a zero-page argument base and one to three register argument bytes.
E0196  Move initialization into an explicit call or include the source in the reset unit.
E0197  Two link inputs reserve overlapping RAM. Assign distinct addresses and argument bases.
E0198  Match the imported and exported signatures and use the register convention.
E0199  Use pack or pack_stride (constant distance 1 through 255) with a RAM byte array of length 1 through 256, a u8 offset and scalar u8 expressions. Bit operations, wrapping or saturating addition and subtraction are allowed. Bind calls, array reads or checked arithmetic to locals first.
E3001  Inspect assembly syntax, operands, directive scope, macros or final conditional balance.
E3002  A native source, path or expansion exceeds a resource limit.
E3003  Check the include path, access and binary extent.
E3004  The opcode or encoding violates the selected policy or acknowledgement requirements.
E3100  Rebuild a damaged, oversized or incompatible object or archive.
E3101  Review board limits, memory geometry, region and header format.
E3102  An expression, segment or location cannot be placed in the chosen layout.
E3103  Check the branch target symbol and its address.
E3104  Use a jump for a long branch or enable relaxation.
E3105  Layout failed to converge. Make instruction widths and placements explicit.
E3106  Multiple objects define the same symbol. Rename it or remove a duplicate input.
E3107  Final emission failed. Check overlaps, vector entries, assertions and operand widths.
E3108  Review required vectors, cartridge wiring and reset placement.
E3109  Review the control transfer target, window, physical bank and mapper trampoline.
E3110  A linked code span or opcode violates the image or policy checks.
E3111  A direct control-flow edge reaches data or an invalid executable boundary.
E3113  Choose a .pack region, alignment and page constraint that fit. Separate code from data. Use .farcall for switchable leaves or place the block explicitly with .bank or .chr. The optional --placement-search accepts 1 to 1000000 additional gap probes on a complete build or link.
E0900  Output paths overlap each other or a known input. Choose separate destinations.
E0901  The output names a link, directory or read-only file. Choose a writable regular path.
E0902  The local output receipt does not belong to this entry. Check its name and rebuild.
E8001  Asset conversion failed. Check the input format, settings, size limits and writable destination.
E8002  Asset verification failed. Check the source, settings and every expected output including the report. Verification leaves files unchanged.
E8003  The explicit ld65 v2.0 debug mapping could not be loaded. Check the input ROM and debug file, segment offsets and the c or asm line preference.
E8004  The offline HTML report exceeds its 48 MiB budget. Reduce the time interval or keep source detail in CSV.
E8005  The measured NMI service and source line pairs exceed the configured budget. Use a shorter interval or set --max-nmi-pairs with --nmi-costs, up to 1048576 pairs.
E8100  Cartridge header or declared payload is invalid. Check the iNES signature, length, trainer and size fields.
E8101  Invalid cartridge request. Supply either one ROM path or both --prg and --chr in KiB. Use forge cart to list the Lite mapper profiles.
E8102  Strict Lite preflight requires a size match with no outstanding review flags. See the reported profile and board requirements.
E9000  The driver could not complete the operation. Read the specific message and path.
E9001  The protocol response is too large. Reduce the page or select a narrower query.
E9002  The editor buffer revision changed. Read its current source and rebase the byte ranges.
E9003  Submit UTF-8 byte ranges in order with no overlap.
E9004  Use unique, relative .ax document names under the entry. Check the buffer count, sizes, roots and edit fields.
W1001  This instruction depends on uncertain CPU behavior. Review the compatibility report.
W1002  The taken branch crosses a page. Relocating it may save one cycle per taken branch.
W1003  Verify rendering state and the address latch before writing to the PPU.
W1004  The operation can read a hardware register or drive a dummy write.
W1010  A reset path may read a scalar before initialization.
W1011  A register read may return open bus. Verify that the hardware effect is intentional.
W1012  No structured path reaches this statement.
W1013  The NMI bound exceeds the nominal VBlank interval. Measure the last PPU write.
W1014  Multiple contexts access a word and one writes it. Consider a staged update or handshake.
E0200  Use a supported memory limit and give a nonnegative byte count.
E0201  Linked occupancy exceeds a declared byte budget. Inspect used bytes and gaps with --memory-map. Include AXIOM scratch and all selected modules in the budget.
E0202  Recompile the affected AXIOM object. Its reservation records disagree with its allocation metadata.
E0210  Recollect a branch profile with profile --collect-branches. Use a complete AXIOM executable for profile-guided layout.
E0211  The unmodified cartridge differs from the branch profile. Match source, resources, policy and optimization settings before collecting another profile.
E0212  A generated table requires 1 through 256 const or rom array elements. Use a fresh identifier as the table or repeat index.
E0213  Shorten the expression or split the program into units. Table generation evaluates up to 1,048,576 expression nodes per unit.
E0214  Use array[base, offset] with an array, a compile-time u16 element position and a u8 offset. Pointers have no declared array bound.
E3112  Check RAM range, overlap, allocation count and mapper RAM support. Rebuild older typed objects to include reservation sizes.
E3114  Native export needs an intact forge-native-v1 header or a verified linked image. For ROM input keep both matching debug and build reports. Rebuild to refresh missing metadata.
E3115  Use --placement-search with a branch profile collected on the matching nominal ROM. Rebuild without search, then run profile --collect-branches and check the physical bank and target for each site.
E0220  Local storage cannot escape the enclosing block. Pass a value or use explicit global storage.
E0221  The expanded unit exceeds 4,096 local bindings. Use a runtime loop or reduce specialization.
E0222  A local name is reserved or shadows a visible name. Choose a distinct identifier.
E0223  Allocate ptr8 in zero page. Remove the ram qualifier or request zp.
E0224  Use @assume(private_locals) only with @only(foreground), local bindings and no inline assembly in the routine.
E0225  This unit relies on a programmer promise forbidden by --deny-assumptions. Remove @assume or review that ABI before building.
E0226  A typed register access conflicts with @access. A dynamic indexed store also requires read permission.
E0227  Use distinct global names or packed fields in the access contract. Check spelling and write permissions.
E0228  @noalias requires 2–64 disjoint internal RAM objects or fixed register views. Check mirrored registers and field widths.
E0229  A direct or transitive global access is outside @reads or @writes. Inspect --effects on the named callee.
E0230  An access guarantee cannot be established. Audit indirect, native, mapper or crossing accesses and the transitive proof budget.
E0231  Use @assume(stack_reserved) only on a reg inside $0100–$01FF with custom vectors. Check the complete address range.
E0232  A view needs an earlier byte-array owner in the same RAM region and a constant byte offset inside it. Avoid conflicting placement or initialization.
E0233  broadcast needs one byte value and 2–256 direct byte destinations. Use fixed indices for arrays.
E0234  Bind one live byte per register with local reg(a), local reg(x) or local reg(y). Avoid overlapping lifetimes.
E0235  Register locals require a transfer function. Use fixed byte accesses, broadcasts, single wrapping increments or decrements on X or Y and unsigned literal guards. Avoid calls, pointer dereferences, loops and assembly.
E0236  @rare may only precede if or a supported match arm.
E0237  @static_return requires one emitted direct call from a typed caller in the same bank. Use a parameterless leaf routine with no result.
E0238  A static continuation is invalid or has another incoming call. Check direct native entries and rebuild the archive from consistent modules.
E0239  VRC4a requires NES 2.0 submapper 1. UxROM, CNROM and AxROM optionally accept NES 2.0 submapper 1 or 2. Other build targets use 0.
E0240  A movable routine requires @bank(n) @slide(first,last). Use 2 to 256 consecutive PRG addresses in one window. Omit @at and @align.
E0242  Use a CHR ROM cartridge with a free chr(bank, offset) location. Check the mapper bank unit and supply a byte offset within that bank.
E0243  The target metadata functions target_mapper(), target_prg_kib() and target_chr_kib() return u16 constants and take no arguments.
E0241  A store or copy may have displaced a captured byte in A. Bind it to X or Y, explicitly reload it from safe storage or make the overwriting path return before the next use.
W1015  PPUDATA follows one PPUADDR write. Set the low byte first.
W1016  PPUSCROLL and PPUADDR share the write toggle. Verify an intentional scroll effect.
W1017  Re-enabling NMI during VBlank can cause another interrupt. Verify handler reentrancy.
W1018  The DMA source page includes I/O registers. Check the page number.
W1019  Sprite DMA may wrap from a nonzero OAM offset. Check the preceding OAMADDR store.
W1020  The selected MMC3 PRG RAM is disabled. Enable it before reading or writing.
W1021  MMC3 PRG RAM was write-protected. Review bit 6 of the protection register.
W1022  PPUSTATUS is read-only. A write does not reset the write toggle.
W1023  An indexed access first reads an I/O address. Verify the side effects.
W1024  Unverified assumption about local storage and hidden calls. Audit external routines, pointer targets and interrupt entry.
W1025  A page-one register view assumes all stack traffic stays outside its extent. Check nested interrupt and call depths. Use --deny-assumptions to reject the build.
W1026  A PAL interrupt has an OAM write bound beyond the first 24 lines of VBlank. Allow for entry latency. Move the transfer earlier, use @oam_by and check pal_oam_dma.overlaps and pal_oam_cpu.refresh_writes on the intended workload.
W1027  A Dendy PPUSTATUS wait has a period dividing 35,464 cycles. Some startup alignments can suppress VBlank repeatedly. Avoid a page-crossing BIT/BPL or use the standard library's counted wait.
```

W1015–W1023 report potential issues on linked paths. Related addresses give the previous instruction when known. Consult the NESdev references for [PPU scrolling](https://www.nesdev.org/wiki/PPU_scrolling), [NMI](https://www.nesdev.org/wiki/NMI), [DMA](https://www.nesdev.org/wiki/DMA) and [MMC3](https://www.nesdev.org/wiki/Programming_MMC3).
