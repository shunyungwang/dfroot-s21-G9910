#!/system/bin/sh
# dfharden.sh: post-root hardening for the DirtyFrag S21 port.
# Run as root, right after `insmod ... /dev/k.ko`.
#
# Why this exists ("root works, then the phone reboots itself after a few
# minutes"):

#  * The exploit writes through spliced page-cache pages. Round-0 verify
#    mismatches mean some blocks landed on pages it did not intend to touch
#    (the "stray" victims). When such a page belongs to zram's writeback
#    backing device, the next decompression of that slot hits
#    `zram decomp failed` -> BUG -> panic. zram only needs to read those
#    pages back minutes later, which is exactly the observed delay.
#  * A task blocked on such a page (or on the module load) can also be
#    killed by the lockup/hung-task watchdogs, which Samsung arms with
#    *_panic=1, so they reset the device instead of warning.
#
# Nothing here touches the exploit or the KernelSU module; it only
#   - stops NEW zram evictions (writeback_limit=0) and new swap-out
#     (swappiness=0), so no fresh "mine" is planted, and
#   - turns the reboot-on-warning watchdog paths into plain warnings.
#
# The cost of the second part is honest: if the kernel really does lock up,
# the phone now hangs instead of rebooting itself (hold Power+Vol-Down to
# recover) - check /data/adb/ksu/log/last-boot.txt for the trigger.

log() { echo "harden: $1"; }

w() { # w <path> <value>
    if [ ! -e "$1" ]; then
        log "skip $1 (absent)"
        return 0
    fi
    if echo "$2" > "$1" 2>/dev/null; then
        log "$1 = $2"
    else
        log "FAILED $1 = $2"
    fi
}

# 1) zram: no new evictions of compressed pages to the backing device.
#    (Existing bdev pages stay mines; this stops planting more.)
for z in /sys/block/zram*/writeback_limit; do
    [ -e "$z" ] && w "$z" 0
done
w /proc/sys/vm/swappiness 0

# 2) Keep the device alive instead of letting a watchdog reset it.
w /proc/sys/kernel/panic_on_warn 0
w /proc/sys/kernel/hung_task_panic 0
w /proc/sys/kernel/softlockup_panic 0
w /proc/sys/kernel/hardlockup_panic 0
w /proc/sys/vm/panic_on_oom 0

# 3) One-line state so the app console shows whether it actually took.
log "zram wb_limit=$(cat /sys/block/zram0/writeback_limit 2>/dev/null) swappiness=$(cat /proc/sys/vm/swappiness 2>/dev/null) hung_task_panic=$(cat /proc/sys/kernel/hung_task_panic 2>/dev/null)"
log done
