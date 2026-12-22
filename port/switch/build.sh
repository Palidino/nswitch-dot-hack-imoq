#!/bin/sh
# Build .hack//IMOQ (Infection, Mutation, Outbreak, Quarantine) for the
# Nintendo Switch as homebrew: switch-step (piney_apples's crates/switch-step,
# the game's Session drawn with OpenGL through devkitPro's Mesa) as
# port/switch/build/dothack-imoq.nro.
#
#   sh port/switch/build.sh
#
# The NRO holds nothing of the games': copy your disc images (any .iso
# names) to sdmc:/switch/dothack/; a game's first start makes its port data.
#
# Needs: Rust nightly with rust-src, LLVM's clang (Homebrew `llvm`), ffmpeg,
# and devkitPro's Switch libraries in toolchain/ (port/switch/toolchain.sh
# fetches them) or wherever DEVKITPRO points.
set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH= cd -- "$here/../.." && pwd)
src="$root/piney_apples"
out="$here/build"
target_json="$here/aarch64-nintendo-horizon.json"
target=aarch64-nintendo-horizon
version=0.1.0

: "${DEVKITPRO:=$root/toolchain/root/opt/devkitpro}"
: "${CLANG:=/opt/homebrew/opt/llvm/bin/clang}"
tools="$root/toolchain/bin"
export DEVKITPRO CLANG

# C in dependencies (zstd, blake3) through the cc crate: LLVM's clang for
# the Switch's Cortex-A57 against newlib's headers.
llvm_bin=$(dirname "$CLANG")
CC_aarch64_nintendo_horizon="$CLANG"
AR_aarch64_nintendo_horizon="$llvm_bin/llvm-ar"
CFLAGS_aarch64_nintendo_horizon="--target=aarch64-none-elf -march=armv8-a+crc+crypto -mtune=cortex-a57 -fPIE -ffunction-sections -fdata-sections -D__SWITCH__ -isystem$DEVKITPRO/libnx/include -isystem$DEVKITPRO/devkitA64/aarch64-none-elf/include"
export CC_aarch64_nintendo_horizon AR_aarch64_nintendo_horizon CFLAGS_aarch64_nintendo_horizon

for need in "$DEVKITPRO/libnx/lib/libnx.a" "$DEVKITPRO/portlibs/switch/lib/libEGL.a" "$tools/elf2nro" "$tools/nacptool" "$CLANG"; do
    if [ ! -e "$need" ]; then
        echo "missing: $need (run sh port/switch/toolchain.sh)" >&2
        exit 1
    fi
done

mkdir -p "$out/romfs"

# std is built from source; its libc must be the patched one (newlib's
# types as devkitA64 has them on aarch64, not the 3DS's). The patch is
# libc 0.2.191, the version std's own lock file has; the workspace takes it
# too.
libc_version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$here/patches/libc/Cargo.toml" | head -1)
(cd "$src" && cargo +nightly update -q -p libc --precise "$libc_version" 2>/dev/null || true)

# ring (rustls's crypto, for the cross saves' HTTPS) builds its assembly
# only for the systems it lists, and lists "horizon" only for 32-bit ARM
# (the 3DS). The Switch's AArch64 ABI is Linux's (ELF, AAPCS64), so the
# Switch builds a copy of the registry's ring with "horizon" added to its
# Linux list.
ring_version=$(sed -n '/^name = "ring"$/{n;s/^version = "\(.*\)"$/\1/p;}' "$src/Cargo.lock")
ring_src=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/"ring-$ring_version" 2>/dev/null | head -1)
if [ -z "$ring_src" ]; then
    (cd "$src" && cargo fetch -q)
    ring_src=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/"ring-$ring_version" | head -1)
fi
ring_nx="$src/target/ring-horizon/ring-$ring_version"
if [ ! -f "$ring_nx/.horizon" ]; then
    rm -rf "$ring_nx"
    mkdir -p "$(dirname "$ring_nx")"
    cp -R "$ring_src" "$ring_nx"
    sed -i '' 's/^const LINUX_ABI: &\[&str\] = &\[$/&\
    "horizon",/' "$ring_nx/build.rs"
    grep -q '^    "horizon",$' "$ring_nx/build.rs" || { echo "ring: could not add horizon"; exit 1; }
    touch "$ring_nx/.horizon"
fi

echo "== switch-step for $target"
# The patches take libc and ring out of the registry in Cargo.lock: put the
# lock back afterwards.
cp "$src/Cargo.lock" "$out/Cargo.lock.keep"
(cd "$src" && cargo +nightly build --release \
    -Z build-std=std,panic_abort -Z json-target-spec \
    --target "$target_json" \
    -p switch-step --features switch \
    --config "patch.crates-io.libc.path='$here/patches/libc'" \
    --config "patch.crates-io.ring.path='$ring_nx'" \
    --config "target.$target.rustflags=['-C','link-arg=-T$here/switch.ld','-C','target-cpu=cortex-a57']") \
    || { cp "$out/Cargo.lock.keep" "$src/Cargo.lock"; exit 1; }
cp "$out/Cargo.lock.keep" "$src/Cargo.lock"

elf="$out/switch-step.elf"
cp "$src/target/$target/release/switch-step" "$elf"

# The splash shown from start until the game's first frame (raw RGB at the
# screen's size) and the menu's icon (256 x 256 JPEG).
ffmpeg -v error -y -i "$here/art/pic0.webp" -vf scale=1280:720:flags=lanczos -f rawvideo -pix_fmt rgb24 "$out/romfs/splash.rgb"
ffmpeg -v error -y -i "$here/art/icon0.png" -vf scale=256:256:flags=lanczos -q:v 2 "$out/icon.jpg"

"$tools/nacptool" --create ".hack//IMOQ" "piney apples (Switch port)" "$version" "$out/control.nacp"
"$tools/elf2nro" "$elf" "$out/dothack-imoq.nro" \
    --nacp="$out/control.nacp" --icon="$out/icon.jpg" --romfsdir="$out/romfs"

ls -l "$out/dothack-imoq.nro"
echo "On the Switch: copy $out/dothack-imoq.nro to sdmc:/switch/dothack/,"
echo "  and your disc images there too (once; any .iso names, Infection's needed)."
echo "Start it from the homebrew menu, best launched over a game (hold R)"
echo "for the whole memory. A game's first start makes its port data in sdmc:/switch/dothack/piney."
