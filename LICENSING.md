# FORGE6502 licenses

## Making and selling games

You choose the terms for your own original game. You can sell ROM downloads and physical cartridges, keep your source private, and use the included game code and artwork without paying royalties or giving FORGE6502 a credit. These permissions cover the original FORGE6502 materials identified below. Check the terms of any third-party material you add.

## Toolchain and documentation

Copyright (c) 2026 RiffRunner

The [MIT License](LICENSE) applies by default to the original FORGE6502 sources and documentation, including Studio, the AXIOM compiler, assembler, linker, debugger and original emulator code. Keep its copyright and permission notices when distributing copies or substantial portions of the toolchain. The game materials below have separate terms.

## Game code and runtime

RiffRunner releases the following original materials under the [BSD Zero Clause License](LICENSES/0BSD.txt) (0BSD).

- AXIOM modules in `stdlib/*.ax` and their embedded `std/` copies.
- Game source, tests, configurations, project notes and supporting data under `examples/`, plus the assembly example in `crates/forge-asm/examples/`. The artwork below has its own dedication.
- Game templates supplied by Studio, `forge new` and `forge init`, including code generated for the selected board.
- FORGE6502 runtime routines, initialization code, helper tables and other FORGE6502 code inserted into game assembly, objects or ROMs by the compiler or linker.

You may reuse these materials without including a FORGE6502 notice. This permission covers the parts FORGE6502 supplies. You keep your rights in the code and assets you create.

## Reusable graphics

RiffRunner dedicates the original reusable game artwork to the public domain under [CC0 1.0 Universal](LICENSES/CC0-1.0.txt), to the extent permitted by law. This includes the original game images in `examples/` and `crates/forge-cli/src/studio/art/`, tiles, sprites, palettes, maps and their encoded versions in example source and starter projects. You may copy, modify and sell these graphics without attribution.

## Third-party materials

Third-party materials retain their own licenses. See the [dependency notices](docs/third-party.txt), [Rust library notices](docs/rust-library.html.gz) and [TetaNES core notes](vendor/tetanes-core/FORGE.md). Keep applicable notices when redistributing the tools.

Read the project terms and full license texts offline in Studio's Guide tab under Licenses or with `forge doc license`. Run `forge doc notices` and `forge doc rust-notices` for dependency notices.
