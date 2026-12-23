# The Switch port: how it fits together

How the NRO is built and what each piece is for. README.md covers building
and installing it as a player.

## The runner

`piney_apples/crates/switch-step` is `crates/vita-step` (the Vita runner)
moved to the Switch. The engine crates are unchanged; the runner's files:

| File | From the Vita | Switch changes |
| --- | --- | --- |
| `main.rs` | yes | SD-card paths (`sdmc:/switch/dothack/`), cores, the memory line; registers the disc for the tables (below); the game picker drawn by `ui.rs` (below) |
| `game.rs` | yes | sound always on; no core hop for movies |
| `gl_draw.rs`, `gl_models.rs`, `gl_shadows.rs`, `movie.rs`, `check.rs` | yes | the desktop-GL path (the one the Mac's OSMesa probes check): GLSL `#version 120`, no GXM depth store/load; `c_char` for GL strings (unsigned on aarch64) |
| `bench.rs` | yes | none |
| `present.rs` | rewritten | EGL + a compatibility-profile OpenGL context on libnx's default window (1280 x 720), the pad, swap interval, splash from romfs, the log |
| `sound.rs` | rewritten | audout (libnx) in 1024-sample grains, three queued; thread cores and priorities through `svcSetThreadCoreMask` / `svcSetThreadPriority` |
| `horizon.rs` | new | what Rust's std needs that libnx lacks (below) |
| `gl_procs.rs` | new, generated | every `gl*` the crate declares, resolved through `eglGetProcAddress` (below) |
| `glue/switch_glue.c` | new | libnx calls that are inline in its headers (pad, romfs) or easier in C (audout's buffer records), compiled by clang |

Cores, looser than the Vita's: the drawing thread starts on core 0, the
game step (priority 0x2B) and the movie decoder on core 2, the slice helper
on core 1, each free to move to an idle core (the game's thread to 0 or 2
only). Everything at 0x2C but the game and the mixer, which is held to
core 1 at 0x28: it spins while the game's thread takes its lock, so the
two never share a core. pthread's 0x3B for new threads becomes 0x2C in
`__wrap_threadCreate`. The Vita's hop of the game's thread to core 0 for
movies is gone: the first run hung at the first movie, where it happened.
Core 3 is the system's.

### Tables

On the Vita, `piney_data::store` compiles the tables in from the build
machine's `work/` folder (an `include_bytes!` under `cfg(target_os =
"vita")`). The Switch takes the desktop path instead: `main.rs` registers
the disc (`piney_build::use_disc`, then `piney_data::store::use_disc` once
`piney_build::image_data` has made the port data), and the tables are read
from `sdmc:/switch/dothack/piney/`, as the desktop launcher does. Nothing of
the game's is in the NRO.

### The four games

As on the Vita: every `.iso` in `sdmc:/switch/dothack/` is opened and told
apart by its disc (`main.rs` `images`; macOS's `._` files skipped, a file
named for its game first between two copies). With more than one game
there, `pick_disc` asks after the cross-save screens (a button each, the
last pick from `game.txt` chosen at first, B quits); the test modes play the
last pick. A later volume's port data is made with Infection's disc
registered too (and the other volumes found, for a full search), in under a
minute from piney-gen's saved locations (`piney-gen/saved/`); while it is
made, `ui::working` says "Preparing .hack//X". The port data folder is
`piney/data/<game>-<size>`, an older one named for the file still used.

An image over FAT32's 4 GB (Quarantine's, 4.5 GB) can be a folder of parts
named like the image (`quarantine.iso/00`, `01`, ...): `piney_data::
disc_file::split::DiscFile` reads the parts as one file (sorted by name,
shorter first; hidden files skipped), and `disc_file::len` sums them.
piney-build's `disc.rs` and piney-game's `states/file.rs` read the image
through it too. A Switch-only change to piney_apples, like soft.rs's
`PS2_NAMER` (harmless elsewhere; the Vita keeps its own `DiscFile`).
Checked on the Mac: Quarantine split at 0xFFFF0000 reads all 108 files
byte-identical, and its port data matches the whole image's.

## The toolchain

Rust has no Switch target with std, so the port has its own:

- `port/switch/aarch64-nintendo-horizon.json`: `os = "horizon"`,
  `env = "newlib"`, `target-family = unix`, linked by `rust-lld` as a static
  PIE (the libnx crt0 relocates itself), `panic = abort`, local-exec TLS.
  Built with `-Z build-std=std,panic_abort -Z json-target-spec` on nightly.
- `port/switch/switch.ld`: libnx's `switch.ld` plus a `PT_TLS` segment and
  `.tdata` aligned to its own alignment, so Rust's thread-local offsets and
  where libnx copies the TLS image agree.
- `port/switch/patches/libc`: libc 0.2.191 (the version std's lock file
  has) with bevy-horizon's patch: devkitA64's newlib types on aarch64
  (64-bit `off_t`, `blkcnt_t`, `suseconds_t`; `O_CLOEXEC`; socket layouts).
  Upstream's Horizon types are the 3DS's. Passed as a `--config` patch so it
  reaches std's own workspace; `build.sh` moves the workspace's lock to that
  version too.
- C in dependencies (zstd, blake3) and the glue: Homebrew's LLVM clang,
  `--target=aarch64-none-elf`, against libnx's and newlib's headers (not
  GCC's own headers: clang cannot read GCC's `arm_acle.h`).
- Libraries linked (`crates/switch-step/build.rs`): Mesa's `EGL`, `glapi`,
  `drm_nouveau`; `nx`; `stdc++`, `sysbase`, `c`, `m`, `gcc` (the `pic`
  variants).
- `elf2nro` and `nacptool` built natively from switch-tools.

devkitPro's package server refuses scripted downloads, and its macOS
installer needs sudo, so `toolchain.sh` takes the libraries from the
`devkitpro/devkita64` Docker image's layers (Docker Hub's registry API, no
Docker). Versions used so far: libnx 4.12.0, switch-mesa 20.1.0,
libdrm_nouveau 1.0.1, devkitA64 GCC 15.2.0, newlib 4.6.0.

## What `horizon.rs` fixes

- **Thread-locals.** LLVM's local-exec TLS reads `TPIDR_EL0`; libnx never
  writes it (it keeps the thread pointer at TLS+0x1F8, `ThreadVars.tls_tp`).
  `userAppInit` (libnx's weak hook, before std starts) copies it for the
  main thread; `--wrap=threadCreate` starts every new thread in
  `thread_start`, which copies it before the thread's entry.
- **Detached threads.** libnx has no `__syscall_thread_detach`; a dropped
  `JoinHandle` detaches. Detached threads are kept in a list and their
  handle and record freed once they have ended.
- **Files.** fsdev has no `fchmod` (`--wrap=fchmod` returns success) and
  will not rename onto an existing file (`--wrap=rename` removes the target
  and tries again; not atomic).
- `getrandom` (std's hash seeds) on `randomGet`, and registered as
  getrandom 0.2's custom source for ring (the cross saves' TLS); `sysconf` (page size,
  three cores); empty `_init` / `_fini` (no crti.o in a rust-lld link).

## Cross saves

`cloud.rs` and `ui.rs`: the Vita's cross saves (piney-cloud, a GitHub gist;
`docs/cross-saves.md`). The Switch has no system dialog an NRO can give its
own buttons, so `ui.rs` draws the screens: the splash darkened, a panel of
text in the system's shared font (pl's standard font, rasterized by
fontdue) and a row of buttons, composed on the CPU and shown as one
picture (`present::show`). The D-pad or left stick moves, A presses, B backs out.
`ui::fatal` uses the same screens for a boot that can't go on (no disc
image or an unreadable one, the port data not made, the game's thread
stopped): the reason and a Quit button, in place of the red screen.
A conflict shows each copy's furthest slot (name, level, play time, from
the game's index; `piney_cloud::conflict_text`) and when each was saved, in
the console's time zone (`glue_tz_offset`, libnx's
`timeToCalendarTimeWithMyRule`); a note after the choice says what was
kept. A refused token relinks to the same account's gist with the sync
state kept (`Cloud::relink`). In the game, a refused token or a failed
upload pauses it under a screen over its last frame (`cloud::take_warning`
in the frame loop, `ui::Ui::over`, `sound::PAUSED` for silence), once per
failure, as Yes / No (Yes relinks, or tries the upload again now; No: no
more warnings until the game restarts); failed uploads are tried every 60 s.
The `cloudwarn` flag file (`relink` or `offline`) shows one 20 s in.
They run before the game picker and the port data (not with the `story` /
`bench` flags); uploads run on a thread at priority 0x3B on the mixer's
core, `SETTLE` after the card's last write (`card::WRITES`). HTTPS is
ureq + rustls with ring's assembly (build.sh's ring copy) and webpki-roots.

## GL entry points

devkitPro's static Mesa exports the GLES 2 functions as symbols but not
desktop GL's fixed function (`glAlphaFunc`, `glEnableClientState`,
`glTexEnvi`, `glMatrixMode`, ...). The GL code keeps its plain `extern "C"`
declarations, and `port/switch/gen_gl_procs.py` writes `gl_procs.rs`: a
`#[no_mangle]` definition of each, jumping through a pointer that
`present::init` fills with `eglGetProcAddress` once the context is
current. Run the script after adding a GL call. A missing entry point is
logged at start and stops the app with its name if called.

Mesa's Switch EGL makes a compatibility-profile context when no version is
asked, and passes the swap interval to `nwindowSetSwapInterval` uncapped,
so `present::swap`'s interval = the game's frame rate (2 for 30 fps) paces
the game as `eglSwapInterval` did on the Vita.

## On the console

The log is `sdmc:/switch/dothack/log.txt` (stdout and stderr, made new each
start): whether the NRO runs as an application or an applet, the GL
renderer and version, missing GL entry points, then the Vita's timing lines
every 300 frames. A crash shows Atmosphère's report.

Flag files (empty files in `sdmc:/switch/dothack/`) are the Vita's:
`narrow`, `opening`, `town`, `playtown`, `field`, `shot` (raw 1280 x 720
RGBA), `noreads`, `noshadows`, `nolockon` (no R3 lock-on), `bench`; and the Switch's own `nohd` and `hdfull`.

To try a new build, copy only the NRO. `nxlink` (`toolchain/bin` does not
build it yet) or an FTP homebrew makes that quicker.

## HD textures

`switch-step/src/hd.rs` draws a PCSX2 texture pack's replacements (DDS,
DXT5 with mip levels, four times the size) in place of the disc's. The
Vita has no memory for them; the Switch, as an application, has.

- Names: PCSX2's `TEX0HASH-CLUTHASH-BITS`. TEX0HASH is XXH3-64 over the
  texture's GS memory: for PSMT8 / PSMT4 its swizzled 16x16 / 32x16
  blocks in raster order (PCSX2's `columnTable8` / `columnTable4` place a
  texel in its block), for one smaller than a block its indices row by
  row, a byte each. CLUTHASH is XXH3-64 of its palette as 32-bit colours
  (GS alpha) in index order, 256 or 16 entries. BITS is PSM | TW << 6 |
  TH << 10; older packs also set bit 14 (TCC), which PCSX2 now ignores.
  CCS textures fill their TW x TH, so the name follows from the texture
  alone. piney-desktop's `soft::PS2_NAMER` (set only here) has
  `Assets::image` name each texture it decodes (`Image::ps2_name`);
  gl_draw names run-time uploads itself.
- Checked on the Mac against a five-game pack (7,230 files): 3,901 of its
  names have a texture on Infection's disc, 3,879 of those found with the
  palette (the other 22 palettes made as the game runs). 2.7 GB of the
  pack's 5.6 GB is Infection's.
- Where: `.zip` / `.rar` archives in `hd/` (four folders deep), read in
  place. Loose `.dds` files were first, and are no longer read (the log
  counts them): a folder of thousands made every open search it entry
  by entry (FAT / exFAT); the console read 25 MB in 19.4 s, about 150 ms
  a file, the game's reads and the log's writes waiting behind (step
  spikes of 0.6 s). Sorting them into `00/`..`ff/` on the console was
  slower still (a rename searches the big folder too: under a tenth done
  after minutes). With the RAR the stutter went (user, 2026-12-15).
- Archives (`hd::Pack`): one file kept open, each replacement a seek and
  a read. Zip: the central directory read once (zip64 too); stored
  entries read in part (only the levels wanted), deflated ones
  inflated whole (`miniz_oxide`). RAR5: non-solid, single-volume,
  unencrypted (the .hack pack is: 7,235 files, method 3, 8 MB
  dictionary); its headers walked once (a read each) and written to
  `NAME.rar.index` (keyed by size and time); an entry decoded by
  `rar-codec` (pure Rust) as an archive of one: the signature and main
  header, its header and data, an end header. Checked on the Mac: every
  one of the pack's 7,230 replacements from the RAR, a deflated zip and
  a stored zip64 (5.4 GB) equal to the loose file, whole and at 2x
  (`packs_match_loose`, HD_CHECK_PACK / HD_CHECK_LOOSE: the pack's
  files unpacked on the Mac). Decoding a
  texture took 3.4 ms (RAR) / 1.7 ms (deflate) on the Mac, on the
  loader's thread.
- Loading: a thread indexes them, then reads the
  files gl_draw asks for when a texture is first drawn (not when a scene
  uploads its files' textures ahead, which would read them all from the
  card while the game reads the scene from it; not a region-repeat piece,
  whose square is not the whole texture). The disc's texture is drawn
  until the replacement is in; one goes to the GPU a frame, in a texture
  object of its own (the disc's deleted after): filling the old one in
  place spiked single frames' GL time to 100-230 ms on the console,
  likely waiting on the GPU still drawing it. Only the levels down to the
  PS2 texture's size are read and sent (two at 2x, not ten). A
  replacement or upload over 8 ms is logged.
- Size: packs are 4x the PS2's across. The frame is drawn 1.6x up at
  720p, so the loader keeps 2x: it reads the pack's level that size and
  those below it, seeking past the top level (a quarter of the bytes).
  The `hdfull` flag reads the whole file. PCSX2 keeps the GS's alpha (0x80 opaque) where the renderer
  doubles it, so the loader doubles each DXT5 block's alpha end points
  (alpha interpolates between them), or makes the block opaque for a draw
  that ignores the texture's alpha. Replacements minify through their mip
  levels; the texture budget is 1 GB with them on (48 MB off).
- Off: no `hd/`, the `nohd` flag, or the NRO run as an applet
  (`appletGetAppletType`).
- On the Mac: `crates/switch-step/examples/hd_probe.rs` runs the game into
  Mac Anu (or `FIELD=N`) with switch-step's own `gl_draw` and `hd` drawing
  into OSMesa at 1280 x 720, an unpacked pack beside it, and writes HD and
  plain pictures and each texture's name and whether it was replaced;
  `TIMES=1` prints each frame's naming and replacement time, `NOHD=1` the
  same run without. Mac Anu: 36 of a view's 38 textures replaced (the
  other two the HUD's run-time uploads, not in the pack); naming 0.4 ms
  in all, putting replacements in at most 0.2 ms a frame. The 4x and 2x
  pictures of the ground look alike at 720p.

  `LIBRARY_PATH=/opt/homebrew/lib PINEY_HOME=DIR cargo run -p switch-step
  --features osmesa --example hd_probe --release -- DISC.iso PACK_DIR OUT`

## Not done / to check first on a console

- Nothing has run yet. First things to look at: the log reaching the GL
  line (EGL and the context), the splash, then the port data being made
  (it took 74 s on the Vita; the Switch's CPU is several times faster).
- Memory: an applet (album) gets far less than a game's slot; launch over
  a game.
- Docked output is the 1280 x 720 window scaled by the system; drawing at
  1920 x 1080 when docked is not done.
- Touch and gyro are unused; the PS2's buttons all have a Switch button.
- Performance has not been measured. The Switch's Cortex-A57s at 1 GHz are
  far faster than the Vita's A9s at 444 MHz, so the Vita's 30 fps work
  should leave room (perhaps for 60 fps where the game asks it).
