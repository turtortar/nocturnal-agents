//! A command that ends with this app: it runs inside a Windows job that ends every process in it
//! when this app exits or crashes. Used for `colab status`.

#[cfg(windows)]
use crate::util::Res;
use std::path::Path;
#[cfg(windows)]
use std::process::Child;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A Windows job that ends every process in it when its last handle closes: at `close`, when the
/// session is dropped, and when this app crashes. Without it a server an agent started would stay.
#[cfg(windows)]
struct Job(windows::Win32::Foundation::HANDLE);
#[cfg(windows)]
unsafe impl Send for Job {} // a process-wide handle, used by one owner

#[cfg(windows)]
impl Job {
    fn around(child: &Child) -> Res<Job> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
        };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            let job = Job(CreateJobObjectW(None, None).map_err(|e| e.to_string())?);
            SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&raw const info).cast(), std::mem::size_of_val(&info) as u32).map_err(|e| e.to_string())?;
            AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle())).map_err(|e| e.to_string())?;
            Ok(job)
        }
    }
}

/// Let a process that was created suspended run (the standard library does not keep its thread).
#[cfg(windows)]
fn resume_process(pid: u32) -> Res<()> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next};
    use windows::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
    let mut e = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
    let mut resumed = false;
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).map_err(|e| e.to_string())?;
        let mut more = Thread32First(snap, &mut e).is_ok();
        while more {
            if e.th32OwnerProcessID == pid
                && let Ok(t) = OpenThread(THREAD_SUSPEND_RESUME, false, e.th32ThreadID)
            {
                resumed |= ResumeThread(t) != u32::MAX;
                let _ = CloseHandle(t);
            }
            more = Thread32Next(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    if resumed { Ok(()) } else { Err("the new process could not be started".into()) }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// Start a CLI that ends with this app. It runs only once it is in the job, so nothing it starts
/// can slip out.
#[cfg(windows)]
fn spawn_tied(exe: &Path, args: &[String], cwd: &Path) -> Res<(Child, Job)> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_SUSPENDED: u32 = 0x4;
    let mut child = Command::new(exe)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
        .spawn()
        .map_err(|e| format!("could not start {}: {e}", exe.display()))?;
    let job = Job::around(&child).and_then(|j| resume_process(child.id()).map(|()| j)).inspect_err(|_| {
        let _ = child.kill();
    });
    Ok((child, job.map_err(|e| format!("cannot tie it to this app: {e}"))?))
}

/// Run a command and drop what it prints. True = it succeeded in time. Everything it started ends
/// with it, also when this app exits.
#[cfg(windows)]
pub fn run_tied(exe: &Path, args: &[&str], patience: Duration) -> bool {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let Some((mut child, _job)) = exe.parent().and_then(|dir| spawn_tied(exe, &args, dir).ok()) else { return false };
    drop(child.stdin.take());
    if let Some(mut out) = child.stdout.take() {
        std::thread::spawn(move || std::io::copy(&mut out, &mut std::io::sink())); // a full pipe would block it
    }
    let until = Instant::now() + patience;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return s.success(),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}


/// The command ends when the thread that starts it does, so also when this app exits or crashes.
#[cfg(target_os = "linux")]
pub fn end_with_app(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    let parent = std::process::id();
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

/// Ends the crash helper of this process, which is about to start anew with other graphics and a helper of its own.
/// Only after everything is restored.
#[cfg(target_os = "linux")]
pub fn end_helper(pid: u32, created: Option<u64>) {
    if crate::sys::real_process_alive(pid, created) && let Ok(pid) = i32::try_from(pid) {
        unsafe { libc::kill(pid, libc::SIGTERM); }
    }
}

#[cfg(target_os = "linux")]
pub fn run_tied(exe: &Path, args: &[&str], patience: Duration) -> bool {
    use std::os::unix::process::CommandExt;
    let Some(dir) = exe.parent() else { return false };
    let mut cmd = Command::new(exe);
    cmd.args(args).current_dir(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    // ponytail: grandchildren can survive a crash of this app.
    end_with_app(&mut cmd);
    let Ok(mut child) = cmd.spawn() else { return false };
    let until = Instant::now() + patience;
    // WNOWAIT leaves the PID reserved until the group has been killed.
    let success = loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let r = unsafe { libc::waitid(libc::P_PID, child.id(), &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) };
        if r == 0 && unsafe { info.si_pid() } != 0 { break info.si_code == libc::CLD_EXITED && unsafe { info.si_status() } == 0; }
        if Instant::now() >= until || (r != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR)) { break false; }
        std::thread::sleep(Duration::from_millis(50));
    };
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL); }
    let _ = child.wait();
    success
}