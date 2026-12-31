# How much ROM can one game address?

For the [NES MMC Blaster Lite](https://retrostage.net/?product=nes-mmc-blaster-lite), **none of the advertised mapper options documents simultaneous access to 512 KiB of PRG ROM and 512 KiB of CHR ROM**. The product lists the installed flash capacity across configurations. A game can select only addresses exposed by its configured mapper. A combo selects one mapper personality for a game.

The table gives the **standard mapper limits** for one game, in KiB. The Lite has at most 512 KiB on each flash chip. An individual implementation may expose fewer address lines. A maximum in this table does not certify the RetroStage firmware, programmer or board revision.

| Mapper | PRG ROM | CHR ROM | Relevant constraint |
|---|---:|---:|---|
| [MMC1](https://www.nesdev.org/wiki/INES_Mapper_001) · 1 | 256 | 128 | Ordinary SxROM wiring. |
| [MMC1 SUROM / SXROM](https://www.nesdev.org/wiki/INES_Mapper_001) · 1 | 512 | 8 KiB CHR window | The board uses upper CHR lines for other functions. Common 512 KiB games use CHR RAM. |
| [MMC2](https://www.nesdev.org/wiki/Comparison_of_Nintendo_mappers) · 9 | 128 | 128 | Tile latches change which banks are visible. |
| [MMC4](https://www.nesdev.org/wiki/MMC4) · 10 | 256 | 128 | Similar latch behavior, larger PRG banks. |
| [MMC3](https://www.nesdev.org/wiki/MMC3) / [MMC6](https://www.nesdev.org/wiki/MMC6) · 4 | **512** | **256** | Both have the same ROM limits. |
| [NSF](https://www.nesdev.org/wiki/INES_Mapper_031) · 31 | 1024, limited to 512 by the Lite | 8 fixed | No CHR bank selection. |
| [NES-EVENT](https://www.nesdev.org/wiki/INES_Mapper_105) · 105 | 256 | — | 8 KiB of CHR RAM. |
| [FME-7](https://www.nesdev.org/wiki/Sunsoft_FME-7) · 69 | **512** | **256** | Six PRG bank bits on the FME-7. |
| [Sunsoft 5B](https://www.nesdev.org/wiki/Sunsoft_FME-7) · 69 | 256 | 256 | The original 5B has five PRG bank bits. |
| [VRC1](https://www.nesdev.org/wiki/VRC1) · 75 | 128 | 128 | Two 4 KiB CHR windows. |
| [VRC2](https://www.nesdev.org/wiki/VRC2_and_VRC4) · 22, 23, 25 | 256 | up to 256 | The VRC2a wiring further reduces CHR selection. |
| [VRC4](https://www.nesdev.org/wiki/VRC4) · 21, 23, 25 | **256** | **512** | Verify that the exact board and programmer implement the high CHR bit before buying. |
| [VRC6](https://www.nesdev.org/wiki/VRC6) · 24, 26 | 256 | 256 | Alternate CHR wiring would still leave the PRG limit. |

## Check an image before programming

~~~powershell
forge cart
forge cart --prg 512 --chr 512
forge cart --mapper 4 --prg 512 --chr 256
forge cart --mapper mmc3 --prg 512 --chr 0
forge cart --mapper vrc4 --prg 256 --chr 512 --json
forge cart Cloudwake-Express.nes --mapper mmc3 --strict
forge cart --html Cartridge-Planner.html
forge cart game.nes --mapper 4 --html report.html
~~~

Choose a file or a pair of sizes in KiB. The planner accepts multiples of 16 for PRG and 8 for CHR, up to 65536 KiB per field. Zero CHR selects 8 KiB CHR RAM. Omit the mapper to compare all profiles. A numeric ID restricts both the candidate set and any header. For the combo use `4` or `mmc3/6`. Names `mmc3` and `mmc6` select distinct implementations. The catalog covers capacity planning and includes more boards than the compiler targets.

The standalone HTML report compares all profiles with your requested sizes. It preserves the original header or plan check when you change the two numbers. Its MMC3 page slider demonstrates what remains of a 9-bit index after an 8-bit write. The file contains no local paths or ROM payload. Reference links are optional. The planner runs offline.

| Status | Meaning |
|---|---|
| `catalog` | No image or sizes supplied. Each row gives the largest ROMs in that profile. |
| `within_limits` | At least one profile covers the sizes and the planner found no separate review items. |
| `review` | Check the listed requirements with the board vendor. Common examples include save memory, four screens and upper bank selection. |
| `unsupported` | No profile fits, or a declared requirement conflicts with the board. |

The JSON `within_rom_limits` list considers **only** PRG and CHR ROM sizes after filtering. Use `status` for the overall result. Each size excess is in bytes. `--strict` returns a failing exit code for either review or unsupported, sets `passed` in JSON and requires a file or plan. Without it, a valid query always returns normally. Invalid input reports E8100 or E8101.

The planner reads the 16-byte [iNES](https://www.nesdev.org/wiki/INES) or [NES 2.0](https://www.nesdev.org/wiki/NES_2.0) header and checks declared sizes against file length. It accounts for trainers, RAM, extra bytes, exponent sizes and known [submappers](https://www.nesdev.org/wiki/NES_2.0_submappers). It cannot inspect board wiring, identify a mislabeled game, certify a ROM's contents or promise that a particular programmer will accept the file. It never writes to a file or device.

## The missing bit on mapper 4

The PPU reads an 8 KiB pattern window. A conventional MMC3 can select 256 different 1 KiB pages over time. A 2 KiB slot takes a pair of consecutive pages and ignores the low bit, so it still covers only 256 KiB. Bit 7 of `$8000` swaps the placement of the 1 KiB and 2 KiB windows. It leaves the set of reachable pages unchanged. [MMC3 register layout](https://www.nesdev.org/wiki/MMC3) and [pinout](https://www.nesdev.org/wiki/MMC3_pinout).

Page 256 needs CHR address line A18. I found no documented control for it on RetroStage's mapper 4 in the [programming guide](https://github.com/retrostage/RetroBlaster/wiki/RetroBlaster-Mini#write-rom-nes-blasters-only), [custom dumping instructions](https://github.com/retrostage/RetroBlaster/wiki/NES-Dumping-with-Custom-Scripts), [release history](https://github.com/retrostage/RetroBlaster/releases) or [public issues](https://github.com/retrostage/RetroBlaster/issues?q=is%3Aissue). A host-side dump or successful flash verifies a different path from the game running on the NES.

Other boards solve this in hardware. [Mapper 12, submapper 0](https://www.nesdev.org/wiki/INES_Mapper_012) adds an outer bank register at `$4132`. [Mapper 197](https://www.nesdev.org/wiki/INES_Mapper_197) changes bank granularity through wiring. Changing a ROM header or writing those registers cannot add that logic to an ordinary mapper 4.

### Why the extra register matters

Try `forge new Split --mapper sl5020b`, followed by `forge build Split`. This creates a **different board** image for mapper 12 submapper 0. `forge cart` will reject it for the Lite. The SL-5020B uses an MMC3A-compatible inner mapper and external logic for bit A18. D0 of `$4132` selects the lower pattern table's 256 KiB half and D4 selects the upper table's half. These choices stay with the PPU addresses when `$8000` flips the pattern layout.

For direct **512 + 512**, [MMC5](https://www.nesdev.org/wiki/MMC5) can address up to 1024 KiB of each. It requires a separate implementation that exposes those address lines. It is absent from the Lite configurations above.

## Testing the VRC4 alternative

If a VRC board supports mapper 21 submapper 1 and nine CHR bank bits, it can select 512 KiB of CHR ROM, with at most 256 KiB of PRG ROM. Check the exact mapper variant on the physical board.

## Choosing a build for an existing MMC3/6 board

* For rapid tile changes, stay within 512 KiB PRG and 256 KiB CHR ROM. Each bank switch replaces a window without a CPU copy. Use `forge assets` with `mmc3_rom` to share identical 2 KiB pairs and 1 KiB pages across complete 8 KiB pattern layouts. The [asset guide](../crates/forge-assets/README.md#direct-mmc3-graphics-in-chr-rom) describes how the game selects them. Use `forge new Flight --example views` to edit and repack 128 pattern windows. See `forge doc views`.
* For more artwork, use the 8 KiB CHR RAM mode and store packed tiles in PRG ROM. The packed data, index, code and other assets must fit together. Load a new scene while rendering is off. This cannot preserve a separate 512 KiB program plus 512 KiB of arbitrary incompressible graphics.
* Back up the original contents and save data before testing a cartridge. Confirm that the board supports the requested CHR ROM or RAM configuration.

The most useful vendor question is “Does the current **MMC3/MMC6** Lite expose **CHR A18 to the running NES**, and if so, which CPU address and data bit select it, on which revision, and how should a mapper 4 image be programmed?” No message was sent to RetroStage.
