# Cloudwake · Sky Mail

A small original flight game and an editable AXIOM example for **mapper 4**.
The attached game uses **512 KiB of PRG ROM and 8 KiB of CHR RAM**.
It displays 128 different island panoramas. The full background set
contains 524,288 uncompressed bytes. Select moves between logical halves.
The physical CHR ROM is unused.

## Play

Collect the three green parcels before the 20-second counter expires.
Red hazards cost three seconds. The plane flashes briefly after a hit.
An awarded route keeps its badge until reset. Completing the same route
twice counts once.

| On the map | In flight |
|---|---|
| Left and right move one chart. | The D-pad steers the plane. |
| Up and down move eight charts. | Hold A for double speed. |
| Select jumps 64 charts, including 001 ↔ 065. | B returns to the map. |
| A or Start launches. | A or Start advances on success or retries on timeout. |

## Rebuild offline

The only development executable needed is `forge.exe`. To create a fresh
project from the embedded example, run the following from its directory.

~~~powershell
.\forge.exe new MyCloudwake --example cloudwake
.\forge.exe run MyCloudwake
~~~

If the project is already extracted, work from the project directory.
The commands below assume `forge.exe` is in that directory. Use its path
if you keep a single copy elsewhere.

~~~powershell
.\forge.exe assets horizon.chr --options options.json -o assets --verify --json
.\forge.exe build main.ax -O2 --opcodes official --deny-assumptions -o build/main.nes
.\forge.exe test build/main.nes --tests tests.json --headless --json
.\forge.exe run build/main.nes
~~~

After changing `horizon.chr` or the packing settings, repeat the first
command **without** `--verify` to regenerate the page banks, directory,
AXIOM declarations and placement report. Repeat with `--verify` to
check every output without writing. Then rebuild the game.

## Editing the game

* `main.ax` handles startup and the display-off transition.
* `flight.ax` defines movement, scoring, route changes and short APU effects.
* `display.ax` prepares OAM and colors. A bounded interrupt publishes each frame.
* `art/sprites.ax` names tiles in `art/sprites.chr`. The first 4 KiB of
  pattern RAM hold scenery. The second half holds sprites and lettering.
* `art/map.nam` is a 32 × 30 nametable followed by 64 attribute bytes.
* `horizon.chr` has 128 consecutive 4 KiB scenes. Each has 256 8×8 tiles
  in standard NES planar order. Tiles 0–31 form a set of sky, trim and
  water patterns. Tiles 32–255 draw seven rows of the full-width horizon.
* `assets/horizon.report.json` lists per-page encodings and addresses.
* `tests.json` drives the real controller ports and checks the page
  boundary, flight, collisions, a delivery, timer, restart and reset.

A map loads four pages in forced blank. Page `4 × (map − 1) + slot` goes
to PPU address `1024 × slot` for slots 0 through 3. The directory lives
in fixed bank 62, the program in bank 63. Each upload temporarily maps a
stream at `$8000` and then restores the previous mapping. The game keeps
NMI and rendering off for the transfer and uses no DMC. It does not write
battery-backed RAM.

## Real cartridges

Target a standard MMC3 with vertical mirroring, 512 KiB PRG and writable
8 KiB CHR RAM. The iNES header requests mapper 4 and zero CHR ROM.
Check board and programmer support for this configuration, and back up
the existing game and saves before programming. A separate MMC3 board
test called `ram.nes` should show A2. No physical cartridge was flashed
or validated during development.

The game has no way to select the top 256 KiB of a 512 KiB CHR ROM
through the ordinary mapper 4 registers. This is a software graphics
library stored alongside the program. Type `forge doc cartridges` for
standard mapper capacities, or `forge doc stdlib` for the transfer rules.
