# Cloudwake Views

This playable delivery game demonstrates how to build an MMC3 cartridge from a collection of complete pattern tables. Its 128 charts share 256 physical 1 KiB pages. The cartridge uses 512 KiB of PRG ROM, 256 KiB of CHR ROM, vertical mirroring and no battery.

## Start a game

Run `forge new Flight --example views` beside `forge.exe`. Enter the new project with `cd Flight`. The project already contains your editable `in.chr` and all generated files. If the executable lives in the parent folder, run these commands in PowerShell.

```powershell
..\forge.exe assets in.chr -o art --options options.json --verify
..\forge.exe build --deny-assumptions
..\forge.exe test --headless
..\forge.exe run
```

Use the arrows to choose a chart. Up and Down move eight charts, and Right Shift (Select) jumps 64. Press X (A) to launch or boost. Bring the plane to each of the three green parcels before the countdown ends. Each red mine takes three seconds. Z (B) returns to the map. Collect all 128 badges before reset.

## Replace a view

Each 8,192-byte view in `in.chr` holds background tiles first and sprite tiles second, in NES bitplane order. The first view starts at byte 0, the second at 8,192, and chart 065 at 524,288. To try an edit that still fits, replace a complete 2 KiB sky with a sky from another chart. The art fits exactly, so adding new unique pages may require removing some older ones. A view can reuse any previously packed sprite page or ordered background pair.

Regenerate after each edit with `..\forge.exe assets in.chr -o art --options options.json` and then repeat the commands above. Verification alone leaves the original files intact. `art/in.report.json` records the bank choices. In AXIOM, `vista_select` updates all six MMC3 windows at VBlank and restores the selection register. The chart-065 test checks the original bank IDs, colors and writes. Adjust those expectations in `tests.json` when changing the corresponding art.

This example packs a 1 MiB input because the charts reuse graphics. The hardware limit stays at 256 KiB of unique CHR ROM. Use `forge doc cartridges` to compare boards and `forge doc express` for a faster selector specialized for shared sprite pages.
