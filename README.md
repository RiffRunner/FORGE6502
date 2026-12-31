# FORGE6502

Build NES games in **AXIOM** or 6502 assembly. The Windows app combines Studio, the compiler, an assembler and linker, a cartridge builder, an emulator, the Probe debugger, and a gameplay test runner. It also works from PowerShell and exposes a [JSON Lines interface](docs/protocol.md).

**[Download Preview 1 for Windows x64](https://github.com/RiffRunner/FORGE6502/releases/download/v0.1.0-preview.1/FORGE6502-Windows-x64.zip)** · [Coding agent quickstart](#start-a-game-with-a-coding-agent) · [First game](docs/start.md) · [Why AXIOM](#why-axiom-is-ai-centric) · [CC65 comparison](#how-many-cpu-cycles-did-the-axiom-port-save)

![Studio editing Startrail in AXIOM, with the game preview, cartridge usage and free RAM beside the source](docs/screenshots/studio-code.png)

This engineering preview focuses on NTSC. Verify hardware-sensitive code on your target board before relying on its timing.

<details>
<summary><strong>More Studio screenshots</strong> · project picker, tile editor, scene editor and gameplay tests</summary>

| Start a game | Edit an 8×8 tile |
| --- | --- |
| [![MMC3 starter and playable example projects](docs/screenshots/home.png)](docs/screenshots/home.png) | [![Editing one of Startrail’s ship tiles and previewing the result](docs/screenshots/studio-tiles.png)](docs/screenshots/studio-tiles.png) |
| **Paint a background** | **Check gameplay** |
| [![Startrail’s nametable, tile picker and color groups](docs/screenshots/studio-scene.png)](docs/screenshots/studio-scene.png) | [![A headless test checking ship coordinates, sprites and palette memory](docs/screenshots/studio-tests.png)](docs/screenshots/studio-tests.png) |

</details>

## Start a game with a coding agent

1. Extract `forge.exe` into a folder where you can create projects. Open PowerShell in that folder and run the command below to create a playable MMC3 game.

   ```powershell
   .\forge.exe new "My Game" --example mmc3
   ```

2. Open **My Game** as the working folder in Codex or another coding agent. Start a fresh session with access to the project files and PowerShell. The prompt uses `..\forge.exe` because the executable is one folder above the game. If you already have a project elsewhere, substitute the path to your executable and adapt the goal to your game.
3. **Copy this prompt** into the session. Replace the second paragraph with your own feature idea whenever you're ready.

```text
This folder contains my NES game. Edit it in AXIOM (.ax) using FORGE6502.

Add a recenter control to the MMC3 starter. Pressing Start should return
the ship to (120, 112) once, even if a direction is held. On the next frame
the ship can move again while Start is held. Keep the current speed and color.

Read Forge.toml, main.ax, README.md and tests.json first. Preserve my other
edits, the NTSC cartridge layout and the existing A and B controls.
Use PowerShell from the game folder. Learn the syntax and library calls
from the installed compiler before writing code.

..\forge.exe context --compact --max-tokens 2000
..\forge.exe doc axiom
..\forge.exe doc mmc3
..\forge.exe doc std/nes.ax
..\forge.exe doc std/mmc3.ax
..\forge.exe doc tests

Run the existing tests first. Add a regression test in tests.json that
fails before the change. Implement the feature in main.ax, then run

..\forge.exe check --json
..\forge.exe build --json
..\forge.exe test --headless --json

Fix any regressions without weakening the original tests. Report the
changed files, ROM path, test results and how I can try it in Studio.
```

**Try it yourself.** From PowerShell inside `My Game`, run `..\forge.exe studio .` and press **F5**. Move away from the center, then hold **Enter** (NES Start) and **Right** together. The ship should snap to the center once and keep flying right. Press **Esc** to return to Studio and **F7** to rerun the tests.

## Why AXIOM is AI-centric

AXIOM lets an AI coding agent write NES hardware constraints directly into the game source. When the agent changes a routine, the compiler can check those constraints again. This gives the agent a concrete way to tell whether an edit still fits the hardware.

For example, the [NES library](stdlib/nes.ax) packs the four directions into the low bits of a controller byte. This small program isolates the operation that extracts them.

```ax
target nes { mapper = nrom region = ntsc prg = 32KiB chr = 8KiB }
zp buttons: u8 = 0
@range(0,15) zp directions: u8 = 0

@cycles(max=32) @clobber(a,flags)
fn decode_pad() {
    directions = buttons & $0F
}

@reset fn boot() {
    decode_pad()
    loop {}
}
```

Both bytes live in zero page. The result must fit in 0–15, and the routine may change the accumulator and processor flags. Save this as `pad.ax` and run `forge build pad.ax --json`. Preview 1 reports a conservative bound of **14 cycles** for `decode_pad`. Change the budget to `max=4` and the build fails with [E0162](docs/diagnostics.md). An agent can use that result to revise the code without guessing at the cost of the generated 6502 instructions.

The same approach works across an entire game. From the repository root, with `forge` on your path, try these commands.

```powershell
forge context examples/startrail --compact --max-tokens 1000
forge build examples/startrail --json
forge test examples/startrail --headless --json
```

The agent can recover project context, inspect memory use, then replay [Startrail’s tests](examples/startrail/tests.json) to check player movement and actual sprite memory. For repeated edits, [`forge serve --stdio`](docs/protocol.md) keeps a session open for builds, controller input, stepping and memory inspection. The AI agent runs separately. FORGE6502 works offline without an AI account.

## How many CPU cycles did the AXIOM port save?

In an NTSC MMC3 RPG benchmark, the AXIOM rewrite used **36% fewer CPU cycles for VBlank interrupt work** and **91–92% fewer for ordinary game logic**. These are measurements of one game port. The rewrite also changed the libraries, renderer and interrupt handler, so the results include those improvements.

| CPU cycles, lower is better | CC65 C `-Oirs` | AXIOM `-O2`, stable opcodes | Fewer cycles |
| --- | ---: | ---: | ---: |
| Mean interrupt work per VBlank wait, 564 updates | 1,194.4 | 763.5 | 36.08% |
| Mean game logic outside waits, 563 ordinary updates | 19,927.2 | 1,751.5 | 91.21% |
| Mean interrupt work per wait, 2,372-update stress run | 1,242.3 | 791.2 | 36.31% |
| Mean game logic outside waits, same stress run | 19,357.6 | 1,500.2 | 92.25% |
| Most expensive single interrupt across both runs | 1,555 | 975 | 37.30% |

On the busiest observed interrupt, the port freed **580 CPU cycles**. That gives a game more time for sprite and background transfers during VBlank. The display still runs at the same NTSC refresh rate.

<details>
<summary>Measurement method, totals and limitations</summary>

Mesen 2.1.1 recorded the original C build and an all-AXIOM port of the active map with the music player idle. The comparison pairs logical updates across the two cartridges. These are historical emulator results from a separate benchmark project. The benchmark ROMs and source are outside this repository.

- Each wait counts all interrupt service from entry through return, including sprite DMA. Five C waits in the stress run required two interrupts. Total service fell from 673,663 to 430,626 cycles in the short run and from 2,946,809 to 1,876,749 in the stress run.
- Foreground work excludes waits and interrupts. The short run excludes one portal transition from the ordinary update average. Including waits, that transition took 5,467,467 cycles in C and 1,639,706 in AXIOM.
- An earlier AXIOM port that retained the original native runtime averaged 1,194.3 interrupt cycles per wait versus 1,194.4 in C. Most of the VBlank savings came from changing how the game services interrupts.
- The original C build and the port matched 560 of 564 pictures and 2,348 of 2,372 stress pictures. The C camera moved one frame ahead of the sprites on the differing frames. A separate C build with corrected camera timing matched all 2,936 pictures. Its timings are excluded from the table.

</details>

## Games created with FORGE6502 are yours

You can sell ROMs and physical cartridges, keep your game source private and use the included templates without royalties or mandatory FORGE6502 credits. You choose the license for your own work. Third-party materials keep their own terms.

The original tools and documentation use [MIT](LICENSE). The AXIOM libraries, runtime and game code use [0BSD](LICENSES/0BSD.txt). Original reusable game graphics are dedicated under [CC0 1.0](LICENSES/CC0-1.0.txt). See [what each license covers](LICENSING.md) or run `forge doc license` offline.

## Use the Windows app

If you downloaded a Windows release archive, extract `forge.exe` and open it. The executable includes the manuals, libraries and starter projects. It runs offline. Rust and other development tools are only needed when building FORGE6502 itself.

1. Choose **Blank canvas** for a small NROM game or **MMC3 Starter → Choose folder** for 512 KiB PRG ROM, 256 KiB CHR ROM and two switchable 8 KiB PRG banks.
2. Choose an empty folder or name a new subfolder. From another project, use **Ctrl+N** to return to the start screen.
3. Press **F5** to build and play. Use the arrows to move. In MMC3 Starter, X switches speed and Z switches color. Press **Esc** to return to Studio.
4. Edit `main.ax`, use **F7** to run the game's tests, and use **Ctrl+B** to build `build\main.nes`. **F6** opens Probe.

[First-game guide](docs/start.md) · [AXIOM reference](docs/axiom.md) · [Hardware libraries](stdlib/README.md) · [MMC3 starter](examples/mmc3-two-windows/README.md) · [Command reference](docs/cli.md)

## Build the toolchain

On 64-bit Windows, install [stable Rust](https://rust-lang.org/tools/install/) with the x64 MSVC toolchain and Visual Studio C++ Build Tools including the Windows SDK. Rust 1.95.0 was used for the preview. Start in the repository root.

~~~powershell
cargo build --locked --release -p forge-cli
$forge = (Resolve-Path .\target\release\forge.exe).Path
& $forge version --json
& $forge studio
~~~

Cargo downloads the dependencies recorded in `Cargo.lock` on the first build. With those dependencies cached, add `--offline` to the Cargo command. The modified TetaNES core and the source assets embedded at compile time are included here. You do not need Git submodules, a separate assembler, emulator, ROM collection, or any generated build files.

## Make a game from PowerShell

Use the same `$forge` variable as above, or point it to a downloaded copy of `forge.exe`. Choose a new project path.

~~~powershell
& $forge new "My Game" --example mmc3
& $forge build "My Game" --json
& $forge test "My Game" --headless --json
& $forge run "My Game"
~~~

The unchanged MMC3 starter includes three tests with 49 checks. Try `& $forge doc axiom` for the language manual and `& $forge doc std/mmc3.ax` for the bank-switching library source.

## Check a build

~~~powershell
cargo test --locked --workspace
& $forge verify --all --json
& $forge profile "My Game" --phase all --frames 120 --strict --json
~~~

The workspace includes self-contained tests for the CPU, assembler, compiler, emulator, assets and CLI. The JSON files shipped with the starters become the game's editable [test suite](docs/tests.md). Some AXIOM programs under `examples/` also supply `forge verify`. Keep the embedded resources in the source tree for compilation. See the [NTSC guide](docs/ntsc.md) for the scope of the timing checks.

## Components and notices

The six Rust crates are under `crates/`. The source distribution includes a [modified TetaNES core](vendor/tetanes-core/FORGE.md) with its [MIT](vendor/tetanes-core/LICENSE-MIT) and [Apache 2.0](vendor/tetanes-core/LICENSE-APACHE) license texts. The Windows build includes [third-party notices](docs/third-party.txt) and Rust library notices. Read them offline with `forge doc notices` and `forge doc rust-notices`. These notices apply to the corresponding dependencies.
