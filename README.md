<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
    <img src="docs/logo-light.svg" width="400" alt="unrepack logo: a green tile with three white layers, the top one lifting off">
  </picture>
</p>

<h1 align="center">unrepack</h1>

<h3 align="center">Unpack game repacks without their installer</h3>

<p align="center">
  <a href="https://github.com/ArekatlaNishanthchowdary/unrepack/releases/latest"><img src="https://img.shields.io/github/v/release/ArekatlaNishanthchowdary/unrepack?style=for-the-badge&label=release&color=1f6feb" alt="Latest release" /></a>
  <a href="#license"><img src="docs/badges/license.svg" alt="MIT or Apache-2.0 licensed, except src/builtin.rs and src/tornado.rs" /></a>
  <a href="https://github.com/ArekatlaNishanthchowdary/unrepack/releases"><img src="https://img.shields.io/github/downloads/ArekatlaNishanthchowdary/unrepack/total?style=for-the-badge&label=downloads&color=3fb950" alt="Downloads" /></a>
  <a href="https://github.com/sponsors/ArekatlaNishanthchowdary"><img src="docs/badges/sponsor.svg" alt="Sponsor on GitHub" /></a>
  <a href="https://github.com/ArekatlaNishanthchowdary/unrepack/actions/workflows/ci.yml"><img src="https://github.com/ArekatlaNishanthchowdary/unrepack/actions/workflows/ci.yml/badge.svg?branch=master" alt="CI status" /></a>
  <img src="docs/badges/platform.svg" alt="Windows only" />
</p>

<h4 align="center">
  <a href="https://github.com/ArekatlaNishanthchowdary/unrepack/releases/latest">Download</a> ·
  <a href="#usage">Usage</a> ·
  <a href="#status">Status</a> ·
  <a href="#is-unrepack-safe">Safety</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#build-and-test">Build</a> ·
  <a href="#license">License</a> ·
  <a href="#sponsor">Sponsor</a>
</h4>

<p align="center">
  <img src="docs/intro.gif" width="960" alt="A repack's data file, drawn as a stack of grey layers, peels away one layer at a time; each layer unpacks into files that stack up as the game, while a drive-usage bar grows only to the game's size and never reaches the repack-plus-game line an installer would need.">
</p>

<p align="center">
  The repack can give its space back while it is read, so the repack and the game<br>
  never have to fit on the disk <em>together</em>.
</p>

unrepack is a free, open-source app and command line tool for Windows. It extracts the data files of game repacks built on FreeArc, such as DODI and FitGirl repacks, straight into a game folder. It checks every file's CRC as it goes. It does not run the installer, so there is no installer UI, registry editing or redistributable setup. When the installer does more than unpack, such as rebuilding game files from pieces afterwards, unrepack reads those steps from the installer's script and follows them (see [Setup's install steps](#setups-install-steps)). Games that come as plain ZIP files work too (see [Zipped games](#zipped-games)).

A repack's installer needs room for the repack **and** the whole game at once. Crusader Kings III [DODI Repack] is 6.05 GB packed and 19.87 GB installed, so it needs about 26 GB of disk. With `--free-as-read`, unrepack needs 13.94 GB. It gives each data file's bytes back to the disk as they are decoded, so the space the repack frees holds the game files that follow. While the disk has room to spare, it keeps the block being decoded whole, so that a stopped run can go on from it.

## Usage

### Download

Get `unrepack-<version>-windows-x64.zip` from [the latest release](https://github.com/ArekatlaNishanthchowdary/unrepack/releases/latest) and unzip it anywhere. It holds the ready-to-run programs, `unrepack-gui.exe`, `unrepack.exe` and `unrepack-clshost.exe`, so you don't need the source code or Rust. The `.sha256` file next to it is the zip's SHA-256, to check the download with `Get-FileHash <zip>` in PowerShell.

### The app

Run `unrepack-gui.exe` as administrator; the repacks' decoders don't work without it. Pick the repack folder and where to install. If the repack offers languages or extras (movies, artwork, soundtracks), tick the ones you want, as in the installer: English starts ticked and the other languages don't. The decoders are read out of the repack's `Setup.exe`, so their folder can stay empty. Then choose what happens to the repack and press **Check space** or **Unpack**. The app runs `unrepack.exe` next to it and shows its progress and log, so it does exactly what the command line does, with the same checks. It asks before any mode that deletes or frees the repack, and before stopping a run that would lose it.

When the game is unpacked, **Open install folder** opens it. If the repack's `Setup.exe` says where the game's .exe is, **Show the game's .exe** selects it in Explorer and **Create desktop shortcut** makes a shortcut to it, named as Setup names it; an existing shortcut of that name that points elsewhere is left alone and the new one is "Name (2)". Without that, the largest .exe that is not an installer or helper is offered, and the buttons say it is a guess. The app has no button to start the game: it often runs as administrator, and the game would too.

Keep `unrepack-gui.exe`, `unrepack.exe` and `unrepack-clshost.exe` in the same folder.

### Updates

The app checks github.com when it starts and updates itself to the newest published release, after checking the download's SHA-256. If you have already begun choosing a repack, it asks first instead. It never updates during an unpacking. Set the environment variable `UNREPACK_NO_UPDATE` to turn the check off.

On the command line nothing happens by itself. `unrepack update` installs the newest release, and `unrepack update --check` only says whether there is one. These are the only commands that use the network.

Versions before 0.3.2 can't update themselves: download the newest release once by hand.

The SHA-256 comes from the same release as the download. It catches a damaged or cut-off download. It does not protect against someone who has taken over the GitHub account; only signing the release would.

### See whether it fits

```bash
unrepack extract "Game [DODI Repack]" -o "D:\Games\Game" --check --free-as-read
```

`--check` reads every data file's index and the disk's free space, and changes nothing.

### Extract

```bash
unrepack extract "Game [DODI Repack]" -o "D:\Games\Game"                  # keep the repack
unrepack extract "Game [DODI Repack]" -o "D:\Games\Game" --delete-each    # delete each data file once it's out
unrepack extract "Game [DODI Repack]" -o "D:\Games\Game" --free-as-read   # free the repack while reading it
unrepack list "Game [DODI Repack]\data1.doi"                                # what's inside
unrepack parts "Game [DODI Repack]"                                         # which data files are languages or extras
unrepack decoders "Game [DODI Repack]\Setup.exe" -o <folder>               # copy the decoders out
unrepack check "D:\Games\Game"                                             # check a finished FitGirl game against its MD5 list
```

The input can be a repack folder (every FreeArc data file in it is used) or one or more data files.

When it finishes, unrepack says where the game's .exe is, as one line on stdout: `game: <path>` when `Setup.exe` declares a shortcut to an .exe in the game folder (the desktop one first, then the Start menu one; uninstallers, redistributables and shortcuts that take a setting Setup only knows at install time are left out), or `game (a guess): <path>`, up to three, when it declares none. The path is followed by tab, parameters, tab, working folder and tab, the shortcut's name when Setup gives them. Nothing is started.

### Check the finished game

A FitGirl repack puts an MD5 list of the game's files in `_Redist\fitgirl.md5`, and some games one more per language beside it. After a run that followed Setup's steps, unrepack checks the game against the lists Setup put there, as the last thing it does, after the `done:` line:

```bash
unrepack check "D:\Games\Game"
```

does the same later, on any game folder with a list in `_Redist`; it only reads, and takes minutes for a big game (about 650 MB/s on one disk, so around 4 minutes for 150 GB). It says `all N files match the repack's MD5 list`, or names each file that doesn't, `damaged: <path>` or `missing: <path>` (the first 20, then "and K more"), and exits with an error. A file it can't read counts as damaged and the rest are still checked. After an extraction that error says the game was unpacked but may not work. A list that names a path outside the game folder is refused. A repack without a list (DODI, ZIPs) isn't checked.

### Languages and extras

Repacks put each language and each extra in a data file of its own, and the installer asks which to install. `unrepack parts` sorts a folder's data files by name: DODI's `data<N>` and FitGirl's `fg-<N>` always install, language packs (`English.doi`, `fg-selective-french.bin`) are languages, and anything else is an extra. To choose, name the data files you want:

```bash
unrepack extract "Game [DODI Repack]\data1.doi" "Game [DODI Repack]\data2.doi" "Game [DODI Repack]\English.doi" -o "D:\Games\Game"
```

Language packs often hold the same file, such as `sound\desktop.ini`. As with the installer, the copy from the data file named later is kept, and unrepack says which. The sorting goes by file names alone. The installer's own choices and defaults are in its compiled script, which unrepack reads only for its install steps.

### Setup's install steps

Some repacks need more than unpacking. A FitGirl installer can unpack its own tools first, extract the data files in an order of its choosing, then run commands that rebuild game files from stored pieces, edit `.ini` files and delete what's left. unrepack reads those steps out of the compiled script in `Setup.exe` (Inno Setup 5.5) and does them in Setup's order. When the script only unpacks the data files, unrepack extracts them by name as usual.

- **Commands run as Setup runs them**, in the game folder or Setup's temp folder, and their output goes to the log. A non-zero exit code is logged, not fatal, because Setup ignores it too: FitGirl's batch scripts delete themselves as their last line, which `cmd` reports as an error.
- **A batch script Setup starts without waiting runs after the next unpack.** FitGirl's patch script loops until the data file being unpacked has written the files it patches. unrepack runs it once that unpack is done.
- **Each rebuilt file must exist afterwards.** Setup names the file each rebuild step makes. If one is missing when the steps finish, the run fails and says the game folder is incomplete.
- **Setup's own files go in the game folder**, for the components being installed only: FitGirl's `_Redist` folder with its MD5 list and one hash list per language. If one of them has the same name as a file in the data files, unrepack refuses to run rather than guess.
- **Steps behind a wizard checkbox are left out**, such as low-RAM modes. So are registry entries and redistributables. DODI's copies of its uninstaller's images into `Uninstall\`, its DirectX installer under `Redist\` and its "shut down when done" box are skipped too: they leave the game files alone. Install DirectX yourself if the game asks for it.
- **Freeing the repack works with Setup's steps too**, unless one of Setup's commands or scripts may read the repack later. Then `--free-as-read`, `--free-per-block` and `--delete-each` are refused before any data file is freed.
- **A script unrepack can't follow is refused before anything changes**: a program started through `Exec` or `Exec2` (apart from the batch scripts above), or files unpacked somewhere other than the game or temp folder. A `Setup.exe` that can't be read at all, usually because an antivirus blocked it, is refused too, because extracting by name would quietly skip the rebuild.

The repack's own decoders are needed too: `cls-*.dll` plug-ins, their `cls-*_x64.exe` / `cls-*_x86.exe` helpers, `cls.ini`, and `arc.ini` with any external decoders it names (FitGirl's `rzw.exe`, for example). unrepack reads them out of the repack's `Setup.exe` (Inno Setup 5.5, as DODI and FitGirl use) into a temporary folder, the way the installer would put them in `{tmp}`, without running anything in it. Every file is checked against the SHA-1 the installer stores, Inno's CALL/JMP filter is undone, and `{app}` / `{tmp}` in the `.ini` files become the decoders' working folder. The folder is removed when the run ends. `--decoders <folder>` uses a folder of decoders instead, and so does a repack folder that already holds them. Antivirus programs often flag a repack's `Setup.exe` (Windows Defender removed FitGirl's as `HackTool:Win32/Crack!MTB` when unrepack opened it); without it, unrepack says so and needs `--decoders`.

| Option | Effect |
|---|---|
| `-o, --output <dir>` | Output folder |
| `--setup <name>` | Without `Setup.exe`, a single Inno Setup 5.5 Unicode `setup*.exe` (such as `setup-multi10.exe`) supplies decoders automatically. For multiple matches choose the filename here or in the GUI. This fallback only supplies decoders. |
| `--decoders <dir>` | Folder with the repack's decoders, instead of reading them out of `Setup.exe` (see above) |
| `--host <exe>` | The 32-bit CLS host. Default: `unrepack-clshost.exe` next to `unrepack.exe` |
| `--work <dir>` | Where decoders run and keep their temp files. Default: `<output>\.unrepack-work` |
| `--log <file>` | Also write every message, and a progress line every 5 s, to a file |
| `--check` | Plan only: say whether it fits, change nothing |
| `--delete-each` | Delete each data file once all of it is extracted |
| `--free-as-read` | Free each data file's bytes as they are decoded. The block being decoded is kept whole until space runs low; a crash after that loses that data file's freed part (see [When a run stops](#when-a-run-stops)) |
| `--free-per-block` | Free a block's bytes only once its files are on disk. A crash loses nothing, but a data file that is one block frees nothing until it is done |
| `--verify` | Decode everything once, checking every CRC, before writing anything. On by default when freeing or deleting; doubles the time |
| `--no-verify` | Skip that pass even when freeing or deleting. Removes the safety net |
| `-y, --yes` | Don't ask before freeing or deleting |

### Space each mode needs

Measured by `--check` on Crusader Kings III [DODI Repack] (6.05 GB packed, 19.87 GB of game):

| Mode | Needs free | After a crash |
|---|---|---|
| Default | 19.99 GB | Continues; the repack is kept |
| `--delete-each` | 19.49 GB | Continues; each data file is deleted only once it is fully extracted |
| `--free-per-block` | 19.49 GB | Continues; nothing is freed before it is on disk. Each of this repack's data files is one block, so it needs what `--delete-each` does |
| `--free-as-read` | 13.94 GB | Continues, unless space ran low and it stopped inside a block: then that data file has to be downloaded again |

The `--check` figures come before any decoding. They assume the freed input keeps pace with the output, and they leave out the decoders' temp files. The verify pass measures both and checks the space again before anything is freed.

### When a run stops

A crash, a power cut, a closed window or a failing decoder doesn't throw the work away. Run the same command again (in the app, press Unpack with the same repack, folder and choices) and it goes on from where it stopped:

```powershell
unrepack extract "Game [DODI Repack]" -o "D:\Games\Game" --delete-each   # stopped partway
unrepack extract "Game [DODI Repack]" -o "D:\Games\Game" --delete-each   # continues
```

The output folder keeps a small journal, `.unrepack-resume`, of what is on disk; it goes when the extraction is done. A run with other data files or another mode into that folder is refused.

It continues block by block. A FreeArc data file is one or a few solid blocks, and the repack's decoders can't start partway into one, so the block that was being decoded is decoded again from its start. Most DODI data files are a single block, so their progress restarts from the beginning of that data file; data files already done are skipped. ZIP entries are one block each.

What the stopped run wrote of unfinished blocks is deleted and written again. The space check counts that space as free, and `--check` says how much it is.

With `--free-as-read`, a block is freed once its files are on disk, and the block being decoded is kept whole while there is room. Space is low when less is free than 2 GiB plus what the decoders' temp files took in the verify pass. From then on, the rest of that block is freed as it is read, and unrepack says `space is low: freeing <data file> as it is read from here on`. On a disk with little room to spare that can be from the start.

If the run stops inside a block after that line, part of the block is gone and nothing can decode it. The rerun says which data file that is. Download it again, put it in place of the old one, and run the same command: the blocks of it already extracted are skipped, and the other data files are fine. If losing that file isn't acceptable, use `--free-per-block`: it frees a block only once its files are on disk, at the cost of more space while a block is decoded.

When Setup.exe has install steps (see [Setup's install steps](#setups-install-steps)), a run that stopped during an unpack goes on from its last block, and finished steps are skipped. One that stopped while one of Setup's commands was running is refused, since a command cut off halfway can't be known to be safe to run again: extract into an empty folder again. Without `--free-as-read`, `--free-per-block` or `--delete-each` the repack is unchanged; with one, the refusal names the data files already freed or deleted, which have to be downloaded again first. This has worked on a real repack: a Phantom Blade Zero run with `--free-as-read` stopped after its second data file, because another program still had that file open when unrepack went to delete it. The same command then finished the install, and every file matched FitGirl's MD5 list. Since 0.3.1 unrepack waits up to 2 minutes for such a file.

The journal only counts a block as done once its files are forced to disk, so even a power cut can't make a rerun skip a file that never got there. Unpacking is checkpointed every 1 GiB or 60 s; after a crash, at most that much is unpacked again.

### Zipped games

Some games come as plain ZIP files instead of a repack. unrepack extracts those the same way, `--free-as-read`, `--delete-each`, `--check` and the CRC checks included:

```bash
unrepack extract "Game.zip" -o "D:\Games\Game" --free-as-read
unrepack extract "D:\Downloads\Game" -o "D:\Games\Game"     # every .zip in the folder
```

A folder counts as zipped only when it holds no repack data files, so a crack's ZIP inside a repack folder is left alone. A `Setup.exe` next to a ZIP is ignored. Stored and deflate entries work, which is what 7-Zip, WinRAR and Windows write by default, including ZIP64 archives over 4 GB. Password-protected ZIPs, other ZIP methods (`bzip2`, `lzma`, `zstd`, Deflate64), ZIPs split into parts, self-extracting `.exe` files, 7z and RAR are refused before anything changes; [HatchZip](https://github.com/xevrion/hatchzip), which this part's ZIP index reading follows, extracts all of those while freeing the archive too.

Tested on a 5.84 GiB ZIP64 that 7-Zip made of a game's audio folder (5,827 files, most under 1 MB, deflate): with `--free-as-read` the plan needed 53 MB instead of 6.32 GB, and the run, check pass included, took 66 s. Every file matched the original by SHA-256, and the ZIP was gone at the end. Keeping the ZIP, or with `--delete-each`, the same extraction takes 20 to 40 s; before 0.2.1 it took 40 to 70 s, because every file was forced to disk as it was written. Now that only happens with `--free-as-read`, where each block's input goes as soon as its files are written; `--delete-each` forces a data file's output to disk in one pass before deleting it.

## Status

Tested on real repacks. Every file's CRC-32 matched the one stored in the archive.

| Repack | Methods | Unpacked |
|---|---|---|
| Crusader Kings III (DODI), 2 data files | `cls-lolz` + `cls-srep` | 52,644 files, 19.9 GB, about 6 min |
| A FitGirl repack, 6 data files | `srep`, `magic2`, `mpzz`, `xt2png`, `dispack070`, `delta`, `4x4:rzw` | 14,015 files, 5.0 GB |
| Cyberpunk 2077 (FitGirl), 9 data files, English voice | `magic2` and others, then Setup's xtool and builder steps | 5,113 files, 88.1 GB, about 52 min |
| CONTROL Resonant (FitGirl), 5 data files, two voice packs | `xt3aw2+xt3bk2+srep+magic2`, `srep+4x4:rzw`, `rzs`, then Setup's patch step | 267 files, 113.2 GB, about 13 min |
| Assassin's Creed Black Flag Resynced (FitGirl), 12 data files, all 7 voice packs | `xt4anvil+doodle9ma+srep+magic2` (Oodle), `srep+4x4:tor`, `srep+4x4:mpz`, `rzs` | 373 files, 75.4 GB, about 17 min (34 with the check pass) |
| Forza Horizon 6 (DODI), 4 data files, English | `srep+lolz`, `xtool+srep+lolz` | 15,176 files, 152.9 GB, about 19 min |
| Phantom Blade Zero (FitGirl), 5 data files, freed as read | `xt3ue5+xt3d9a+srep+magic2`, `xt3ue4+xt3d9a+srep+lzma2`, `dispack070+delta+srep+rzs`, then Setup's patch steps | 283 files, 152.3 GB, about 2 h 45 min with the check pass |

Freeing the repack while reading it gave the same files as keeping it. Against FitGirl's MD5 list, 4,210 of 14,011 files of the first FitGirl repack match byte for byte: the rest are images and audio its installer encrypts after unpacking, plus one movie inside `Setup.exe`. That run was before unrepack followed Setup's steps. Every repack installed by following Setup's steps matches FitGirl's MD5 list in every file: Cyberpunk 2077's 5,113, CONTROL's 267, Black Flag's 373 and Phantom Blade Zero's 283 (checked by hand; `unrepack check` itself has only been run on generated folders and on Phantom Blade Zero's list, not on a finished real game). Phantom Blade Zero's 120.4 GB repack was freed as it was read, so the install needed 32 GB free instead of 152 GB. CONTROL needed an administrator window (`srep` and `magic2`), skipping a voice pack the download had damaged, and enough memory: Windows came within 1.1 GB of its limit.

`tor` inside `4x4` has decoded a real repack (Black Flag). No repack using `lzma` has been tried yet. Archives made by FreeArc 0.67's own `Arc.exe` from 137 MB of game files, programs and text extract with every CRC matching. That covers `tor:1` to `tor:11`, `lzma` fast, normal and max, and `4x4` around both, including frames 4x4 stored because they didn't compress. FreeArc's `-m1` to `-m9` presets also use `rep`, `exe`, `grzip` or `ppmd`, so archives made with them are still refused.

| Part | State |
|---|---|
| FreeArc archives and CRCs, CLS plug-ins (`cls-*.dll`), `arc.ini` decoders | Works |
| Built-ins `lzma`, `tor`, `delta`, `dispack070`, and `4x4` around them or an `arc.ini` decoder | Works |
| Choosing languages and extras | Works, by data file name |
| ZIP archives, stored and deflate, ZIP64 | Works |
| Encrypted or split ZIPs, other ZIP methods, 7z, RAR | Refused before anything changes |
| Other built-ins (`ppmd`, `rep`, `exe`, `lzma2`, …) that the repack's `arc.ini` has no decoder for, `4x4` around a CLS plug-in | Refused before anything changes |
| Resume after a crash | Works, block by block; a block that was being freed as it was read, because space ran low, needs its data file again |
| Setup's install steps: tool archives, data file order, rebuild commands, `.ini` edits, deletes | Works, for Inno Setup 5.5 installers |
| Registry entries, redistributables, steps behind a wizard checkbox | Not done |

## Is unrepack safe

> [!WARNING]
> **unrepack runs the decoders that came with the download.** A repack's `cls-*.dll`, its helper `.exe` files and the programs `arc.ini` names are programs from the download. So are the tools and batch scripts that Setup's install steps run. Use repacks you trust.

- **Nothing is freed until the whole repack decodes.** Before `--free-as-read` or `--delete-each` changes anything, a verify pass decodes every data file and checks every file's CRC. That pass also measures the decoders' temp files and how far the output runs ahead of the input, and checks the free space again with those numbers. `--no-verify` skips it.
- **A full disk pauses the run instead of ending it.**
- **A stopped run continues.** See [When a run stops](#when-a-run-stops).
- **A half-freed data file is only used by the run that freed it.** A marker file, `<data file>.unrepack-consumed`, makes any other run refuse it; running the same extraction again continues it.
- **Damaged downloads are caught first.** When the repack has an MD5 list (FitGirl's `MD5\*.md5`), every data file is checked against it before anything runs. A damaged language or extra is left out, and a damaged game file stops the run. Some decoders loop forever on damaged data instead of failing: FitGirl's `rzw` did on CONTROL's Spanish voices.
- **A failing decoder stops the whole chain.** A decoder's error dialog is written to the log instead of waiting for a click. Every decoder process goes into one job object, so if one stage fails, every stage stops.
- **Decoders that need admin are named up front.** FitGirl's `srep` and `magic2` share memory under `Global\` names, which only an elevated process may create. unrepack says to run as administrator before it starts, instead of failing partway.
- **A failure after memory ran low says so.** Decoders that can't get memory often quit with no message. If Windows got close to its memory limit during the run, the error says so and suggests closing programs or making the pagefile larger.
- **Built-in decoders don't trust the stream.** Where FreeArc's C code trusts sizes read from the data, the ports refuse bad ones.
- **Decoders stay in their folder.** An `arc.ini` entry that names a program outside the decoders folder is refused.

What it can't protect against: with `--free-as-read`, once space has run low, a crash, a power cut, or a decoder failure inside a block whose bytes are already partly freed loses that data file, which then has to be downloaded again. That includes a decoder's own temp file hitting a full disk, which the measured check above is the only guard against. Use `--free-per-block` or `--delete-each`, or keep the repack, when it can't be downloaded again.

## How it works

A FreeArc data file is a series of solid blocks, each packed by a chain of methods (for example `srep+dispack070+delta+rzwb`), with a directory at the end that lists every file, its block and its CRC. unrepack reads that directory, then decodes each block by running the chain from right to left as a pipeline of stages:

- **CLS plug-ins** are 32-bit DLLs. Each one runs in `unrepack-clshost.exe`, a small 32-bit host process, and data goes through pipes.
- **External decoders** from `arc.ini` run as processes in the work folder.
- **`4x4`**, **`delta`**, **`dispack070`**, **`tor`** and **`lzma`** run as threads inside unrepack. `delta`, `dispack070` and `tor` are Rust ports of FreeArc 0.67's decoders, and the tables of the first two match the repack's own `unarc.dll` byte for byte. `lzma` is FreeArc's raw LZMA stream, with its settings taken from the method string.

The last stage's output is cut into files, and each file's CRC is checked. With `--free-as-read`, unrepack zeroes the blocks of the data file that are on disk as a sparse range (`FSCTL_SET_ZERO_DATA`), so NTFS gives that space back while the file keeps its size and offsets. When space is low, it does the same to the part of the current block it has read. With `--free-per-block`, it zeroes a block's range only after the journal records the block as on disk. Once a data file is fully read, it is deleted.

## Build and test

Only needed to change unrepack; to use it, [download](#download) the zip. Windows, with [Rust](https://rustup.rs) and a 32-bit MinGW `gcc` for the CLS host:

```bash
cargo build --release
gcc -m32 -O2 -s -static -o target/release/unrepack-clshost.exe clshost/clshost.c
cargo test --release
```

`cargo build --release` builds both `unrepack.exe` and the app, `unrepack-gui.exe` (egui, a single native exe). The tests write FreeArc archives in the layout measured from real repacks and run the binary on them. They use `storing`, `copy`, and a CLS codec built from `clshost/test_copy.c`, so the host process runs as it does with a repack's decoders. `delta` and `dispack070` are tested on hand-built streams. `tor` and `lzma` are tested on streams made by FreeArc 0.67's own Tornado compressor and by liblzma, and `4x4` around them on streams cut from archives FreeArc 0.67's `Arc.exe` made (see [testdata/README.md](testdata/README.md)). `UNREPACK_SAMPLE=<data file> cargo test real_sample` also parses a real data file, and `UNREPACK_DUMP=<dir>` saves every stage's output for debugging.

## Sponsor

If unrepack saved you a download or some disk space, you can support it on [GitHub Sponsors](https://github.com/sponsors/ArekatlaNishanthchowdary). In India, you can also pay over UPI: scan the code with any UPI app, or pay `nishanthchowdary1234@pingpay`.

<p align="center">
  <img src="docs/upi-qr.png" width="240" alt="UPI QR code for nishanthchowdary1234@pingpay">
</p>

## License

unrepack is licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option, **except `src/builtin.rs` and `src/tornado.rs`**.

`src/builtin.rs` holds the ports of FreeArc's `delta` and `dispack070` decoders, and `src/tornado.rs` the port of its `tor` decoder. Both stay under the terms of the FreeArc source they come from ([LICENSE-FREEARC](LICENSE-FREEARC)). The `delta` decoder is free to use only for decompressing FreeArc archives, and it is not open source. `dispack070` and `tor` come from FreeArc's GPL-2.0 tree. Without those two files, unrepack is open source throughout, but it can't decode repacks that use those three methods.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in unrepack by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
