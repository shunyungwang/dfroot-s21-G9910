#!/bin/bash
# Build KernelSU-NEW's ksud for arm64 Android from WSL.
#
# The Windows NDK ships only a windows-x86_64 LLVM, so its sysroot (host
# independent) is reused with the distro's clang/lld.
set -euo pipefail
. /root/.cargo/env

# Which userspace tree to build (KernelSU-NEW by default; point it at
# KernelSU-samsung-v2.2 to match that manager).
SRC=${S21_KSU_TREE:-/mnt/d/Downloads/Compressed/dfroot-s21-master/KernelSU-NEW}
# Version stamped into ksud; must equal the manager's versionCode/versionName.
KSUD_CODE=${S21_KSUD_VERSION_CODE:-32601}
KSUD_NAME=${S21_KSUD_VERSION_NAME:-G9910-V1.0}
BUILD_DIR=${S21_KSUD_BUILD_DIR:-/root/ksun}
NDKHOST=/mnt/c/Users/Shunyung/AppData/Local/Android/Sdk/ndk/29.0.14206865/toolchains/llvm/prebuilt/windows-x86_64
SYS=$NDKHOST/sysroot
API=31

[ -d "$SYS" ] || { echo "sysroot missing: $SYS" >&2; exit 1; }
apt-get install -y -qq libclang-dev >/dev/null 2>&1 || true

# NDK ships libunwind.a inside its own clang resource dir; the distro clang
# does not know that path, so it is added to the linker search path.
CLANG_LIB=$(ls -d "$NDKHOST"/lib/clang/*/lib/linux/aarch64 2>/dev/null | head -1)
echo "CLANG_LIB=$CLANG_LIB"

printf '#!/bin/sh\nexec clang --target=aarch64-linux-android%s --sysroot=%s -fuse-ld=lld -L%s "$@"\n' \
    "$API" "$SYS" "$CLANG_LIB" > /root/ndk-clang
chmod +x /root/ndk-clang
cat /root/ndk-clang

rm -rf "$BUILD_DIR"
cp -r "$SRC" "$BUILD_DIR"
rm -rf "$BUILD_DIR/manager" "$BUILD_DIR/website"
# No git checkout here, so stamp the port's version instead of 0.0.0.
sed -i "s/(0, \"0.0.0\".to_string())/($KSUD_CODE, \"$KSUD_NAME\".to_string())/" \
    "$BUILD_DIR/userspace/ksud/build.rs"
grep -n "to_string()" "$BUILD_DIR/userspace/ksud/build.rs" | head -3 || true

LIBCLANG_DIR=/usr/lib/llvm-18/lib
echo "LIBCLANG_DIR=$LIBCLANG_DIR"
LLVM_AR=/usr/lib/llvm-18/bin/llvm-ar
[ -x "$LLVM_AR" ] || LLVM_AR=$(command -v llvm-ar)

cd "$BUILD_DIR"
env \
    LIBCLANG_PATH="$LIBCLANG_DIR" \
    "CC_aarch64-linux-android=/root/ndk-clang" \
    "CXX_aarch64-linux-android=/root/ndk-clang" \
    "AR_aarch64-linux-android=$LLVM_AR" \
    CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=/root/ndk-clang \
    "BINDGEN_EXTRA_CLANG_ARGS_aarch64-linux-android=--target=aarch64-linux-android$API --sysroot=$SYS" \
    KSU_PACKAGE_NAME=me.weishu.kernelsu \
    cargo build --release --target aarch64-linux-android -p ksud

ls -l target/aarch64-linux-android/release/ksud
file target/aarch64-linux-android/release/ksud 2>/dev/null || true
