#!/usr/bin/env bash
# Build the KernelSU LKM for the firmware in scripts/firmware.conf and install
# it as the app's kko asset (vermagic/CRC are per build: see README).
#
# Run on Linux (or WSL2) — a Windows shell cannot build Samsung 5.4 modules.
#
#   bash scripts/build-kko.sh
#   S21_KERNEL_TREE=/src/kernel-G9910ZHSGHZB1 bash scripts/build-kko.sh
#   S21_ALLOW_VERMAGIC_MISMATCH=1 bash scripts/build-kko.sh   # install anyway
#
# Requires:
#   - the kernel source tree of the selected profile ($S21_KERNEL_TREE),
#     configured with the DEVICE's own .config (extracted from the Image via
#     IKCFG_ST, see README): the stock kernel is ThinLTO+CFI, so a build from
#     the plain defconfig has different symbol CRCs and insmod rejects it with
#     ENOEXEC ("Exec format error").
#   - toolchains/ prebuilts that scripts/kernel-make.sh points at:
#       clang-r383902/bin, aarch64-gcc-4.9/bin, arm-gcc-4.9/bin, host-tools/usr
set -euo pipefail

S21_ROOT="${S21_ROOT_OVERRIDE:-$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)}"
# shellcheck source=scripts/firmware.conf
. "$S21_ROOT/scripts/firmware.conf"

KERNEL_SRC="$S21_KERNEL_TREE"
KSU_SRC="$S21_ROOT/kernel-ksu"

# Manager APK signature the LKM must trust (scripts/manager-signing.env).
KSU_SIGN_ARGS=()
if [ -f "$S21_ROOT/scripts/manager-signing.env" ]; then
    # shellcheck disable=SC1091
    . "$S21_ROOT/scripts/manager-signing.env"
    KSU_SIGN_ARGS=(KSU_EXPECTED_SIZE="$KSU_EXPECTED_SIZE"
                   KSU_EXPECTED_HASH="$KSU_EXPECTED_HASH")
fi
OUT="${S21_OUT_DIR:-$S21_ROOT/out/stock-prepare}"
TOOLCHAINS="${S21_TOOLCHAINS_DIR:-$S21_ROOT/toolchains}"
ASSET="$S21_ROOT/app/src/main/assets/kko"

die() { echo "build-kko: $*" >&2; exit 1; }

[ -d "$KERNEL_SRC" ] || die "kernel tree missing: $KERNEL_SRC
  put the $S21_PDA source tree there, or set S21_KERNEL_TREE=..."
command -v make >/dev/null 2>&1 || die "make not found: run this on Linux/WSL"
for d in clang-r383902/bin aarch64-gcc-4.9/bin arm-gcc-4.9/bin host-tools/usr; do
    [ -d "$TOOLCHAINS/$d" ] || die "toolchain missing: $TOOLCHAINS/$d"
done

echo "-- firmware : $S21_MODEL $S21_PDA"
echo "-- kernel   : $KERNEL_SRC (O=$OUT)"
echo "-- vermagic : $S21_EXPECTED_VERMAGIC"
if [ ${#KSU_SIGN_ARGS[@]} -gt 0 ]; then
    echo "-- manager  : size=$KSU_EXPECTED_SIZE hash=${KSU_EXPECTED_HASH:0:16}…"
fi

# 1. Prepare the tree once (generated headers + Module.symvers).
if [ ! -s "$OUT/Module.symvers" ]; then
    echo "-- modules_prepare"
    bash "$S21_ROOT/scripts/kernel-make.sh" modules_prepare
fi

# 2. KernelSU LKM, S21 profile (5.4, non-GKI, Samsung KDP/RKP/DEFEX).
echo "-- building kernelsu.ko"
bash "$S21_ROOT/scripts/kernel-make.sh" \
    M="$KSU_SRC" src="$KSU_SRC" \
    CONFIG_KSU=m CONFIG_KSU_S21_54=y \
    CONFIG_KSU_SAMSUNG_KDP=y CONFIG_KSU_SAMSUNG_RKP=y \
    CONFIG_KSU_SAMSUNG_DEFEX=y CONFIG_KSU_SAMSUNG_NO_PATCH_TEXT=y \
    KSU_VERSION=32601 KSU_MANAGER_PACKAGE=me.weishu.kernelsu \
    "${KSU_SIGN_ARGS[@]}" \
    modules

# The .ko lands next to the module sources for an external-module build
# (M=); older in-tree builds put it under $OUT.
KO=$(find "$KSU_SRC" "$OUT" -maxdepth 2 -name kernelsu.ko -type f -print 2>/dev/null | head -1)
[ -n "$KO" ] || die "kernelsu.ko was not produced under $KSU_SRC or $OUT"

# 3. Check the vermagic before it reaches the asset: insmod rejects a
#    mismatch with ENOEXEC, and a wrong CRC/-modversions build is unusable.
# grep -a instead of binutils' strings: vermagic is one NUL-terminated
# .modinfo string that CONTAINS spaces ("... SMP preempt mod_unload ..."),
# so the match runs to the next control byte, not to the next space.
GOT=$(LC_ALL=C grep -a -o 'vermagic=[^[:cntrl:]]*' "$KO" | head -1 | cut -d= -f2- || true)
echo "-- built vermagic: ${GOT:-<none>}"
if [ "$GOT" != "$S21_EXPECTED_VERMAGIC" ]; then
    echo "build-kko: vermagic mismatch" >&2
    echo "  want: $S21_EXPECTED_VERMAGIC" >&2
    echo "  got : ${GOT:-<none>}" >&2
    [ "${S21_ALLOW_VERMAGIC_MISMATCH:-0}" = "1" ] || die "refusing to install (set S21_ALLOW_VERMAGIC_MISMATCH=1 to override)"
fi

# 4. Install into the app assets (atomic replace keeps the old file on error).
cp -f "$KO" "$ASSET.new"
mv -f "$ASSET.new" "$ASSET"
echo "-- installed: $ASSET ($(stat -c %s "$ASSET" 2>/dev/null || wc -c <"$ASSET") bytes)"
echo "OK: rebuild the APK (./build.sh) and install it"
