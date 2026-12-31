# Cloudwake Views with foreground preparation

Fly between three green parcels before time runs out. Each red mine costs three seconds. Use the arrow keys for the map and flight, X for takeoff and boost, Z for the map and Right Shift to jump 64 charts. Each of the 128 deliveries earns a badge. Reset clears them.

## Try it with forge.exe alone

~~~powershell
.\forge.exe new Crossing --example views-staged
.\forge.exe build Crossing --deny-assumptions
.\forge.exe test Crossing --headless
.\forge.exe run Crossing
~~~

Inside an existing project, omit `new`. Pass `.` in place of `Crossing` and adjust the path to `forge.exe`. This game uses ordinary MMC3 with vertical mirroring, 512 KiB PRG ROM, 256 KiB CHR ROM and no battery.

## What runs during VBlank

The 128 full pattern windows in `in.chr` share their sprite patterns and repeat many backgrounds. The generated code in `art/in.direct.ax` gives the foreground and interrupt separate jobs.

1. `vista_init()` installs the complete first view before NMI and rendering. Four 1 KiB sprite banks stay mapped for the game.
2. `vista_stage(chart)` looks up two 2 KiB background banks after all button inputs have been processed. Right and Down together select chart 010 from 001. Only the final choice enters the queue. `nes_publish()` signals that colors, banks and sprites are ready together.
3. `vista_commit()` writes R0 and R1 and restores the current selector. This takes five mapper writes. An empty or incomplete submission makes no writes. Call it only after `nes_nmi_begin()` accepts the frame.

The queue uses three bytes of zero page. Do not modify the six CHR registers from other code. Keep the mapper in mode 0. If the game must share those registers, `forge new Flight --example views` demonstrates the full 13-write selector.

## Edit the graphics

From inside the project folder, replace any of the 8,192-byte views in `in.chr`. The first 4 KiB supply the background and the second 4 KiB supply the sprites. Repack and verify with the commands below.

~~~powershell
..\forge.exe assets in.chr --options options.json -o art
..\forge.exe assets in.chr --options options.json -o art --verify
..\forge.exe build . --deny-assumptions
~~~

The input totals 1 MiB. Sharing identical graphics makes it fit. All physical pages are in use, so allocate new artwork by freeing old patterns first. The report records `variable_slots`, `staged_zp_bytes` and `selector_writes`. Changes to shared graphics may change these counts. Review the chart-specific checks in `tests.json` and the measured NMI budget after an edit.
