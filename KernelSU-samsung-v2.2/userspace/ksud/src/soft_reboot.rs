use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use libc::_exit;
use log::{info, warn};
use prop_rs_android::{resetprop::ResetProp, sys_prop};
use rustix::process::{chdir, getuid};

use crate::{
    init_event::{on_boot_completed, on_services},
    ksucalls,
    utils::{self, switch_mnt_ns},
};

/// Every step of a soft reboot lands here (so a silent exit is impossible to
/// hide) and in logcat under the ksud tag.
const SOFT_REBOOT_LOG: &str = "/data/adb/ksu/log/soft-reboot.log";

/// On this port mrun.sh owns the module mounts/services stage, which is why the
/// kernel answers EVENT_SERVICES with "skip" (see
/// kernel-ksu/supercall/dispatch.c). After a framework restart that stage has
/// to be replayed by hand, otherwise module services stay dead until a real
/// reboot.
const MRUN_PATH: &str = "/data/adb/ksu/mrun.sh";

/// How long a SIGKILLed system_server may take to disappear.
const KILL_GRACE: Duration = Duration::from_secs(10);
/// `stop all` is asynchronous and can take a while on Samsung.
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
/// A fresh system_server needs more than the `stop` side: zygote restarts,
/// services start in sequence.
const BOOT_TIMEOUT: Duration = Duration::from_secs(120);

struct StepLog {
    file: Option<File>,
    started: Instant,
}

impl StepLog {
    fn new() -> Self {
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(SOFT_REBOOT_LOG)
            .ok()
            .or_else(|| {
                // /data/adb/ksu may not exist yet on a fresh install.
                let parent = Path::new(SOFT_REBOOT_LOG).parent()?;
                std::fs::create_dir_all(parent).ok()?;
                OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(SOFT_REBOOT_LOG)
                    .ok()
            });
        let mut log = Self {
            file,
            started: Instant::now(),
        };
        let uid = getuid().as_raw();
        log.step(&format!("=== soft reboot requested (uid={uid}) ==="));
        log
    }

    fn step(&mut self, msg: &str) {
        info!("{msg}");
        if let Some(file) = self.file.as_mut() {
            let _ = writeln!(file, "[{:>7.2}s] {msg}", self.started.elapsed().as_secs_f64());
            let _ = file.flush();
        }
    }

    fn warn(&mut self, msg: &str) {
        warn!("{msg}");
        if let Some(file) = self.file.as_mut() {
            let _ = writeln!(
                file,
                "[{:>7.2}s] WARN {msg}",
                self.started.elapsed().as_secs_f64()
            );
            let _ = file.flush();
        }
    }
}

/// `stop`/`start` are looked up by bare name upstream; a root shell whose PATH
/// came from another process can miss them, and `Command::new()` then fails with
/// ENOENT *after* the daemon has forked (invisible to the manager).
fn find_tool(name: &str) -> Option<PathBuf> {
    for dir in ["/system/bin", "/system/xbin", "/vendor/bin", "/sbin"] {
        let path = Path::new(dir).join(name);
        if path.exists() {
            return Some(path);
        }
    }
    which::which(name).ok()
}

/// Reading the SELinux domain is what explains a `stop` that does nothing:
/// uid 0 in an unlucky domain cannot set `ctl.*` properties at all.
fn selinux_context() -> String {
    std::fs::read_to_string("/proc/self/attr/current")
        .map(|value| value.trim_end_matches(['\0', '\n']).to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

/// `stop` returns 0 in a domain that may not set `ctl.*`, so the outcome is
/// judged by the pid: a framework that did not go away did not restart.
fn system_server_pids() -> Vec<i32> {
    let mut pids = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<i32>().ok()) else {
            continue;
        };
        let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        let cmdline = String::from_utf8_lossy(&cmdline);
        let argv0 = cmdline.split('\0').next().unwrap_or_default();
        if argv0.rsplit('/').next() == Some("system_server") {
            pids.push(pid);
        }
    }
    pids
}

fn wait_for_no_system_server(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if system_server_pids().is_empty() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn wait_for_system_server(timeout: Duration) -> Option<Vec<i32>> {
    let deadline = Instant::now() + timeout;
    loop {
        let pids = system_server_pids();
        if !pids.is_empty() {
            return Some(pids);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn spawn_logged(log: &mut StepLog, label: &str, program: &Path, args: &[&str]) -> Option<Child> {
    log.step(&format!(
        "{label}: {} {}",
        program.display(),
        args.join(" ")
    ));
    let mut cmd = Command::new(program);
    cmd.args(args);
    // Whatever stop/start print lands in the same file: their diagnostics are
    // the only clue when the framework refuses to go down.
    if let Ok(output) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(SOFT_REBOOT_LOG)
    {
        match output.try_clone() {
            Ok(errors) => {
                cmd.stdout(Stdio::from(output));
                cmd.stderr(Stdio::from(errors));
            }
            Err(_) => {
                cmd.stdout(Stdio::from(output));
            }
        }
    }
    match cmd.spawn() {
        Ok(child) => Some(child),
        Err(error) => {
            log.warn(&format!("{label} failed to start: {error}"));
            None
        }
    }
}

fn wait_child(log: &mut StepLog, label: &str, child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    log.step(&format!("{label} exited 0"));
                } else {
                    log.warn(&format!("{label} exited with {status}"));
                }
                return status.success();
            }
            Ok(None) => {}
            Err(error) => {
                log.warn(&format!("{label} wait failed: {error}"));
                return false;
            }
        }
        if Instant::now() >= deadline {
            log.warn(&format!(
                "{label} still running after {}s",
                timeout.as_secs()
            ));
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn kill9(log: &mut StepLog, pid: i32) {
    if unsafe { libc::kill(pid, libc::SIGKILL) } == 0 {
        log.step(&format!("SIGKILL system_server pid {pid}"));
    } else {
        log.warn(&format!(
            "kill({pid}, SIGKILL) failed: {}",
            std::io::Error::last_os_error()
        ));
    }
}

const fn resetprop() -> ResetProp {
    ResetProp {
        skip_svc: true,
        persistent: false,
        persist_only: false,
        verbose: false,
        show_context: false,
        rebuild: false,
    }
}

fn set_boot_completed(value: &str) -> Result<()> {
    sys_prop::init().context("Failed to initialize system property API")?;
    resetprop()
        .set("sys.boot_completed", value)
        .with_context(|| format!("Failed to set sys.boot_completed to {value}"))?;
    Ok(())
}

fn reset_boot_completed() -> Result<()> {
    // Set prop value to 0 in advance to ensure resetprop -w works
    info!("reset boot complete prop to 0");
    set_boot_completed("0")
}

fn wait_for_boot_completed() -> Result<()> {
    sys_prop::init().context("Failed to initialize system property API")?;
    let rp = resetprop();
    info!("waiting for boot complete");
    rp.wait("sys.boot_completed", Some("0"), None)
        .context("wait for sys.boot_completed failed")?;
    Ok(())
}

/// Immediate framework restart.
///
/// Pressing the button used to spend seconds on the `waitsys` service
/// collection and up to 30 s waiting for a `stop` that may never do anything,
/// so the manager looked frozen and nothing visibly happened. system_server is
/// SIGKILLed first instead: init restarts zygote, which is the same path a
/// system_server crash takes, and it is visible within a second. `stop`/`start`
/// stay as a fallback for the case where the signal is refused.
pub fn soft_reboot() -> Result<()> {
    let mut log = StepLog::new();

    // --- preflight: everything here runs before the daemon fork, so the
    // --- caller (manager / terminal) actually sees the exit status.
    if getuid().as_raw() != 0 {
        let msg = format!(
            "soft reboot needs uid 0, running as uid {}",
            getuid().as_raw()
        );
        log.warn(&msg);
        bail!("{msg}");
    }

    // Avoid restarting the framework against a mismatched kernel: the manager
    // would report a version error anyway.
    if let Err(error) = ksucalls::ensure_uapi_version_matched() {
        log.warn(&format!("{error:#}, soft reboot refused"));
        bail!("{error:#}");
    }

    // Only the fallback path needs these; the kill path works without them.
    let stop = find_tool("stop");
    let start = find_tool("start");
    if stop.is_none() || start.is_none() {
        log.warn("/system/bin/stop|start not found; only the kill path is available");
    }

    // --- detach: the calling shell (and the manager) die with the framework.
    utils::daemonize_with(true, || -> Result<()> {
        if let Err(error) = switch_mnt_ns(1) {
            warn!("switch_mnt_ns(1) failed: {error:#} (continuing)");
        }
        if let Err(error) = chdir("/") {
            warn!("chdir(/) failed: {error:#}");
        }
        Ok(())
    })?;

    log.step("restarting framework");
    log.step(&format!("context: {}", selinux_context()));
    let old = system_server_pids();
    log.step(&format!("system_server before: {old:?}"));
    if let Err(error) = reset_boot_completed() {
        log.warn(&format!("reset sys.boot_completed failed: {error:#}"));
    }

    // --- fast path -------------------------------------------------------
    for pid in &old {
        kill9(&mut log, *pid);
    }
    let by_kill = !old.is_empty() && wait_for_no_system_server(KILL_GRACE);
    let mut down = by_kill;
    if down {
        log.step("framework is down (SIGKILL)");
    } else {
        // --- fallback: graceful stop, only when the signal was refused ----
        log.warn("SIGKILL did not take effect; falling back to stop/start");
        if let Some(stop) = stop.as_deref() {
            let mut child = spawn_logged(&mut log, "stop", stop, &[]);
            down = wait_for_no_system_server(STOP_TIMEOUT);
            if let Some(child) = child.as_mut() {
                wait_child(&mut log, "stop", child, Duration::from_secs(3));
            }
        }
        if down {
            log.step("framework is down (stop)");
        }
    }

    if !down {
        log.warn("framework is still alive (uid/SELinux?); a real reboot is needed");
        if let Err(error) = set_boot_completed("1") {
            log.warn(&format!("restore sys.boot_completed failed: {error:#}"));
        }
        log.step("done");
        unsafe { _exit(0) };
    }

    // A killed system_server comes back on its own (init restarts zygote); only
    // a `stop` needs the matching `start`.
    if start.is_some() && !by_kill {
        if let Some(start) = start.as_deref() {
            let mut child = spawn_logged(&mut log, "start", start, &[]);
            if let Some(child) = child.as_mut() {
                wait_child(&mut log, "start", child, Duration::from_secs(30));
            }
        }
    }

    match wait_for_system_server(BOOT_TIMEOUT) {
        Some(pids) => {
            log.step(&format!("framework back: system_server {pids:?}"));
            // Module service scripts again, but detached: they take minutes and
            // must not hold the button (or this log) hostage.
            log.step("services (detached)");
            if Path::new(MRUN_PATH).exists() {
                let _ = spawn_logged(
                    &mut log,
                    "mrun services",
                    Path::new("/system/bin/sh"),
                    &[MRUN_PATH, "services"],
                );
            } else {
                on_services();
            }
            if let Err(error) = wait_for_boot_completed() {
                log.warn(&format!("wait for boot completed failed: {error:#}"));
            }
            log.step("boot completed");
            on_boot_completed();
        }
        None => {
            log.warn(&format!(
                "no system_server after {}s; a real reboot is needed to recover",
                BOOT_TIMEOUT.as_secs()
            ));
            if let Err(error) = set_boot_completed("1") {
                log.warn(&format!("restore sys.boot_completed failed: {error:#}"));
            }
        }
    }

    log.step("done");
    unsafe {
        _exit(0);
    }
}
