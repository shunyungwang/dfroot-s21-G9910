use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::fd::{AsRawFd, OwnedFd},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use libc::_exit;
use log::{info, warn};
use prop_rs_android::{resetprop::ResetProp, sys_prop};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::{MemfdFlags, Timespec, memfd_create},
    io::{Errno, FdFlags, fcntl_getfd, fcntl_setfd, read},
    pipe::{PipeFlags, pipe_with},
    process::{chdir, getuid},
};

use crate::{
    assets, defs,
    init_event::{on_boot_completed, on_post_fs_data, on_services, run_stage},
    ksucalls,
    module::ScriptWait,
    utils::{self, switch_mnt_ns},
};

const WAITSYS_FD_ENV: &str = "KSU_WAITSYS_FD";

/// Every step of an emulated soft reboot lands here (so a silent exit is
/// impossible to hide any more) and in logcat under the ksud tag.
const SOFT_REBOOT_LOG: &str = "/data/adb/ksu/log/soft-reboot.log";

/// On this port mrun.sh owns the module mounts/services stage, which is why
/// the kernel answers EVENT_SERVICES with "skip" (see
/// kernel-ksu/supercall/dispatch.c). After an emulated soft reboot that
/// stage has to be replayed by hand, otherwise modules and the zygote
/// injection stay dead until a real reboot.
const MRUN_PATH: &str = "/data/adb/ksu/mrun.sh";

/// `stop all` is asynchronous on paper but can take a while on Samsung.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a SIGKILLed system_server may take to disappear.
const KILL_GRACE: Duration = Duration::from_secs(15);
const START_TIMEOUT: Duration = Duration::from_secs(30);
/// A fresh system_server needs more than the `stop` side: zygote restarts,
/// services start in sequence.
const BOOT_TIMEOUT: Duration = Duration::from_secs(120);
const SERVICES_TIMEOUT: Duration = Duration::from_secs(120);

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

/// `stop`/`start` are looked up by bare name by upstream; a root shell whose
/// PATH came from another process can miss them, and `Command::new()` then
/// fails with ENOENT *after* the daemon has forked (invisible to the
/// manager). Resolve them up front instead.
fn find_tool(name: &str) -> Option<PathBuf> {
    for dir in ["/system/bin", "/system/xbin", "/vendor/bin", "/sbin"] {
        let path = Path::new(dir).join(name);
        if path.exists() {
            return Some(path);
        }
    }
    which::which(name).ok()
}

struct Waitsys {
    child: Child,
    read_fd: OwnedFd,
}

impl Waitsys {
    fn spawn() -> Result<Self> {
        let waitsys = assets::get_asset_data("waitsys").context("waitsys is not embedded")?;
        let executable_fd = memfd_create("waitsys", MemfdFlags::CLOEXEC)
            .context("failed to create waitsys memfd")?;
        let mut executable = File::from(executable_fd);
        executable
            .write_all(&waitsys)
            .context("failed to write waitsys to memfd")?;

        let (read_fd, write_fd) =
            pipe_with(PipeFlags::CLOEXEC).context("failed to create waitsys pipe")?;
        fcntl_setfd(
            &write_fd,
            fcntl_getfd(&write_fd).context("get write_fd flags")? & !FdFlags::CLOEXEC,
        )
        .context("set write_fd flags")?;

        let mut cmd = Command::new(format!("/proc/self/fd/{}", executable.as_raw_fd()));
        cmd.env(WAITSYS_FD_ENV, format!("{}", write_fd.as_raw_fd()));
        let child = cmd.spawn()?;

        drop(write_fd);
        drop(executable);
        Ok(Self { child, read_fd })
    }

    fn wait_for_signal(&self, expected: u8, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                bail!("timed out waiting for signal {expected}");
            }
            let remaining = Timespec::try_from(remaining)?;
            let mut poll_fd = [PollFd::new(&self.read_fd, PollFlags::IN)];
            let ready = match poll(&mut poll_fd, Some(&remaining)) {
                Err(Errno::INTR) => continue,
                result => result,
            }?;
            if ready == 0 {
                bail!("timed out waiting for signal {expected}");
            }

            let mut signal = [0_u8; 1];
            let bytes_read = match read(&self.read_fd, &mut signal) {
                Err(Errno::INTR) => continue,
                result => result,
            }?;
            ensure!(
                bytes_read == 1,
                "waitsys pipe closed before signal {expected}"
            );
            let signal = signal[0];
            ensure!(
                signal == expected,
                "unexpected waitsys signal {signal}, expected {expected}"
            );
            return Ok(());
        }
    }

    fn terminate(&mut self) -> Result<()> {
        self.child.kill().ok();
        self.child.wait().context("wait for waitsys")?;
        Ok(())
    }
}

impl Drop for Waitsys {
    fn drop(&mut self) {
        if let Err(error) = self.terminate() {
            warn!("failed to clean up waitsys: {error:#}");
        }
    }
}

fn terminate_waitsys(waitsys: &mut Option<Waitsys>) {
    if let Some(mut waitsys) = waitsys.take()
        && let Err(error) = waitsys.terminate()
    {
        warn!("failed to clean up waitsys: {error:#}");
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

/// Reading the SELinux domain is what explains a `stop` that does nothing:
/// uid 0 in an unlucky domain cannot set `ctl.*` properties at all.
fn selinux_context() -> String {
    std::fs::read_to_string("/proc/self/attr/current")
        .map(|value| value.trim_end_matches(['\0', '\n']).to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

/// `stop` leaves the framework down and `start` brings it back, but both can
/// silently do nothing (property permission, wrong domain). Verifying by pid
/// is the only way to tell a real framework restart from a no-op.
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
        std::thread::sleep(Duration::from_millis(150));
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
        log.step(&format!("killed pid {pid}"));
    } else {
        log.warn(&format!(
            "kill({pid}, SIGKILL) failed: {}",
            std::io::Error::last_os_error()
        ));
    }
}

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

    // Avoid running the stop/start dance against a mismatched kernel: the
    // manager would report a version error anyway.
    if let Err(error) = ksucalls::ensure_uapi_version_matched() {
        log.warn(&format!("{error:#}, soft reboot refused"));
        bail!("{error:#}");
    }

    let stop = match find_tool("stop") {
        Some(path) => path,
        None => {
            let msg = "`stop` not found in /system/bin (framework cannot be stopped)";
            log.warn(msg);
            bail!("{msg}");
        }
    };
    let start = match find_tool("start") {
        Some(path) => path,
        None => {
            let msg = "`start` not found in /system/bin (framework could not come back)";
            log.warn(msg);
            bail!("{msg}");
        }
    };
    log.step(&format!(
        "tools: {} / {}",
        stop.display(),
        start.display()
    ));

    // --- detach: the calling shell (and the manager) die with the framework.
    utils::daemonize_with(true, || -> Result<()> {
        if let Err(error) = switch_mnt_ns(1) {
            // Not fatal: stop/start still work from a plain root shell, and
            // aborting here used to leave the manager with "nothing happens".
            warn!("switch_mnt_ns(1) failed: {error:#} (continuing)");
        }
        if let Err(error) = chdir("/") {
            warn!("chdir(/) failed: {error:#}");
        }
        Ok(())
    })?;

    log.step("emulating soft reboot");
    log.step(&format!("context: {}", selinux_context()));
    let old_pids = system_server_pids();
    log.step(&format!("system_server before: {old_pids:?}"));
    if let Err(error) = reset_boot_completed() {
        log.warn(&format!("reset sys.boot_completed failed: {error:#}"));
    }
    run_stage(
        "emulated-soft-reboot",
        ScriptWait::Until(Instant::now() + defs::EMULATED_SOFT_REBOOT_TIMEOUT),
    );

    let mut waitsys = match Waitsys::spawn() {
        Ok(waitsys) => Some(waitsys),
        Err(error) => {
            log.warn(&format!("failed to start waitsys: {error:#}"));
            None
        }
    };
    let wait_after_stop = waitsys.as_ref().is_some_and(|waitsys| {
        if let Err(error) = waitsys.wait_for_signal(1, defs::WAITSYS_READY_TIMEOUT) {
            warn!("waitsys failed to collect services: {error:#}");
            false
        } else {
            true
        }
    });
    if !wait_after_stop {
        terminate_waitsys(&mut waitsys);
    }

    // --- stop the framework ---------------------------------------------
    // Success is judged by system_server actually going away, not by the exit
    // status: `stop` happily returns 0 in a domain that may not set ctl.*.
    let mut stop_child = spawn_logged(&mut log, "stop", &stop, &[]);
    let mut stopped = wait_for_no_system_server(STOP_TIMEOUT);
    if let Some(child) = stop_child.as_mut() {
        wait_child(&mut log, "stop", child, Duration::from_secs(5));
    }
    if stopped {
        log.step("framework stopped");
    } else {
        log.warn("`stop` did not stop the framework; killing system_server instead");
        for pid in system_server_pids() {
            kill9(&mut log, pid);
        }
        stopped = wait_for_no_system_server(KILL_GRACE);
        if stopped {
            log.step("framework stopped by killing system_server");
        } else {
            log.warn("framework is still alive (uid/SELinux?); a real reboot is needed");
        }
    }

    if let Some(waitsys) = waitsys.as_ref()
        && let Err(error) = waitsys.wait_for_signal(2, defs::WAITSYS_STOP_TIMEOUT)
    {
        warn!("waitsys failed while waiting for services to stop: {error:#}");
    }
    terminate_waitsys(&mut waitsys);

    log.step("post-fs-data");
    if let Err(error) = on_post_fs_data() {
        // Never abort here: doing so used to leave the framework stopped
        // (black screen) with no `start` and no explanation.
        log.warn(&format!("on_post_fs_data failed: {error:#}"));
    }

    // --- bring the framework back ---------------------------------------
    // `start` is issued even after a kill: init restarts zygote on its own, and
    // an extra `start` is a cheap no-op for services that are already up.
    let mut start_child = spawn_logged(&mut log, "start", &start, &[]);
    if let Some(child) = start_child.as_mut() {
        wait_child(&mut log, "start", child, START_TIMEOUT);
    }

    let restarted = if stopped {
        let pids = wait_for_system_server(BOOT_TIMEOUT);
        match pids.as_ref() {
            Some(pids) => log.step(&format!("framework back: system_server {pids:?}")),
            None => log.warn(&format!(
                "no system_server after {}s; a real reboot is needed to recover",
                BOOT_TIMEOUT.as_secs()
            )),
        }
        pids
    } else {
        log.warn("nothing was stopped, so nothing was restarted");
        None
    };

    if let Some(pids) = restarted.as_ref() {
        log.step("services");
        if Path::new(MRUN_PATH).exists() {
            // EVENT_SERVICES is answered with "skip" by this port's kernel, so
            // ksud's own services stage would return immediately; mrun owns it.
            let mut child = spawn_logged(
                &mut log,
                "mrun services",
                Path::new("/system/bin/sh"),
                &[MRUN_PATH, "services"],
            );
            if let Some(child) = child.as_mut() {
                wait_child(&mut log, "mrun services", child, SERVICES_TIMEOUT);
            }
        } else {
            on_services();
        }
        log.step(&format!("system_server after: {pids:?}"));

        if let Err(error) = wait_for_boot_completed() {
            log.warn(&format!("wait for boot completed failed: {error:#}"));
        }
        log.step("boot completed");
        on_boot_completed();
    } else if let Err(error) = set_boot_completed("1") {
        // Do not leave the device advertising a half-booted state.
        log.warn(&format!("restore sys.boot_completed failed: {error:#}"));
    }

    log.step("done");
    unsafe {
        _exit(0);
    }
}
