#!/bin/sh
# Fetch what port/switch/build.sh needs into toolchain/ (gitignored):
#
# - devkitPro's Switch libraries (libnx, devkitA64's newlib and libgcc,
#   switch-mesa, libdrm_nouveau) from devkitPro's public Docker image,
#   devkitpro/devkita64, without Docker: the image's layers are fetched from
#   Docker Hub and only /opt/devkitpro is unpacked. Only the target
#   libraries and headers are used; the image's Linux programs are not run.
# - elf2nro and nacptool, built for this Mac from switchbrew/switch-tools.
#
# A Mac with devkitPro installed the usual way (its pacman installer, which
# needs sudo) can skip this and set DEVKITPRO=/opt/devkitpro instead.
#
# Needs: curl, python3, git, clang (Xcode's), Homebrew's lz4 and llvm.
set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH= cd -- "$here/../.." && pwd)
tc="$root/toolchain"
image=devkitpro/devkita64
tag=${DEVKITA64_TAG:-latest}
mkdir -p "$tc/layers" "$tc/root" "$tc/bin"

if [ ! -e "$tc/root/opt/devkitpro/libnx/lib/libnx.a" ]; then
    echo "== $image:$tag from Docker Hub"
    token=$(curl -fsS "https://auth.docker.io/token?service=registry.docker.io&scope=repository:$image:pull" |
        python3 -c 'import json,sys; print(json.load(sys.stdin)["token"])')
    accept="application/vnd.oci.image.index.v1+json,application/vnd.docker.distribution.manifest.list.v2+json,application/vnd.oci.image.manifest.v1+json,application/vnd.docker.distribution.manifest.v2+json"
    index=$(curl -fsS -H "Authorization: Bearer $token" -H "Accept: $accept" "https://registry-1.docker.io/v2/$image/manifests/$tag")
    # The linux/arm64 image (any would do: only its target libraries are used).
    digest=$(printf '%s' "$index" | python3 -c '
import json, sys
d = json.load(sys.stdin)
for m in d.get("manifests", []):
    if m.get("platform", {}).get("architecture") == "arm64":
        print(m["digest"]); break
')
    manifest=$(curl -fsS -H "Authorization: Bearer $token" -H "Accept: $accept" "https://registry-1.docker.io/v2/$image/manifests/$digest")
    echo "$digest" > "$tc/image-digest.txt"
    for layer in $(printf '%s' "$manifest" | python3 -c 'import json,sys; [print(l["digest"]) for l in json.load(sys.stdin)["layers"]]'); do
        file="$tc/layers/${layer#sha256:}.tgz"
        if [ ! -s "$file" ]; then
            echo "   layer $layer"
            curl -fsSL -H "Authorization: Bearer $token" -o "$file" "https://registry-1.docker.io/v2/$image/blobs/$layer"
        fi
        # Only the layers that carry /opt/devkitpro, and only that folder.
        if tar tzf "$file" 2>/dev/null | grep -q '^opt/devkitpro/'; then
            tar xzf "$file" -C "$tc/root" opt/devkitpro
        fi
    done
fi

dkp="$tc/root/opt/devkitpro"
for need in libnx/lib/libnx.a portlibs/switch/lib/libEGL.a portlibs/switch/lib/libglapi.a portlibs/switch/lib/libdrm_nouveau.a devkitA64/aarch64-none-elf/lib/pic/libc.a; do
    [ -e "$dkp/$need" ] || { echo "missing after unpacking: $dkp/$need" >&2; exit 1; }
done
ls "$dkp/pacman/var/lib/pacman/local" 2>/dev/null |
    grep -E '^(libnx|switch-mesa|switch-libdrm_nouveau|devkita64-gcc|devkita64-newlib)-[0-9]' |
    sed 's/^/   /'

if [ ! -x "$tc/bin/elf2nro" ] || [ ! -x "$tc/bin/nacptool" ]; then
    echo "== elf2nro and nacptool from switchbrew/switch-tools"
    [ -d "$tc/switch-tools-src" ] || git clone -q --depth 1 https://github.com/switchbrew/switch-tools.git "$tc/switch-tools-src"
    brew_prefix=$(brew --prefix 2>/dev/null || echo /opt/homebrew)
    s="$tc/switch-tools-src/src"
    clang -O2 -o "$tc/bin/nacptool" "$s/nacptool.c"
    clang -O2 -I"$brew_prefix/include" -L"$brew_prefix/lib" -o "$tc/bin/elf2nro" \
        "$s/elf2nro.c" "$s/romfs.c" "$s/filepath.c" -llz4
fi

rustup toolchain list | grep -q nightly || rustup toolchain install nightly --component rust-src
rustup component list --toolchain nightly --installed | grep -q rust-src || rustup component add rust-src --toolchain nightly

echo "toolchain ready: DEVKITPRO=$dkp"
