# .hack//IMOQ for the Nintendo Switch

A native Nintendo Switch homebrew port of the four .hack games (PS2,
2002-2003): **.hack//Infection**, **Mutation**, **Outbreak** and
**Quarantine**, played from your own copies of the games, built as an
**NRO** for the homebrew menu. Infection is the furthest along; the other
three are in early testing.

There is no emulation here. The game runs on
[piney apples](https://github.com/Toyz/piney_apples), a Rust rewrite of the
.hack games' engine that plays the original discs. This is the
[Vita port](https://github.com/Palidino/dot_hack_imoq) moved to the Switch: the same engine
and the same GPU drawing code (its desktop OpenGL path), with the console
around it rewritten for libnx. No game data ships with it: the game is read
from your disc images at run time.

## Status

Early and in progress. Running on a real console: the logos, the opening
movie, the title and into the game, with sound, both sticks, and saving
and loading. Most of
what follows comes over from the Vita port, where it is checked further:

- The game's `Session` stepped on one core while another batches and draws
  the frame before; movies decoded on a third, with a helper
- OpenGL through devkitPro's Mesa (compatibility profile): fixed-function
  GL for the 2D and effects, GLSL 1.20 shaders for models, shadows and
  movies
- Sound: the PS2 mixer rendered on its own core into audout (48 kHz stereo)
- Widescreen in The World, the game's own 3D cutscenes, the title, the
  desktop and The World's top page, as on the Vita (Mutation's title too)
- HD textures from a PCSX2 texture pack (Switch only; see below)

Not done yet:

- Much of the game has not been played on the Switch: the fields, frame
  rates in busier scenes
- Mutation, Outbreak and Quarantine have not been tried on the Switch
- Docked play is drawn at 720p, scaled up

If something goes wrong, `sdmc:/switch/dothack/log.txt` and `watch.txt`
say how far it got and which thread stopped.

## What you need

- A Switch that runs homebrew (Atmosphère) with the homebrew menu
- A disc image (`.iso`) of the North American **.hack//Infection**
  (SLUS-20267), dumped from a disc you own. It is about 2.6 GB.
- Optionally, the later parts, which are in early testing: **.hack//Mutation**
  (SLUS-20562, about 3.7 GB), **.hack//Outbreak** (SLUS-20563, 3.8 GB) and
  **.hack//Quarantine** (SLUS-20564, 4.5 GB). Each needs Infection's disc
  image beside it. Quarantine's is over FAT32's 4 GB limit: on a FAT32
  card, split it (below) or format the card exFAT.
- Free space on the SD card for the images you copy, plus a few MB

## Building

The build runs on macOS (Apple Silicon); Linux should work with
`DEVKITPRO` pointed at a devkitPro install.

1. Install [Rust](https://rustup.rs/) with the nightly toolchain and its
   source: `rustup toolchain install nightly --component rust-src`.
2. Install `ffmpeg`, `llvm` and `lz4` with Homebrew.
3. Fetch the Switch toolchain into `toolchain/` (devkitPro's libnx, newlib
   and Mesa from devkitPro's public Docker image, no Docker or sudo
   needed; and `elf2nro` / `nacptool` built from
   [switch-tools](https://github.com/switchbrew/switch-tools)):

   ```sh
   sh port/switch/toolchain.sh
   ```

   With devkitPro installed the usual way, set `DEVKITPRO=/opt/devkitpro`
   instead (`elf2nro` and `nacptool` are still taken from `toolchain/bin`).
4. Build:

   ```sh
   sh port/switch/build.sh
   ```

   This writes `port/switch/build/dothack-imoq.nro`. It contains
   nothing from the game.

## Installing

1. Copy `dothack-imoq.nro` to `sdmc:/switch/dothack/` (an older
   `dothack-infection.nro` there can be deleted; saves and data stay).
2. Copy your disc images into `sdmc:/switch/dothack/`. Any names ending in
   `.iso` work: the game reads which game each one is from the disc.
3. Start **.hack//IMOQ** from the homebrew menu. Launch the menu over
   a game (hold R while starting one) rather than from the album: an applet
   gets far less memory than a game's slot. With more than one disc image
   there, it asks which game to play, after the cross-save screens (the
   last one played is picked at first).

### Images over 4 GB on FAT32

A FAT32 card can't hold a file over 4 GB, and Quarantine's image is 4.5 GB.
Split it into parts under 4 GB and put them in a folder named like the
image, ending in `.iso` (`sdmc:/switch/dothack/quarantine.iso/`). The parts
are read in name order, so any names that sort that way work: `00`, `01`
as Switch tools make them, `partaa`, `partab` from `split`, or
`.001`, `.002` from 7-Zip's Split file. On a Mac or Linux:

```sh
mkdir quarantine.iso
split -b 4000m Quarantine.iso quarantine.iso/part
```

then copy the `quarantine.iso` folder to `sdmc:/switch/dothack/`. A folder
with the archive bit set (as some Switch tools leave it) works as well.

A game's first start takes longer: it makes the data it needs from your
disc image (its event scripts and tables, in `sdmc:/switch/dothack/piney/`).
Saves go in `sdmc:/switch/dothack/card/`.
If no disc image is there or one can't be read, the game says so on
screen.

## HD textures (optional)

The Switch can draw a PCSX2 HD texture pack in place of the disc's
textures. PCSX2 names each replacement after the PS2 texture it stands
for, and the port works out the same names from the disc, so a pack made
for PCSX2 works as it is. A pack for the whole series can sit on the card
once: each game finds its own textures in it by name. The .hack series
pack is in CCKRIZALID's
[mega library of HD texture packs](https://gbatemp.net/threads/mega-library-of-hd-texture-packs-by-cckrizalid.618690/)
on GBAtemp.

1. Copy the pack to `sdmc:/switch/dothack/hd/` as you downloaded it: the
   `.rar` (or a `.zip`), not unpacked. The port reads the textures out of
   it in place, so the card holds 1.8 GB instead of 5.6 GB, and there are
   no thousands of files for the card to search through.
2. Start the game launched over a game (hold R), as above. As an applet
   (from the album) homebrew has too little memory, and HD textures stay
   off.

The first start lists the archive and writes `NAME.rar.index` beside it,
so later starts skip that; a `.zip` needs no index. Any name works, and
several archives can sit side by side. Unpacked `.dds` files are not
read: opening each one in a folder of thousands is slow on the card and
made the game stutter. Archives that can't be read in place are named in
`log.txt`: solid, split, encrypted or old (RAR4) RARs, and zips packed
with anything but Deflate or no compression. Repack those as a `.zip`
on a computer.

Textures load in the background: a room shows the disc's textures for a
moment, then the HD ones. Packs are four times the PS2's size across;
on the Switch's 720p screen twice is about all that shows, so the port
keeps only the pack's half-size level (a quarter of the memory). For the
full size, create an empty file named `sdmc:/switch/dothack/hdfull`. To
turn them off without removing the folder,
create an empty file named `sdmc:/switch/dothack/nohd`. The log says how
many replacements it found and how many it has drawn.

## Cross saves (optional)

Your memory card can be kept in a secret gist on your own GitHub account,
so a game saved on the Switch goes on on the Vita port (or the PC or
Android ones) and back. At the first start the game offers to link: pick
**Link GitHub**, then on a phone or PC go to `github.com/login/device` and
type the code the Switch shows. From then on each start syncs before the
game begins, and each save is uploaded a few seconds after it's made. When
both sides changed since the last sync, you choose which to keep (the
other stays in a backup or the gist's history). Hold **−** as the game
starts to get the menu back (sync, unlink, play without syncing). The
link only has GitHub's `gist` scope. Details: `docs/cross-saves.md`.

## Controls

The PS2's buttons by position: B (bottom) is Cross, A Circle, Y Square,
X Triangle; L and R are L1 and R1, ZL and ZR L2 and R2, the stick clicks
L3 and R3; + is Start and − Select. Both sticks, the D-pad. The sticks'
round range is stretched to the PS2's square one, so a full diagonal runs.

Hold **L + R + − + +** to quit (or HOME, then close).

### Added controls

The port adds a few controls the PS2 games don't have. Each one only
takes over a button once you set it up or switch it on; until then the
game plays as it always did. (R3, which the games never used, is the
exception: it is the lock-on from the start.)

- **Lock-on (click the right stick):** holds the enemy you have
  targeted, so attacks go to it even with others close by. The target
  cursor turns green while locked. Click again to let go; it lets go too
  when the enemy moves out of reach. To turn the lock-on off, create an
  empty file named `sdmc:/switch/dothack/nolockon`.
- **Items on the D-pad:** in the Items menu, hold **−** and press a
  direction to put the highlighted item there (healing drinks, antidotes,
  scrolls; press it again to take it off). The face buttons work for this
  too, each standing for the direction in its place: X up, A right, B
  down, Y left. In a field or dungeon, that direction then opens the menu
  to pick who to use it on, and the items you have set are listed in the
  screen's bottom right, each with its direction and how many you
  carry. With any item set, the D-pad no longer walks; the left stick
  still does.
- **Kite's skills on L + a face button:** in the Skills menu, hold
  **−** and press X, A, B or Y (the PS2's triangle, circle, cross,
  square) to put the highlighted skill there. In a field or dungeon, hold
  **L** and press that button to use it. With any skill set, L no longer
  turns the camera; the right stick still does.
- **Party orders on L + the D-pad:** Up "First Aid!", Right "Attack!",
  Down "Skills!", Left "Magic!", given to the whole party at once. Switch
  them on with **−** on the Skill Usage page of the CHAT menu (Y in the
  field).
- **While L is held**, the orders are listed at the screen's left edge
  and your skill shortcuts at its right, above the items, each with its
  button. The items are greyed out while the D-pad gives orders.
- **Sprint (R):** switch it on with **−** in the Option menu (+). Then
  hold **R** out of battle, in towns too, to run 1.5 times as fast. Out
  of battle, R then no longer turns the camera; in battle it works as
  before.

### Learned skills

Like the arts in .hack//G.U., Kite can keep the skills his equipment
teaches instead of having to wear the piece. Every weapon and piece of
armour he carries or wears, and could equip, adds its skills to a list
he keeps for good. That covers pickups, chests, shops and trades, not
just equipping. The list keeps growing whether the option is on or
off. Switch it on with **+** in the Option menu: the Skills menu then
holds every skill learned so far, each on its own page (Repth under
Recovery and so on), as well as what his equipment gives now. Pages
longer than the window scroll. They are sorted by element, then
single target before area, then level and SP, with each element's
summons last. **+** in the Skills menu puts the best of each element's
single-target and area skills (the highest level) at the top of the
page, then each element's best summon, then the rest. Off, the Skills
menu is the game's. Only Kite learns this way; the party keeps the
game's rules. A new game of the next volume starts with the previous
volume's learned skills.

The shortcuts, switches and learned skills are kept per game, in that
game's save folder (`piney-settings.txt`). With cross saves they travel
with your saves: a change to them goes up with your next save, and comes
down on another console with that save.

### Other changes

- **Fortune Wire at hand:** opening a trapped chest with a Fortune Wire in
  your bag uses the wire first, so the trap never goes off. Without a
  wire, the chest opens as it always did. (From piney apples, where it is
  an option; here it is always on.)
- **A bigger bag:** Kite carries up to 90 items instead of 40, as in the
  .hack//G.U. remaster (party members keep 40). Items past the 40th are
  saved in the file beside the save slot (`dhdataNN.rules`), so the slot
  itself stays as the game writes it. They carry over to the next
  volume. If that file is lost, items 41-90 are lost with it.

To play The World in 4:3 instead of widescreen, create an empty file named
`sdmc:/switch/dothack/narrow`. The Vita's other flag files (`bench`, `town`,
`field`, `opening`, `shot`, ...) work the same under `sdmc:/switch/dothack/`;
see `docs/switch.md`.

## Repository layout

- `piney_apples/`: the game engine (a copy of vita-dothack's fork of
  [piney apples](https://github.com/Toyz/piney_apples)). The Switch runner
  is its crate `crates/switch-step`; `crates/vita-step` is the Vita's.
- `port/switch/`: the build and toolchain scripts, the Rust target
  (`aarch64-nintendo-horizon.json`), its linker script, the patched `libc`
  crate and the art
- `docs/switch.md`: how the port fits together and what was learned

## Credits

- [piney apples](https://github.com/Toyz/piney_apples) by Toyz: the engine
  this port runs
- [devkitPro](https://devkitpro.org/) and [switchbrew](https://switchbrew.org/):
  devkitA64, libnx, the Switch's Mesa and switch-tools
- [bevy-horizon](https://github.com/JohnUzoka/bevy-horizon) (Apache-2.0 /
  MIT): the way to run Rust's std on libnx (the target layout, the
  thread-pointer and thread hooks) and the `libc` patch for devkitA64's
  newlib, which `port/switch/patches/libc` carries
- The Switch homebrew scene behind Atmosphère and the homebrew menu
- CCKRIZALID's HD texture packs
  ([GBAtemp](https://gbatemp.net/threads/mega-library-of-hd-texture-packs-by-cckrizalid.618690/))
  and [PCSX2](https://github.com/PCSX2/pcsx2), whose texture names the HD
  loader follows

The .hack games are © CyberConnect2 and Bandai Namco. This project is not
affiliated with or endorsed by them, and contains none of the game's data.

## License

This repository's own files (everything outside `piney_apples/` and
`port/switch/patches/`) are released into the public domain under the
[Unlicense](LICENSE). piney apples (`piney_apples/`) is licensed under MIT
OR Apache-2.0; the patched `libc` crate under MIT OR Apache-2.0, as
upstream.
