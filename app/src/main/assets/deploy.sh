#!/system/bin/sh
# deploy.sh: DFRoot asset'lerini hedeflere dagitir (tek sudShell cagrisi).
# Cagrilma: sh /data/user_de/0/df.root/deploy.sh
# 70-karakter sudShell sinirina takilmamak icin toplu is burada.
S=/data/user_de/0/df.root
D=/data/adb/ksu
L=$D/log
log() { echo "deploy: $1"; }
# Dizinler KOPYADAN ONCE (ilk kurulumda /data/adb yok; 2>/dev/null cp
# hatalarini da yutar => mrun.sh ENOENT'un rapor edilen sekli).
mkdir -p "$D/bin" "$L"
cp "$S/mrun.sh" "$S/ksudshim.sh" "$D/" 2>/dev/null
[ -f "$D/mrun.sh" ] || log "FAIL mrun.sh copy"
chmod 755 "$D/mrun.sh" "$D/ksudshim.sh" 2>/dev/null
cp "$S/su" "$D/bin/su" 2>/dev/null
cp "$S/ksud" "$D/bin/ksud" 2>/dev/null
cp "$S/ksudrain" "$D/bin/ksudrain" 2>/dev/null
cp "$S/ksuev" "$D/bin/ksuev" 2>/dev/null
cp "$S/busybox" "$D/bin/busybox" 2>/dev/null
cp "$S/dfharden.sh" "$D/dfharden.sh" 2>/dev/null
[ -f "$D/bin/su" ] || log "FAIL bin copies"
chmod 755 "$D/bin/su" "$D/bin/ksud" "$D/bin/ksudrain" "$D/bin/ksuev" "$D/bin/busybox" "$D/dfharden.sh" 2>/dev/null
chmod 755 "$D" "$D/bin" 2>/dev/null
chmod 755 /data/adb 2>/dev/null
ln -sf "$D/bin/ksud" /data/adb/ksud 2>/dev/null
sh "$D/mrun.sh" hint 2>/dev/null

# Once per boot: keep the PREVIOUS boot's kernel console. This is the only
# way to see why the phone reset itself ("root works, then it reboots a few
# minutes later") - after a reset root is gone, so it has to be collected
# here, on the next load, as root.
now=$(date +%s 2>/dev/null || echo 0)
up=$(cut -d. -f1 /proc/uptime 2>/dev/null || echo 0)
boot_at=$((now - up))
if [ ! -f "$L/last-boot.txt" ] || \
   [ "$(stat -c %Y "$L/last-boot.txt" 2>/dev/null || echo 0)" -lt "$boot_at" ]; then
    {
        echo "== dfroot last-boot capture $(date) =="
        echo "== previous boot console (pstore/last_kmsg) =="
        cat /sys/fs/pstore/console-ramoops* /sys/fs/pstore/dmesg-ramoops* /proc/last_kmsg 2>/dev/null
        echo "== dmesg, current boot (tail) =="
        dmesg 2>/dev/null | tail -n 200
    } > "$L/last-boot.txt" 2>/dev/null
    chmod 644 "$L/last-boot.txt" 2>/dev/null
    cp "$L/last-boot.txt" /sdcard/Download/dfroot-last-boot.txt 2>/dev/null
    log "captured last-boot.txt ($(wc -c < "$L/last-boot.txt" 2>/dev/null) bytes)"
fi

log "done"
