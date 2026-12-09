# The Switch port: how it fits together

How the NRO is built and what each piece is for. README.md covers building
and installing it as a player.

## The runner

`piney_apples/crates/switch-step` is `crates/vita-step` (the Vita runner)
moved to the Switch. The engine crates are unchanged; the runner's files:

| File | From the Vita | Switch changes |
| --- | --- | --- |
| `main.rs` | yes | SD-card paths (`sdmc:/switch/dothack/`), cores, the memory line; registers the disc for the tables (below) |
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
- `getrandom` (std's hash seeds) on `randomGet`; `sysconf` (page size,
  three cores); empty `_init` / `_fini` (no crti.o in a rust-lld link).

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
RGBA), `noreads`, `noshadows`, `bench`.

To try a new build, copy only the NRO. `nxlink` (`toolchain/bin` does not
build it yet) or an FTP homebrew makes that quicker.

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
