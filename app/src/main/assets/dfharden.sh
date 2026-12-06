#!/system/bin/sh
# dfharden.sh: post-root hardening for the DirtyFrag S21 port.
# Run as root, right after `insmod ... /dev/k.ko`.
#
# Why this exists ("root works, then the phone reboots itself after a few
# minutes"):
#
#  * The exploit writes through spliced page-cache pages. Round-0 verify
#    mismatches mean some blocks landed on pages it did not intend to touch
#    (the "stray" victims). When such a page belongs to zram's writeback
#    backing device, the next decompression of that slot hits
#    `zram decomp failed` -> BUG -> panic. zram only needs to read those
#    pages back minutes later, which is exactly the observed delay.
#  * A task blocked on such a page (or on the module load) can also be
#    killed by the lockup/hung-task watchdogs, which Samsung arms with
#    *_panic=1, so they reset the device instead of warning.
#  * Those knobs are also re-armed by init on later property triggers, which
#    is why one write right after insmod is not enough: `--watch` keeps
#    putting them back for the first 20 minutes, exactly the window in which
#    the reset used to happen.
#
# Nothing here touches the exploit or the KernelSU module; it only
#   - stops NEW zram evictions (writeback_limit=0) and new swap-out
#     (swappiness=0), so no fresh "mine" is planted,
#   - turns the reboot-on-warning watchdog paths into plain warnings, and
#   - disables the lockup detectors entirely (watchdog_thresh=0), because a
#     detector that cannot fire cannot reset the phone.
#
# The cost of the last part is honest: if the kernel really does lock up, the
# phone now hangs instead of rebooting itself (hold Power+Vol-Down to
# recover) - check /sdcard/Download/dfroot-last-boot.txt for the trigger.

LOGDIR=/data/adb/ksu/log
LOG=$LOGDIR/hardening.log
WPID=$LOGDIR/.harden-watch.pid
# The pidfile survives reboots; its number can then belong to any process.
BOOT_ID=$(cat /proc/sys/kernel/random/boot_id 2>/dev/null)
mkdir -p "$LOGDIR" 2>/dev/null

log() { echo "harden: $1"; [ -n "$QUIET" ] || echo "$(date '+%H:%M:%S') $1" >> "$LOG" 2>/dev/null; }

# Every knob this script owns: <sysctl path>=<value>. Missing paths are
# skipped (older/newer kernels differ), failed writes are reported.
KNOBS="
/sys/block/zram0/writeback_limit=0
/proc/sys/vm/swappiness=0
/proc/sys/vm/panic_on_oom=0
/proc/sys/kernel/panic_on_warn=0
/proc/sys/kernel/panic_on_oops=0
/proc/sys/kernel/panic=0
/proc/sys/kernel/hung_task_panic=0
/proc/sys/kernel/hung_task_timeout_secs=0
/proc/sys/kernel/softlockup_panic=0
/proc/sys/kernel/hardlockup_panic=0
/proc/sys/kernel/nmi_watchdog=0
/proc/sys/kernel/watchdog_thresh=0
"

# zram can expose more than zram0; hit every instance that exists.
for z in /sys/block/zram*/writeback_limit; do
    [ -e "$z" ] && KNOBS="$KNOBS
$z=0"
done

apply() {
    changed=0
    failed=0
    for kv in $KNOBS; do
        p=${kv%=*}
        v=${kv#*=}
        [ -e "$p" ] || continue
        cur=$(cat "$p" 2>/dev/null)
        [ "$cur" = "$v" ] && continue
        if echo "$v" > "$p" 2>/dev/null; then
            changed=$((changed + 1))
            [ -n "$QUIET" ] || log "$p: ${cur:-?} -> $v"
        else
            failed=$((failed + 1))
            [ -n "$QUIET" ] || log "FAILED $p = $v"
        fi
    done
    [ "$failed" -eq 0 ] || log "$failed knobs could not be written"
}

# --- watcher: re-apply for 20 minutes, silently --------------------------
if [ "$1" = "--watch" ]; then
    QUIET=1
    # The root shell that started us is owned by the exploit window and goes
    # away right after the load; without ignoring HUP the watcher dies with it
    # and the knobs drift back while the phone is still settling.
    trap '' HUP INT TERM
    # Record our own pid here rather than the pid of the launcher: setsid may
    # fork, and $! in the caller is then not the process that keeps running.
    echo "$BOOT_ID $$" > "$WPID" 2>/dev/null
    i=0
    while [ "$i" -lt 120 ]; do
        apply
        sleep 10
        i=$((i + 1))
    done
    log "watcher finished after 20 min"
    # Only clear the file while it still points at us; a second watcher must
    # not delete the pid of the one that is still running.
    [ "$(awk '{print $2}' "$WPID" 2>/dev/null)" = "$$" ] && rm -f "$WPID" 2>/dev/null
    exit 0
fi

# --- one-shot: apply, report, then leave the watcher behind --------------
log "== harden start (boot $(cat /proc/sys/kernel/random/boot_id 2>/dev/null))"
apply
log "state wb_limit=$(cat /sys/block/zram0/writeback_limit 2>/dev/null) swappiness=$(cat /proc/sys/vm/swappiness 2>/dev/null) watchdog_thresh=$(cat /proc/sys/kernel/watchdog_thresh 2>/dev/null) panic_on_warn=$(cat /proc/sys/kernel/panic_on_warn 2>/dev/null) hung_task_panic=$(cat /proc/sys/kernel/hung_task_panic 2>/dev/null)"
cp "$LOG" /sdcard/Download/dfroot-hardening.txt 2>/dev/null

# Liveness needs both halves: same boot, and the pid still exists.
watcher_alive() {
    [ -f "$WPID" ] || return 1
    [ "$(awk '{print $1}' "$WPID" 2>/dev/null)" = "$BOOT_ID" ] || return 1
    p=$(awk '{print $2}' "$WPID" 2>/dev/null)
    [ -n "$p" ] || return 1
    kill -0 "$p" 2>/dev/null
}

if watcher_alive; then
    log "watcher already running (pid $(awk '{print $2}' "$WPID" 2>/dev/null))"
else
    # setsid puts the watcher in its own session, so it outlives the root shell
    # (and the exploit window) that started it; nohup only covers HUP.
    if command -v setsid >/dev/null 2>&1; then
        setsid sh "$0" --watch >/dev/null 2>&1 &
    elif command -v busybox >/dev/null 2>&1 && \
         busybox --list 2>/dev/null | grep -qx setsid; then
        busybox setsid sh "$0" --watch >/dev/null 2>&1 &
    elif command -v nohup >/dev/null 2>&1; then
        nohup sh "$0" --watch >/dev/null 2>&1 &
    else
        sh "$0" --watch >/dev/null 2>&1 &
    fi
    log "watcher started"
fi
log done
