#!/bin/bash
# A RADV of our own beside the system's: Mesa 26.3.1's Vulkan driver for AMD cards with
# patches/radv-keep-command-stream-chunks.patch, which keeps the chunks a command stream leaves at
# its reset (RADV_KEEP_IB_CHUNKS=1) instead of destroying them.
#
# Why (issue #131; docs/linux-wine.md, "The pool of the boat save at a 4K output"): a destroyed chunk
# is an unmap in the kernel's page-table queue of the process; amdgpu makes that unmap wait for the
# jobs in flight, and every later submission of the process waits behind it, the small copies of our
# side queues among them. About 100 such unmaps a second in a crowded shot. Boat save at 3840x2160
# from 2560x1440, by turns with the same library on both sides, RX 7900 GRE (runs cmp-i131-ib3, ib4):
# pool 23.7 -> 29.1 fps (p90 low 18.1 -> 22.9), cafe 40.8 -> 42.0 (35.0 -> 39.6), interview and boat
# the same within a frame a second.
#
#   scripts/build-radv-keep-chunks.sh
#
# Nothing of the system is touched and no root is needed: the source, the build and the library go
# under VICTORY_RADV_DIR (default ~/.local/share/victory/radv-keep-chunks, about 1 GB; a few
# minutes). scripts/play-1080p.sh and play-lab.sh use the library when it is there
# (VICTORY_RADV_KEEP_CHUNKS=0 before them: the system's driver). Its first run makes every pipeline
# again: a library of another build does not read the system driver's pipeline cache.
#
# Needs what a Mesa build needs: a C and C++ compiler, ninja, python3 with venv, pkg-config, bison,
# flex, glslang, and the development files of libdrm, zlib, zstd, expat, libelf, x11/xcb, xshmfence,
# xrandr and wayland (wayland-protocols too). meson and mako are installed in a Python environment of
# the folder's own.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
dir="${VICTORY_RADV_DIR:-$HOME/.local/share/victory/radv-keep-chunks}"
version=26.3.1
sha256=4e4e438eac7b840a9383988cbb7c08dad8041da544b9319fc26d319fa7348961
patch_file="$here/../patches/radv-keep-command-stream-chunks.patch"

mkdir -p "$dir/src"
tarball="$dir/src/mesa-$version.tar.xz"
if [[ ! -f "$tarball" ]]; then
    echo "Mesa $version from archive.mesa3d.org"
    # Taken up where it stopped when the transfer stalls (it did, at 60 %, the first time).
    curl -fL -C - --retry 8 --retry-all-errors --speed-limit 20000 --speed-time 15 \
        -o "$tarball.part" "https://archive.mesa3d.org/mesa-$version.tar.xz"
    mv "$tarball.part" "$tarball"
fi
echo "$sha256  $tarball" | sha256sum -c -

rm -rf "$dir/src/mesa-$version"
tar -xJf "$tarball" -C "$dir/src"
patch -d "$dir/src/mesa-$version" -p1 < "$patch_file"

if [[ ! -x "$dir/venv/bin/meson" ]]; then
    python3 -m venv "$dir/venv"
    "$dir/venv/bin/pip" install -q meson mako pyyaml packaging
fi
export PATH="$dir/venv/bin:$PATH"

# RADV alone: no OpenGL, no other driver, no layer, no LLVM.
rm -rf "$dir/build"
meson setup "$dir/build" "$dir/src/mesa-$version" --prefix "$dir/install" --libdir lib \
    -Dbuildtype=release -Db_ndebug=true \
    -Dvulkan-drivers=amd -Dgallium-drivers= -Dplatforms=x11,wayland \
    -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dopengl=false -Dgles1=disabled -Dgles2=disabled \
    -Dllvm=disabled -Dvideo-codecs= -Dvulkan-layers= -Dtools=
nice -n 10 ninja -C "$dir/build" install > "$dir/build.log" 2>&1 || { tail -30 "$dir/build.log"; exit 1; }

icd="$dir/install/share/vulkan/icd.d/radeon_icd.x86_64.json"
[[ -f "$icd" ]] || { echo "no $icd after the build (see $dir/build.log)" >&2; exit 1; }
echo "built: $icd"
echo "scripts/play-1080p.sh and play-lab.sh use it from now on (VICTORY_RADV_KEEP_CHUNKS=0: the system's driver)"
