#!/usr/bin/env bash
# Run kbuild with the compiler reported by the connected stock S21.
# Target build comes from scripts/firmware.conf (S21_FIRMWARE=..., default
# G9910ZHSGHZB1); the kernel tree and LOCALVERSION must match it exactly.
# Usage: bash scripts/kernel-make.sh olddefconfig
#        bash scripts/kernel-make.sh modules_prepare
set -euo pipefail

S21_ROOT="${S21_ROOT_OVERRIDE:-$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)}"
. "$S21_ROOT/scripts/firmware.conf"
S21_KERNEL="$S21_KERNEL_TREE"
# Where the kernel tree was configured/built. Reuse the same O for an
# already-built tree (Module.symvers + generated headers must match it).
S21_OUT="${S21_OUT_DIR:-$S21_ROOT/out/stock-prepare}"

[ -d "$S21_KERNEL" ] || {
    echo "kernel tree missing: $S21_KERNEL" >&2
    echo "  (profile $S21_PDA; put the matching source tree there or set S21_KERNEL_TREE)" >&2
    exit 1
}
echo "-- firmware: $S21_MODEL $S21_PDA, vermagic $S21_EXPECTED_VERMAGIC" >&2
S21_TOOLCHAINS="${S21_TOOLCHAINS_DIR:-$S21_ROOT/toolchains}"
S21_CLANG="$S21_TOOLCHAINS/clang-r383902/bin"
S21_GNU="$S21_TOOLCHAINS/aarch64-gcc-4.9/bin"
S21_GNU32="$S21_TOOLCHAINS/arm-gcc-4.9/bin"
S21_HOST="$S21_TOOLCHAINS/host-tools/usr"

export PATH="$S21_CLANG:$S21_GNU:$S21_GNU32:$S21_HOST/bin:$PATH"
export BISON_PKGDATADIR="$S21_HOST/share/bison"
export PLATFORM_VERSION=11
export ANDROID_MAJOR_VERSION=r
# Samsung GPU Kconfig evaluates this numeric environment variable.
export SEC_BUILD_CONF_VENDOR_BUILD_OS=15

mkdir -p "$S21_OUT"
exec make -C "$S21_KERNEL" O="$S21_OUT" \
    ARCH=arm64 LLVM=1 LLVM_IAS=1 \
    CC="$S21_CLANG/clang" LD="$S21_CLANG/ld.lld" \
    CROSS_COMPILE="$S21_GNU/aarch64-linux-android-" \
    CROSS_COMPILE_COMPAT="$S21_GNU32/arm-linux-androideabi-" \
    CLANG_TRIPLE=aarch64-linux-gnu- \
    LOCALVERSION="$S21_LOCALVERSION" \
    KCFLAGS="$S21_KCFLAGS" \
    "$@"
