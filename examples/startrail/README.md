# Startrail

Fly the blue ship through both rows of gold stars. Each pickup lights one lamp at the top. Red drones knock you back to the center, where the ship flashes briefly while protected. You keep the stars you collected. Clear the sky to win.

| Action | FORGE keyboard | Controller 1 |
| --- | --- | --- |
| Steer, including diagonals | Arrow keys | D-pad |
| Boost while held | X | A |
| Restart any time | Enter | Start |

The game starts immediately. For a quick first win, hold boost and fly up to the middle star, left, all the way right, down to the lower row, then left. Watch the two moving drones at the crossings.

## Make one change

Open `main.ax` and set `STARS_TO_WIN` to 3. Build and run again. Only the top row now appears. Try changing `FLY_SPEED` from 2 to 3 and `BOOST_SPEED` from 4 to 5. Speeds count pixels per update along each axis. The assertions below the settings catch out-of-range values.

Edit the four tiles of the ship in `tiles.chr`. They stay on screen while the exhaust animates independently. The first pattern table starts at byte 0. Use the fifth row of `PALETTE` in `main.ax` to change the ship's shades. Its four pixel indices select transparency, blue, turquoise or white.

| Top left | Top right |
| --- | --- |
| Tile 1 | Tile 2 |
| Tile 3 below it | Tile 4 below it |

Tiles 5–8 control the engine, 9–10 animate a star, 12–19 draw the two drone poses, and 32–58 hold message letters. The second pattern table starts at byte 4096. It supplies the sky, planets, compass and lettering for `scene.nam`. That file contains 960 tile IDs followed by 64 attribute bytes.

## Build offline

From this directory, use your local `forge.exe` in PowerShell. Replace the executable path with its location if needed.

```powershell
forge.exe build main.ax
forge.exe run build/main.nes
forge.exe test main.ax --json
```

The four tests cover the first frame, engine animation, control response, bounds, a drone hit, all six pickups, victory and restart. They describe the original settings. If you change speeds, goals or colors, adjust any steps that depend on them. For example, the six-star route in `tests.json` holds boost and each successive direction for 16, 24, 48, 32 and 48 updates.

## How it fits together

`nes_boot` prepares the hardware. `backdrop` uploads the nametable once with rendering disabled. Each turn waits for the last frame, reads the controller, calls `update` and `draw`, then publishes the sprite buffer. The NMI copies that buffer during VBlank. All gameplay is AXIOM. A few brief noise bursts mark collisions, pickups and victory.

This is an NTSC game with 32 KiB PRG ROM and 8 KiB CHR ROM. It uses no save memory. To try a 32 KiB MMC3 board, replace `mapper = nrom` with `mapper = mmc3` and rebuild. Keep both sizes unchanged. `select_pages` uses the fixed bank of `sky` to distinguish these two layouts, making the graphics pages linear on MMC3. The NROM path skips the register writes.
