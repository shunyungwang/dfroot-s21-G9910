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
    init_event::on_boot_completed,
    ksucalls,
    module::{handle_updated_modules, prune_modules, regenerate_preinit_rc},
    utils::{self, switch_mnt_ns},
};

/// Every step of a soft reboot lands here (so a silent exit is impossible to
/// hide) and in logcat under the ksud tag.
const SOFT_REBOOT_LOG: &str = "/data/adb/ksu/log/soft-reboot.log";

/// On this port mrun.sh owns the module mounts/services stage, which is why the
/// kernel answers EVENT_SERVICES with "skip" (see
/// kernel-ksu/supercall/dispatch.c). A soft reboot must refresh both mounts and
/// services, and finish modules marked for removal, to apply manager changes.
const MRUN_PATH: &str = "/data/adb/ksu/mrun.sh";

/// A fresh system_server needs more than the `stop` side: zygote restarts,
/// services start in sequence.
const BOOT_TIMEOUT: Duration = Duration::from_secs(120);
/// Module scripts can take a while; refresh must finish before zygote starts.
const MODULE_REFRESH_TIMEOUT: Duration = Duration::from_secs(300);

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

/// Find app_process instances that own Android application zygotes. Restarting
/// system_server alone leaves these alive, so Zygisk modules stay in the old
/// zygote and are not reloaded after a soft reboot.
///
/// Upstream AOSP zygotes keep `--zygote` in their `/proc/<pid>/cmdline` for
/// life. This Samsung build does not: once the zygote finishes specializing
/// itself it rewrites argv0 down to a bare process name (`zygote64`/`zygote`),
/// dropping every flag, so `cmdline` is just that one NUL-terminated token
/// (observed on SM-G9910, `5.4.274-qgki-...-abG9910ZHSGHZB1`). Matching on
/// `--zygote` therefore never finds anything here and `soft_reboot()` aborted
/// every time with "no application zygote processes found". Match the bare
/// name instead, and still exclude the webview zygote, which is not restarted
/// by this path (it is a child of the 64-bit zygote and respawns on its own).
fn zygote_pids() -> Vec<i32> {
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
        let args: Vec<&str> = cmdline.split('\0').filter(|arg| !arg.is_empty()).collect();
        let is_zygote = args.contains(&"--zygote")
            || args
                .first()
                .map(|arg0| {
                    let base = arg0.rsplit('/').next().unwrap_or(arg0);
                    base == "zygote" || base == "zygote64" || base == "zygote32"
                })
                .unwrap_or(false);
        let is_webview = args.iter().any(|arg| arg.contains("webview_zygote"));
        if is_zygote && !is_webview {
            pids.push(pid);
        }
    }
    pids
}

fn wait_for_restarted_system_server(old: &[i32], timeout: Duration) -> Option<Vec<i32>> {
    let deadline = Instant::now() + timeout;
    loop {
        let pids = system_server_pids();
        if pids.iter().any(|pid| !old.contains(pid)) {
            return Some(pids);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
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

fn kill9(log: &mut StepLog, name: &str, pid: i32) -> bool {
    if unsafe { libc::kill(pid, libc::SIGKILL) } == 0 {
        log.step(&format!("SIGKILL {name} pid {pid}"));
        true
    } else {
        log.warn(&format!(
            "kill {name} pid {pid} failed: {}",
            std::io::Error::last_os_error()
        ));
        false
    }
}

fn run_mrun(log: &mut StepLog, command: &str, timeout: Duration) -> bool {
    let Some(mut child) = spawn_logged(
        log,
        &format!("mrun {command}"),
        Path::new("/system/bin/sh"),
        &[MRUN_PATH, command],
    ) else {
        return false;
    };
    wait_child(log, &format!("mrun {command}"), &mut child, timeout)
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

/// Returns `true` when the framework flipped the prop, `false` when the timeout
/// ran out. There is no unbounded wait: a framework that comes up without ever
/// setting `sys.boot_completed` (observed when a module kills a service during
/// startup) used to park this process here forever, and the module services at
/// the end of the restart never ran until the next real boot.
fn wait_for_boot_completed(timeout: Duration) -> Result<bool> {
    sys_prop::init().context("Failed to initialize system property API")?;
    let rp = resetprop();
    info!("waiting for boot complete (max {}s)", timeout.as_secs());
    let changed = rp
        .wait("sys.boot_completed", Some("0"), Some(timeout))
        .context("wait for sys.boot_completed failed")?;
    Ok(changed)
}

/// Restart the application zygotes after refreshing modules. Restarting only
/// system_server leaves the old zygotes alive, so Zygisk modules are not
/// reloaded even though their service scripts ran.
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

    if !Path::new(MRUN_PATH).exists() {
        let msg = format!("{MRUN_PATH} is missing; refusing a soft reboot without module refresh");
        log.warn(&msg);
        bail!(msg);
    }

    // Used only as a recovery attempt if init does not restart system_server
    // after the zygote processes are killed.
    let start = find_tool("start");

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

    log.step("refreshing modules before zygote restart");
    log.step(&format!("context: {}", selinux_context()));

    // A full boot applies install/update/removal before anything else (see
    // on_post_fs_data): modules_update/<id> is moved onto modules/<id>, then
    // modules marked `remove` are deleted. A soft reboot skipped both, so a
    // freshly installed/updated module (e.g. one whose install just copied
    // its files into modules_update/) stayed on its old, possibly-empty
    // modules/<id> forever and kept showing "needs reboot" even though
    // mounts and services were otherwise refreshed successfully.
    if let Err(error) = handle_updated_modules() {
        log.warn(&format!("handle updated modules failed: {error:#}"));
    }
    if let Err(error) = prune_modules() {
        log.warn(&format!("prune modules failed: {error:#}"));
    }
    if let Err(error) = regenerate_preinit_rc() {
        log.warn(&format!("regenerate preinit rc failed: {error:#}"));
    }

    let old = system_server_pids();
    log.step(&format!("system_server before: {old:?}"));

    let zygotes = zygote_pids();
    log.step(&format!("zygote processes before: {zygotes:?}"));
    if zygotes.is_empty() {
        log.warn("no application zygote processes found; refusing a partial soft reboot");
        log.step("done (failed)");
        unsafe { _exit(1) };
    }

    // Mount module changes while the old zygotes are still alive. The new
    // zygotes must inherit the updated mount view before loading Zygisk.
    if !run_mrun(&mut log, "refresh-mounts", MODULE_REFRESH_TIMEOUT) {
        log.warn("module mount refresh failed; leaving the current framework running");
        log.step("done (failed)");
        unsafe { _exit(1) };
    }

    if let Err(error) = reset_boot_completed() {
        log.warn(&format!("reset sys.boot_completed failed: {error:#}"));
    }

    let killed = zygotes
        .iter()
        .filter(|pid| kill9(&mut log, "zygote", **pid))
        .count();
    if killed == 0 {
        log.warn("could not signal any zygote; module code was refreshed but not reloaded");
        if let Err(error) = set_boot_completed("1") {
            log.warn(&format!("restore sys.boot_completed failed: {error:#}"));
        }
        log.step("done (failed)");
        unsafe { _exit(1) };
    }

    log.step(&format!("signalled {killed}/{} zygotes", zygotes.len()));
    let mut restarted = wait_for_restarted_system_server(&old, BOOT_TIMEOUT);
    if restarted.is_none() {
        log.warn("init did not start a new system_server; trying start");
        if let Some(start) = start.as_deref() {
            if let Some(mut child) = spawn_logged(&mut log, "start", start, &[]) {
                wait_child(&mut log, "start", &mut child, Duration::from_secs(30));
            }
        }
        restarted = wait_for_restarted_system_server(&old, BOOT_TIMEOUT);
    }

    match restarted {
        Some(pids) => {
            log.step(&format!("framework back: system_server {pids:?}"));
            match wait_for_boot_completed(BOOT_TIMEOUT) {
                Ok(true) => log.step("boot completed"),
                // Not a reason to skip the services below: they are what the
                // user asked for, and the framework is already up.
                Ok(false) => log.warn(
                    "sys.boot_completed did not flip within the timeout; starting module services anyway",
                ),
                Err(error) => log.warn(&format!("wait for boot completed failed: {error:#}")),
            }
            if !run_mrun(&mut log, "services", MODULE_REFRESH_TIMEOUT) {
                log.warn("module service scripts did not finish successfully");
            }
            on_boot_completed();
        }
        None => {
            log.warn("no replacement system_server after zygote restart; manual recovery is needed");
            if let Err(error) = set_boot_completed("1") {
                log.warn(&format!("restore sys.boot_completed failed: {error:#}"));
            }
            log.step("done (failed)");
            unsafe { _exit(1) };
        }
    }

    log.step("done");
    unsafe {
        _exit(0);
    }
}
