# MMC3 starter   /   512 KiB PRG + 256 KiB CHR

In Studio press **Ctrl+N** and choose **MMC3 Starter → Choose folder**. Select an empty folder for your game. If it already contains files, enter a new subfolder name and click **Create project**. The project opens automatically. To reopen it later, press Ctrl+O and select main.ax or Forge.toml.

Press **F5** to build and play. Esc closes the player. **F7** runs 3 tests with 49 checks. Ctrl+B builds build\main.nes. The Tiles and Scene tabs edit the ship and background.

From PowerShell, run `.\forge.exe new "My Game" --example mmc3`. Use `init` in place of `new` to use an existing empty directory.

## Try the two windows

- Move with the arrows. The ship starts blue and moves two pixels per frame.
- Tap X (NES A) to switch speed between 2 and 4 pixels per frame.
- Tap Z (NES B) to switch the ship between blue and gold.
- Press both to change both at once. Hold either button and it changes only once.

## PRG mode 0

The 512 KiB PRG ROM has 64 physical banks of 8 KiB each, numbered 0 to 63. Four windows are visible at once.

| CPU range | Selection | Demo |
| --- | --- | --- |
| $8000-$9FFF | R6, switchable | 0 or 60, speed |
| $A000-$BFFF | R7, switchable | 1 or 61, color |
| $C000-$DFFF | Fixed bank 62 | Background map |
| $E000-$FFFF | Fixed bank 63 | Code, reset and interrupts |

In main.ax, mmc3_init(64, 256) runs before video is enabled. It selects PRG banks 0 and 1. The arguments count 8 KiB PRG banks and 1 KiB CHR pages.

To change either mapping from fixed code, call mmc3_prg_8000(bank) or mmc3_prg_a000(bank). Use bankof(name) to get a placed record's bank. An @bank declaration places the bytes. It does not switch the hardware when you read them. Keep a record mapped until the last read. Do not switch out code under execution or its return site.

For your own game, replace the four demo records in main.ax with level or actor data and change choose_banks(). It is fine to use banks 2 through 59. Keep the code that changes banks in fixed ROM. Update tests.json when changing the rules.

## Graphics

The cartridge reserves 256 KiB CHR ROM. The first 8 KiB, loaded from tiles.chr, are visible at startup. Studio's Tiles and Scene tabs edit that initial set and the 32 by 30 tile background. The other 248 KiB are available for more graphics.

For another 8 KiB set, put a file named more.chr beside main.ax and add this top-level declaration.

~~~text
chr(8, 0) = incbin("more.chr")
~~~

Select CHR pages separately from the PRG windows. To display that set at startup, call mmc3_chr(0, 8), mmc3_chr(1, 10), mmc3_chr(2, 12), mmc3_chr(3, 13), mmc3_chr(4, 14) and mmc3_chr(5, 15) after mmc3_init and before video is enabled. R0 and R1 each cover a 2 KiB pair. R2 through R5 each cover 1 KiB.

## Cartridge

NTSC, standard MMC3, iNES mapper 4, vertical mirroring, no battery save. The project uses no cartridge RAM. The physical cartridge has not been tested. The board size check and emulator results do not verify an actual programmed cartridge.
