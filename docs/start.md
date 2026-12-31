# FORGE6502   /   Your first NTSC game

Start with a new folder and a local copy of forge.exe. Windows may put the program in a read-only ZIP view. Extract it before starting. No installer or internet connection is needed.

## Open Studio

Double-click forge.exe or type .\forge.exe studio in PowerShell. Choose a starter to make an editable copy. Press Ctrl+N to return to this screen. Open an existing game with Ctrl+O and select its main.ax or Forge.toml.

**MMC3 Starter** gives you an NTSC game with 512 KiB PRG ROM, 256 KiB CHR ROM and two switchable 8 KiB PRG banks. Click **Choose folder** at the top or press 5. Select or create an empty folder. If you select a folder with files in it, enter a new subfolder name and click **Create project**. Studio opens your game automatically. Cancel either dialog to go back. Press F5, move with the arrows, tap X to change speed and Z to change color. Press Esc and then F7 to run 49 checks. See Guide for the bank layout.

Choose **Blank canvas** for a ship in an empty room or **Startrail** for a complete arcade game. Select the Startrail board before creating a project. Change STARS_TO_WIN from 6 to 3 to see the first row by itself. Press F5 to try it. Return that number to 6 before running the original tests.

1. Press F5 to build and play. Arrow keys move. X is A, Z is B, Enter is Start and right Shift is Select. Esc closes the player. Tab opens Probe.
2. Change one constant in main.ax. Press Ctrl+B to save and build. Check the preview and ROM path. Press F5 again.
3. Try the Tiles tab on a project with a .chr file. Select a tile, pick a color index, paint and build again. The preview uses game colors. Tiles use a four-color editing palette.
4. Use Scene in MMC3 Starter, Startrail or Blank canvas to paint a background. Choose a tile on the right, then click or drag on the left. Right-click a cell to pick its tile and color group. The Colors tool applies a palette to a 2 by 2 group of tiles. Grid shows the affected cells. Gameplay and collisions stay in the code.
5. Run Test after changing game rules. Update tests.json when you deliberately change expected behavior. Keep a regression test for each bug you fix.
6. Want to inspect memory? Debug opens Probe paused. F11 steps one instruction. Space resumes. F1 lists the controls.

Press Ctrl+S to save, Ctrl+B to build, F5 to play, F6 to debug and F7 to test. Ctrl+1 through Ctrl+5 select Code, Tiles, Scene, Tests and Guide when available. Click the current filename to switch files. A star marks unsaved changes. The preview is frame 32 of the last build. If another editor changes a file, use Reload. Saving checks for conflicting changes. Builds and tests save edited files. The Guide tab contains project notes and reference manuals.

The tile editor stores palette indices 0–3. Press 1 through 4 to select an index. Right-click erases. Use the arrow keys to select tiles. The first page holds sprites and the second holds the background. Scene reads a 1 KiB scene.nam with a single 8 KiB tiles.chr. All drawing tools edit the project copy.

The ROM is in your project's build folder, usually build\main.nes. Keep the .ax files, Forge.toml, tests and assets. Copy just the .nes to another emulator. Back up battery saves before trying a programmable board. Board configuration and mirroring must match the game.

## Selling a game

You can sell the ROM or a physical cartridge and keep your source private. The included game code and runtime use 0BSD. Original game graphics use CC0 1.0. No FORGE6502 credit or royalty is required for your game. Check the terms of any assets or code you add. Select Licenses in Guide or run `forge doc license` to read the terms offline.

## PowerShell

Start in the folder containing forge.exe. These are independent commands. Put quotes around paths containing spaces.

~~~powershell
$forge = (Resolve-Path .\forge.exe).Path
& $forge new "My Game" --example startrail
& $forge build "My Game"
& $forge test "My Game" --headless
& $forge run "My Game"
& $forge debug "My Game"
~~~

For the full-size starter, run `.\forge.exe new "My MMC3 Game" --example mmc3`. Use `.\forge.exe doc mmc3` for controls and bank selection.

Other starting points are `--example canvas` for an empty room, `--example glass` for a puzzle with editable art, `--example lumen` for a catch game with inline graphics or `--example express` for MMC3 with banked graphics. For a small mapper 4 game use `--example startrail --mapper mmc3`. Express uses 512 KiB PRG and 256 KiB CHR. The Lite MMC3 profile cannot select a second 256 KiB half of CHR ROM.

## AXIOM essentials

Read the top of main.ax to see the cartridge layout. All constants and variables have explicit widths. `zp` places frequently used variables in zero page. `ram` reserves ordinary memory. `const` is known at build time. `rom` is data on the cartridge.

~~~text
const speed: u8 = 2
zp player_x: u8 = 120

fn walk_right() {
    if player_x < 232 {
        player_x +%= speed
    }
}
~~~

Call walk_right() from the part of the game that handles Right. `+%=` wraps at 256. `+|=` stops at 255. A new direction can be an `else` branch if the two moves must be mutually exclusive. Tick a game once per frame. Keep long computations in foreground logic. Publish sprite data to the NMI handler only after writing all parts.

A test can send input and check the result from RAM. Put a case like this in tests.json after defining player_x and connecting input to walk_right().

~~~json
[{"name":"Right moves","steps":[
  {"frames":90},
  {"let":{"before":"player_x"}},
  {"hold":"right","frames":4},
  {"expect":"player_x > @before"}
]}]
~~~

## Working with an AI coding assistant

Give the assistant your project directory, the path to forge.exe and the change you want. Ask it to keep the game in AXIOM, run these checks and tell you exactly which inputs were tested.

~~~powershell
& $forge context "My Game" --max-tokens 1800
& $forge check "My Game" --json
& $forge test "My Game" --headless --json
& $forge analyze "My Game" --ai --compact
& $forge profile "My Game" --frames 120 --json -o timing.json
~~~

Run `forge doc axiom` for the language, `forge doc stdlib` for hardware routines, `forge doc assets` for importing PNGs, `forge doc ntsc` for timing, `forge doc tests` for test steps and `forge doc cli` for all commands. The manuals are inside the executable.

## Recovering from a problem

If a build fails, read the first error and check the indicated line and the line above it. The previous ROM may still be on disk. Build successfully before trying it. If an external editor changed an open file, preserve your other edits before reopening. A saved game lives separately from the ROM. If a window does not open, run `forge run "My Game" --headless --frames 90 --screenshot test.png` to check whether it boots. The Windows release is an engineering preview. Keep a separate copy of work you care about.
