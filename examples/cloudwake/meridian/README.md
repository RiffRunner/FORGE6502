# Cloudwake Meridian

**Separate hardware required.** This cartridge uses VRC4a, NES 2.0 mapper 21 submapper 1, 256 KiB PRG ROM and 512 KiB CHR ROM. Keep it away from an MMC3/6 programmer profile. A vendor must confirm that a physical VRC board supports A1/A2 register decoding, all nine CHR bank bits, and this header. The game has no save RAM, expansion audio or four-screen memory.

## Fly

Choose a chart with Left and Right. Up and Down jump by eight. Select jumps by 64, so you can compare the lower and upper halves immediately. A or Start launches the plane. Collect three green lanterns before time runs out and avoid the mine. Hold A to accelerate. B returns to the chart. After a delivery press A for the next chart. Earn all 128 badges in one session.

In FORGE use the arrows, X for A, Z for B, right Shift for Select and Enter for Start. Tab opens Probe. The mapper panel shows the eight active 1 KiB slots and their full nine-bit selectors.

~~~powershell
.\forge.exe new Relay --example meridian
.\forge.exe build Relay --deny-assumptions
.\forge.exe cart Relay\build\main.nes --mapper vrc4a
.\forge.exe run Relay\build\main.nes
.\forge.exe test Relay --headless --json
~~~

With the extracted project, use `.\forge.exe run main.ax` or `.\forge.exe test main.ax --headless`. All required files are local. `cart` should report `review` because the programmer and physical board are unverified.

## Reading both halves

| Chart | Background pages, decimal | Sprite pages |
|---|---|---|
| 001 | 0, 1, 2, 3 | 152, 252, 352, 440 |
| 065 | 256, 257, 258, 259 | Same four |
| 128 | 508, 509, 510, 511 | Same four |

The VRC4a uses CPU address lines A1 and A2 for register selection. For slot zero, $B000 takes the low four page bits. $B002 takes the upper five. Pages 0 and 256 give the same low write and high values $00 and $10. The difference drives CHR A18. MMC3 has no equivalent high bit on a standard mapper 4 cartridge. Changing mapper IDs in a header cannot move a game between the two boards. See [VRC4 wiring](https://www.nesdev.org/wiki/VRC2_and_VRC4).

All 512 physical pages have distinct content. Four pairs of pictures share their first page. That leaves 508 pages for backgrounds and four for aircraft, text and other sprites. The first page contains 25 shared pattern positions and 39 patterns from two skies. A tile found elsewhere in the picture can use its existing index. Each affected picture needs just 39 updated nametable bytes starting at $2160. Returning to a regular picture restores the base strip. The other 120 pictures already share a common nametable. The palette, OAM, tile references and four background latches change in one NMI without disabling rendering.

## Source

* `main.ax` and `display.ax` prepare and publish each scene. The single foreground writer leaves the buffers alone after publishing until the interrupt finishes.
* `flight.ax` contains controls, movement, collision response, sound effects and the medal ledger.
* `art/banks.ax` declares the full CHR atlas, the page groups, sprite slots, patch indices and the aircraft table.
* `tests.json` exercises both ROM halves, the last physical page, mirroring, exact register writes, reset and gameplay.

The project includes the packed artwork and binary tables used by the compiler.
