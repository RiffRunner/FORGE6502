# FORGE6502

Build NES games in **AXIOM** or 6502 assembly. The Windows app combines Studio, the compiler, an assembler and linker, a cartridge builder, an emulator, the Probe debugger, and a gameplay test runner. It also works from PowerShell and exposes a [JSON Lines interface](docs/protocol.md).

This is an engineering preview for Windows x64, focused on NTSC. Emulator checks cover the configurations and inputs exercised. Verify hardware-sensitive code on the intended board before relying on its timing.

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
