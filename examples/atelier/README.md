# Glass Shift

Push both pink gems onto the green rings. A gem turns green when it
reaches a ring. Light both lenses to reveal **CLEAR!** Push one gem at a
time. The worker cannot pull one out of a corner.

| Fresh board | Completed board |
|---|---|
| ![Worker below two gems on a tiled board](start.png) | ![Both rings occupied and the CLEAR sign lit](clear.png) |

Use the arrow keys or D-pad to move one square in eight updates. Hold a
direction to keep moving. Press **Z** (controller B) to restart, including
during a slide. Tab opens Probe. Space pauses and Esc exits.

## Play with FORGE

Use a build with the sprite sheet converter and embedded `std/sprites.ax`.
From this directory, set `$forge` to the path of your executable. The
included `art` directory lets you build immediately.

```powershell
# Set $forge to the full path to your copy of forge.exe.
& $forge build main.ax -O2 --opcodes stable --json
& $forge test build/main.nes --tests tests.json --headless --json
& $forge test build/main.nes --tests memory.json --headless --json
& $forge run build/main.nes
```

[main.ax](main.ax) contains the game logic, rendering and reset code.
The assembly block places the two pattern tables. The [47 checks](tests.json)
exercise a blocked move, a mid-step restart, both rings, a completed board,
a second restart, hidden sprite slots, stack limits and NMI timing.

## Rebuild from two PNGs

These commands use FORGE alone. Run them before the build to replace the
converted outputs or leave the first two out to check the existing files.

```powershell
& $forge assets source/workshop.png -o art --options source/workshop.json --json
& $forge assets source/actors.png -o art --options source/actors.json --json
& $forge assets source/workshop.png -o art --options source/workshop.json --verify --json
& $forge assets source/actors.png -o art --options source/actors.json --verify --json
```

The board artwork doubles as the collision map. Each 16 × 16 square
selects one background palette. Palette 0 is walkable, 1 is a ring and
2 or 3 blocks movement. `terrain` extracts the two bits from the
nametable's final 64 bytes. When editing [workshop.png](source/workshop.png),
use a color unique to the intended palette in every play square. Keep the
outer wall closed and the three start locations clear. A palette shared
by multiple squares cannot distinguish a wall from a floor on its own.

[actors.png](source/actors.png) holds twelve 16 × 16 poses in a four-column
grid. Frames 0–3 show the worker at rest, walking and blinking. Frames 4–7
show gems and their reflections. Frames 8–10 spell CLEAR! and 11 lights
a lens. `draw` subtracts consecutive little-endian offsets in `actors.idx`
to obtain the exact size of a counted metasprite. A four-part worker needs
17 bytes, a two-part sign needs nine and the one-part lens needs five.
The converter shares tile patterns across the whole sheet. One pose needs
at most two hardware sprites on a scanline. The two lenses and the full
sign together use eight on the same scanline. This scene has no room
for another sprite there.

| Converted asset | CHR bytes | PRG bytes | Shipped data in the cartridge |
|---|---:|---:|---|
| [Workshop](art/workshop.report.json) | 2,272 | 1,040 | 142 patterns, one nametable including attributes and a 16-byte palette |
| [Actors](art/actors.report.json) | 448 | 210 | 28 patterns, 168 bytes of poses, 26 bytes of offsets and a 16-byte palette |
| Total | 2,720 | 1,250 | Both PNGs fit with zero palette remaps |

The alternate `.map`, `.atr` and 12-page `.oam` snapshots are for tools
and testing. The game builds one OAM page in RAM. Shared patterns placed
at PPU addresses `$0000` and `$1000` let the player, gems and sign change
appearance without rewriting tiles. The complete NROM cartridge uses
4,744 of 32,768 PRG bytes, 2,720 of 8,192 CHR bytes, 140 zero-page bytes
including the 32-byte compiler reservation and 262 bytes of other RAM.
The iNES file occupies 40,976 bytes.
