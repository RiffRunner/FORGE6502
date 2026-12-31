# Cloudwake Express

An original **mapper 4** game for a board with 512 KiB of PRG ROM, **256 KiB of CHR ROM** and vertical mirroring. Chart changes use two bank selectors. The NES continues displaying the previous chart while the game prepares the next one. The interrupt commits the new banks, colors and sprites during VBlank.

## Play

Pick up the three green parcels before time expires. Red mines cost three seconds. Each of the 128 routes earns a badge the first time you finish it. The badges last until reset.

| NES button | FORGE key | Action |
|---|---|---|
| D-pad | Arrows | Select a chart or steer. On the map, Up and Down jump eight charts. |
| Select | Right Shift | Jump 64 charts. From 001, jump to 065. |
| A | X | Launch, boost, retry or advance. |
| B | Z | Return to the map. |
| Start | Enter | Launch, retry or advance. |

## Build offline

From the directory with `forge.exe`, use

~~~powershell
.\forge.exe new AirMail --example express
.\forge.exe build AirMail --deny-assumptions
.\forge.exe test AirMail --headless --json
.\forge.exe run AirMail
~~~

If the project is already extracted, use `.` as the project argument in place of `AirMail` and skip `new`. The embedded template defaults to documented opcodes, O2 and iNES.

## Where the graphics live

`art/atlas.chr` contains 256 pages of 1,024 bytes each. The physical bank numbers in `art/banks.ax` are zero based.

| PPU address | Selector | CHR ROM pages | Use |
|---|---|---|---|
| `$0000–$07FF` | R0 | 0–127 | Choose one of 64 skies |
| `$0800–$0FFF` | R1 | 128–251 | Choose one of 62 shorelines |
| `$1000–$1FFF` | R2 through R5 | 252–255 | Aircraft, hazards, messages and indicators |

R0 and R1 each map an aligned 2 KiB pair. Enter the lower, even page of each pair. `skies`, `shores` and `planes` contain one selection per chart. For example, chart 001 chooses pages 0 and 128. Chart 065 chooses pages 92 and 180. The wide change in scenery needs only two bank values. The same palette and sprite commit handles changes from the map and from a successful delivery.

All 128 background combinations are distinct. Sky and shoreline patterns are shared between charts. This layout does not provide 512 KiB of independent CHR ROM. For a larger set of unique patterns use `forge new SkyMail --example cloudwake` with CHR RAM. The two cartridge modes require different programmer settings.

The primary source is `main.ax`. `flight.ax` contains controls, flight dynamics, collisions, awards and effects. `display.ax` builds the OAM image and publishes it from the interrupt handler. `art/map.nam` contains 960 tile references and 64 attribute bytes. `art/sprites.ax` names sprite patterns in the final four pages.

Test your cartridge configuration with the separate mapper 4 ROM diagnostic before relying on it. Back up existing game and save data before programming. These examples were validated with emulators. Hardware behavior on a particular cartridge revision remains unverified.
