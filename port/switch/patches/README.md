# Crate patches for the Switch

`libc/`: the crates.io `libc` 0.2.191 (MIT OR Apache-2.0) with
[bevy-horizon](https://github.com/JohnUzoka/bevy-horizon)'s patch applied
(made by its author against 0.2.190; it applied to 0.2.191 unchanged). It
gives `target_os = "horizon"` on aarch64 devkitA64's newlib types instead
of the 3DS's: `off_t` / `blkcnt_t` / `blksize_t` / `suseconds_t` 64-bit,
`dev_t` / `ino_t` as newlib's defaults, `O_CLOEXEC`, the pthread attribute
sizes, socket and poll layouts.

The version must be the one std's own `Cargo.lock` locks
(`~/.rustup/toolchains/nightly-*/lib/rustlib/src/rust/library/Cargo.lock`),
or Cargo leaves std on crates.io's libc. After a nightly update that moves
it, re-make the patch on the new release:
`diff -ruN libc-0.2.191 libc/` shows the changes to carry over.
