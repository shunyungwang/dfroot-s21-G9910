# DFRoot for S21 (SM-G9910, G9910ZHSGHZB1)

Ephemeral root for Samsung S21 (locked bootloader) via DirtyFrag (CVE-2026-43284),
plus a working KernelSU stack. Based on [diabl0w/DFRoot](https://github.com/diabl0w/DFRoot)
(`@diabl0w github/xda`); S21 port and everything below by the fork.

<p>
<img src="docs/ss-app.webp" width="240" alt="DirtyFrag app">
<img src="docs/ss-kernelsu.webp" width="240" alt="KernelSU working">
</p>

Current target (default profile in `scripts/firmware.conf`):

| | |
|---|---|
| Model | SM-G9910 (Galaxy S21 5G, `o1q`, Snapdragon 888, HK/TW/CN) |
| PDA | `G9910ZHSGHZB1` (One UI 7 / Android 15, framework CL 30959686) |
| Kernel | `5.4.274-qgki-30957850-abG9910ZHSGHZB1` (kernel CL 30957850) |

The original build this fork was audited on, `G991BXXSJHZC2` (SM-G991B,
changelist 30958140), is still a selectable profile
(`S21_FIRMWARE=G991BXXSJHZC2`).

This is a **non-GKI** vendor kernel: no GKI symbols/ABI, trimmed kallsyms,
CFI + PAC + RKP + DEFEX enforced. The LKM therefore resolves everything at
runtime (custom symbol resolver), uses tracepoint + task_work instead of
kprobes/text-patch, and never touches read-only tables. Expect per-firmware
porting (addresses, vermagic) — nothing here is drop-in for other builds.

> [!WARNING]
> No responsibility for damage. Reboot wipes root (LKM, no persistence).

## Port status for G9910ZHSGHZB1

Measured from this firmware's own `boot.img.lz4` → `Image` (kallsyms restored
with `vmlinux-to-elf`), not copied from HZC2:

| | |
|---|---|
| `uname -r` | `5.4.274-qgki-30957850-abG9910ZHSGHZB1` |
| `_text` | `0xffffffc010080000` (KASLR off: no `choose_random_location`, so `slide=0`) |
| `selinux_state` | `0xffffffc013285000` (`.bss`) |
| `selinux_enforcing` | `0xffffffc01343e554` (`.bss`) |
| `kallsyms_lookup_name` | `0xffffffc0103df9cc` (verified: real aarch64 prologue) |
| `sprint_symbol` | `0xffffffc0103e0458` (GPL export present) |
| config | `CONFIG_MODVERSIONS=y` (`__kcrctab_*`), CFI on (`module_layout.cfi_jt`) |

So `S21_SELINUX_STATE_ADDR` / `S21_SELINUX_ENFORCING_ADDR` / the scan anchor
are filled in and `df_stager` now clears both the two struct booleans and the
global `selinux_enforcing` int that `/sys/fs/selinux/enforce` reads.

`kko` is built from Samsung's own source for this exact build:

| | |
|---|---|
| Source | OSRC `SM-G9910_HKTW_15_Opensource.zip` (223 MB) + `…_G9910ZHSGHZB1.zip` delta |
| Tree | 5.4.274, configured from the shipped Image's own `.config` (see below) |
| Toolchain | clang r383902b1 (the exact compiler in the stock `Linux version` banner), `LLVM=1`, `ld.lld` |
| Vermagic | `5.4.274-qgki-30957850-abG9910ZHSGHZB1 SMP preempt mod_unload modversions aarch64` |
| `kko` | 21,979,048 bytes, sha256 `6c08c037…632d599` |

`CONFIG_MODVERSIONS=y` takes the symbol CRCs from that tree's own
`Module.symvers`, so a full kernel build (not `modules_prepare` alone) has to
run before `scripts/build-kko.sh` can link the LKM.

### The config must be the device's, not the defconfig's

The stock kernel is built with **ThinLTO + CFI** (`CONFIG_LTO_CLANG=y`,
`CONFIG_THINLTO=y`, `CONFIG_LD_IS_LLD=y`, `CONFIG_CFI_CLANG=y`), which changes
`struct module` and therefore the CRC of `module_layout` and every other
exported symbol. A module built from `vendor/o1q_chn_hkx_defconfig` alone (no
LTO/CFI) gets a different CRC table and `insmod` fails with
`failed to load …: Exec format error` (the kernel's `-ENOEXEC`); the manager
app then shows no root. Vermagic matches in that case — it is *not* the
problem, `modversions` is.

Samsung leaves the full config inside the kernel image, so it does not have to
be guessed:

```sh
python3 - <<'EOF'
d = open("Image", "rb").read()
s = d.find(b"IKCFG_ST") + 8
e = d.find(b"IKCFG_ED", s)
import gzip; open("device.config", "wb").write(gzip.decompress(d[s:e]))
EOF
```

Build with that file as `O=<dir>/.config` (only `CONFIG_LOCALVERSION` is
cleared there, because `kernel-make.sh` passes the tail as a make variable and
Samsung's Makefile appends it to `CONFIG_LOCALVERSION`). The kko in this repo
was rebuilt that way; `module_layout` moved from `0x163dca82` (defconfig
build) to `0xd7250e17` (device config build).

Not verified on hardware: the LKM compiles unmodified against this Snapdragon
tree, but the compatibility layer (`compat/*`, DEFEX/KDP/RKP/SELinux hooks)
was audited on the Exynos `G991BXXSJHZC2` (o1s) build and has not run on a
G9910 yet. A rejected hook there means a failed `insmod` or a panic.

Everything that is not a stock constant (exploit offsets, gadget search,
symbol scan) is discovered at runtime and is build-agnostic.

## Porting to another firmware

1. Pick the profile: add a `case` in `scripts/firmware.conf` with the model,
   PDA, kernel changelist and `5.4.x` version, plus the exact `uname -r`
   tail (`-<cl>-ab<PDA>`, and `-qgki-…` when the build has it); confirm
   against the device and against the Image's `Linux version` string:

   ```sh
   adb shell uname -r
   # 5.4.274-qgki-30957850-abG9910ZHSGHZB1
   ```

   `scripts/firmware-var.sh S21_EXPECTED_VERMAGIC` prints what kbuild will
   stamp — it must be identical, or `insmod` rejects the module.

2. Get the matching kernel and its symbols from the stock firmware package
   (AP tar), not from the phone (locked bootloader):

   ```sh
   lz4 -d boot.img.lz4 boot.img
   unpack_bootimg --boot_img boot.img --out boot_out   # AOSP mkbootimg tools
   gzip -dc boot_out/kernel > Image                    # Image is usually gz
   vmlinux-to-elf Image vmlinux.elf                    # pip: vmlinux-to-elf
   nm vmlinux.elf | grep -w -e selinux_state -e selinux_enforcing
   ```

   KASLR slide is 0 on this device, so the `nm` address is the live address:
   put it in `S21_SELINUX_STATE_ADDR`. Leave it empty if you cannot measure
   it — a guessed value is a store into arbitrary kernel memory (panic/Odin).

3. Build the KernelSU LKM against that tree and install the result as the
   app's `kko` asset (needs `toolchains/`; refuses to install on a vermagic
   mismatch, since that build would only fail at `insmod`):

   ```sh
   bash scripts/build-kko.sh
   ```

   Manual equivalent:

   ```sh
   S21_ROOT_OVERRIDE=/path/to/S21 bash scripts/build-kernelsu.sh KSU_VERSION=32601 \
     KSU_EXPECTED_SIZE=$(. scripts/manager-signing.env; echo $KSU_EXPECTED_SIZE) \
     KSU_EXPECTED_HASH=$(. scripts/manager-signing.env; echo $KSU_EXPECTED_HASH) \
     KSU_MANAGER_PACKAGE=me.weishu.kernelsu
   cp <built>/kernelsu.ko app/src/main/assets/kko
   ```

   The tree is configured and built once into `S21_OUT_DIR` (default
   `out/stock-prepare`) using `S21_TOOLCHAINS_DIR`; when the tree is already
   built, point both variables at that build's `O=`/toolchains instead of
   rebuilding it, because `Module.symvers` from the same `O=` is what makes the
   CRCs match:

   ```sh
   S21_KERNEL_TREE=/src/kernel-G9910ZHSGHZB1 S21_OUT_DIR=/src/out \
     S21_TOOLCHAINS_DIR=/src/toolchains bash scripts/build-kko.sh
   ```

   `build-kko.sh` reads `scripts/manager-signing.env` automatically: the LKM
   only recognises a manager APK signed with that certificate (currently the
   Android debug key of the machine that built
   `KernelSU_samsung-g9910-v2.2_32601.apk`).
   Re-signing the manager with another key means updating that file and
   rebuilding the LKM.

4. Review `kernel-ksu/compat/*` and `kernel-ksu/compat/s21_54.h`: their struct
   layouts and unexported-symbol workarounds were checked against HZC2's
   `5.4.242` tree. Same family should match, a diverged vendor tree will not.

5. `./build.sh` then `adb install -r dirtyfrag.apk`.

## What was built on top

- **Exploit → `sud` daemon** (`dfmod/sud.c`): stateless root shell over
  `/dev/.sud`. Every app-side call is one `sh -c` fork with output in `/dev/dfOUT`.
- **KernelSU LKM** (`kernel-ksu/`): su redirect + allowlist grant, throne/manager
  fd-install, per-namespace apex CA injection, lazy module umount, SELinux-hide
  hooks. Samsung KDP/RKP/DEFEX/CFI-safe (tracepoint + task_work only, no text patch).
- **UAPI 5 in the LKM** (`kernel-ksu/`): the manager shows "Kernel update
  required" whenever `managerUAPIVersion > kernelUAPIVersion`, so the LKM now
  reports the same `KERNEL_SU_UAPI_VERSION = 5` as `KernelSU-NEW/uapi`:
  scoped su-session driver fd (anon inode `[ksu_driver_su]`, installed after a
  successful `su` exec, gates the `allow_su_session` ioctls), `EVENT_SERVICES`
  (always answered "skip": `mrun.sh` owns the services stage, and letting
  ksud start them a second time has been seen to end in a watchdog reset),
  and the
  `KSU_FEATURE_FLAG_*` bits. UAPI 4's bundled flag stays unset — this is an
  LKM, which is what the manager should report.
- **`mrun.sh`** (device: `/data/adb/ksu/mrun.sh`): Magisk-style module runner —
  file-bind + dir-mirror mounts, CA staging, zygote/app-ns injection with verify,
  `/system_ext/bin` su+busybox mirror for bare-`su` in every shell.
- **`ksudshim.sh`**: manager-compatible `ksud` CLI over mrun (install/enable/
  disable/uninstall/action). `feature save` and friends are stubs (no daemon).
- **Manager**: built from `KernelSU-samsung-v2.2/manager` (versionCode 32601,
  versionName `samsung-g9910-v2.2`, Compose UI, compileSdk 37) and signed with
  `~/.android/debug.keystore` — the certificate `manager-signing.env` pins,
  so `kernel-ksu` accepts it. `KsuCli.createRootShell()` runs
  `nativeLibraryDir/libksud.so debug su`, so ksud is bundled as
  `app/src/main/jniLibs/arm64-v8a/libksud.so` (stripped, with
  `useLegacyPackaging` so it is extracted to disk); its fallback is a plain
  `su`, which this manager cannot use because the root shell must come from
  the driver fd. The same binary, unstripped, is `app/src/main/assets/ksud`
  (both built from `KernelSU-samsung-v2.2/userspace` by
  `scripts/build-ksud.sh`), which `Load KernelSU` deploys to
  `/data/adb/ksu/bin/ksud` and symlinks to `/data/adb/ksud`. The older `manager/`
  and `KernelSU-NEW/` trees are previous generations, kept for reference.
- **Post-root hardening** (`app/src/main/assets/dfharden.sh`, deployed to
  `/data/adb/ksu/dfharden.sh`, run by `Load KernelSU` right after `insmod`, and
  again after `mrun mounts` and after `mrun services`): closes zram writeback
  (`writeback_limit=0`) and sets `swappiness=0` so no new "mine" page is
  planted on the zram backing device, turns the reboot-on-warning watchdog
  paths into plain warnings (`panic_on_warn`, `panic_on_oops`, `panic`,
  `hung_task_panic`, `hung_task_timeout_secs=0`, `softlockup_panic`,
  `hardlockup_panic`, `panic_on_oom`) and disables the lockup detectors
  themselves (`watchdog_thresh=0`, `nmi_watchdog=0`). A one-shot write was not
  enough: init re-arms some of these on later property triggers, so the script
  leaves a `--watch` loop behind for 20 minutes (single instance via
  `/data/adb/ksu/log/.harden-watch.pid`), which is exactly the window in which
  the device used to reset itself. Every write and its before/after value goes
  to `/data/adb/ksu/log/hardening.log`, copied to
  `/sdcard/Download/dfroot-hardening.txt`. The same hardening used to live only
  in `dfmod/df_self.c`, which is *not* the module this port loads
  (`lkm/dirtyfrag.c` is), so it never ran.
- **Soft restart** (`ksud soft-reboot`): framework restart that keeps the LKM
  and its root alive. Pressing it must be immediate, so the fast path is a
  plain `SIGKILL` of `system_server`: init restarts zygote, which is the same
  path a system_server crash takes, and the screen reacts within a second.
  `stop`/`start` is now only the fallback for a domain where the signal is
  refused, and its 15 s budget is spent only in that case — the previous flow
  spent up to 30 s on a `stop` that could do nothing plus several seconds
  collecting services through `waitsys`, which is why the button looked frozen.
  Success is judged by the `system_server` pid changing, never by `stop`'s exit
  status (`stop` returns 0 even where `ctl.*` cannot be set). Once the framework
  is back, `mrun.sh services` is started *detached* (the kernel answers
  `EVENT_SERVICES` with "skip" on this port) so it cannot delay the caller.
  Every step, the SELinux domain (`/proc/self/attr/current`) and the `stop`/
  `start` output go to `/data/adb/ksu/log/soft-reboot.log`; if the framework
  never goes down, the log says so instead of pretending. The manager surfaces
  a refusal (toast) instead of ignoring the exit status.
- **Boot chain**: BOOT_COMPLETED posts a full-screen notification only — exploit
  and load run *exclusively* with the activity window open (background load =
  panic/Odin risk). Foreground guard aborts `insmod` if the window closes.

## Layout (self-contained clone)

- `dfmod/` — stager sources.
- `kernel-ksu/` — KernelSU LKM source.
- `KernelSU-samsung-v2.2/` — current manager + kernel + userspace sources; the
  shipped manager APK comes from `KernelSU-samsung-v2.2/manager`. Build steps
  (all required on a Windows checkout):

  ```sh
  bash scripts/build-ksud.sh        # WSL: builds aarch64 ksud -> libksud.so
  cd KernelSU-samsung-v2.2/manager
  export KSU_MANAGER_VERSION_CODE=32601 KSU_MANAGER_VERSION_NAME=samsung-g9910-v2.2
  ./gradlew :app:assembleRelease --no-daemon \
    -PKEYSTORE_FILE=$HOME/.android/debug.keystore -PKEYSTORE_PASSWORD=android \
    -PKEY_ALIAS=androiddebugkey -PKEY_PASSWORD=android
  ```

  `manager/local.properties` needs `sdk.dir`, and
  `manager/app/src/main/cpp/uapi` must be a real copy of `uapi/` (git stores
  it as a symlink, which a Windows checkout turns into a text file).
- `manager/` — previous-generation manager source (reference only).
- `scripts/` — `firmware.conf` (per-build profile), kernel build wrappers,
  and `build-kko.sh` (builds the LKM for the profile and installs it as the
  `kko` asset). Needs sibling `toolchains/` + `kernel-<PDA>/` trees via
  `S21_ROOT_OVERRIDE`, plus `ANDROID_HOME` SDK/NDK.
- `KernelSU-main/` — previous upstream KernelSU tree (reference).
  `kernel/configs/s21-5.4.fragment` carries the S21 5.4 LKM switches.
  The kernel module that actually loads on this
  device is `kernel-ksu/`, not this tree: its `infra/symbol_resolver.c` calls
  `kallsyms_lookup_name`, which Samsung 5.4 does not export.
- `lkm/` — legacy DirtyFrag module sources.
- External (NOT in repo): `toolchains/`, `kernel-<PDA>/`.

## Flow

Manual: open the app → **Launch Root** (exploit, window stays open) →
**Load KernelSU** when rooted → mounts + services.

Autoboot: reboot → tap the DFRoot notification (let it open full-screen)
→ window stays on → exploit → 2s settle → load KernelSU automatically.
Same result, no taps. Background load never happens (panic/Odin guard).

```sh
./build.sh
adb install -r dirtyfrag.apk
```

## Known issues / limits

- No Zygisk (LSPosed etc. install but never inject).(It may work after the latest updates, should be tested.)
- No `overlayfs` tricks anywhere near `/system` (hardlockup → watchdog reset).
- "Root works, then the phone reboots by itself a few minutes later": the
  exploit writes through spliced page-cache pages, and a stray block that lands
  on a zram writeback page makes the kernel panic (`zram decomp failed`) the
  next time that slot is read back — which is minutes later, not immediately.
  `dfharden.sh` stops new evictions and softens the watchdog panic paths, and
  `deploy.sh` now saves the *previous* boot's kernel console to
  `/data/adb/ksu/log/last-boot.txt` (and `/sdcard/Download/dfroot-last-boot.txt`)
  on the next load. That file is what identifies the remaining trigger: look for
  `zram`, `BUG`, `Unable to handle kernel`, `watchdog:`, `hung_task`.
- GHZB1 profile: addresses measured, `kko` rebuilt against the `5.4.274-qgki`
  tree with the device's own `.config` (LTO+CFI, modversions CRC + vermagic
  match), but the kernel side has still never been exercised on hardware —
  see "Port status".
