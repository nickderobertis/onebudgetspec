//! A waited child process's peak memory, as each platform reports it, with its output.

use std::process::Child;
use std::thread::JoinHandle;

/// What a waited process printed and how it ended, with its peak memory.
pub struct Measured {
    /// Its exit status.
    pub status: i32,
    /// Everything it printed to stdout.
    pub stdout: String,
    /// Everything it printed to stderr, read as UTF-8 with lossy replacement.
    pub stderr: String,
    /// Its peak memory in MiB.
    pub mib: f64,
    /// Which platform reading `mib` is.
    pub reading: &'static str,
}

/// Read stdout and stderr on threads of their own, so a full pipe never stalls the child
/// before it is waited on.
fn drain(child: &mut Child) -> (JoinHandle<String>, JoinHandle<String>) {
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    (
        std::thread::spawn(move || {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut stdout, &mut text).expect("stdout is UTF-8");
            text
        }),
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut stderr, &mut bytes).expect("stderr is read");
            String::from_utf8_lossy(&bytes).into_owned()
        }),
    )
}

/// Wait for `child`, its stdout and stderr piped, reading both, and take its peak memory:
/// `wait4`'s `ru_maxrss`, the larger of the process's own peak and its reaped children's.
///
/// # Panics
/// When the child cannot be reaped or did not exit.
#[cfg(unix)]
#[must_use]
pub fn wait_measured(mut child: Child) -> Measured {
    let (stdout, stderr) = drain(&mut child);
    let pid = libc::pid_t::try_from(child.id()).expect("a pid fits pid_t");
    let mut status = 0;
    // SAFETY: an all-zero rusage is a valid value for wait4 to overwrite.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: the pid is this process's own unreaped child, and both out-pointers are live
    // locals; `child` is never waited on afterwards, since this reaps it.
    let reaped = unsafe { libc::wait4(pid, &raw mut status, 0, &raw mut usage) };
    assert_eq!(reaped, pid, "wait4 reaps the child");
    assert!(libc::WIFEXITED(status), "the child exited: {status}");
    // Linux reports KiB and macOS bytes.
    let kib = if cfg!(target_os = "macos") {
        1024.0
    } else {
        1.0
    };
    #[allow(clippy::cast_precision_loss)] // A peak in bytes is far below 2^52.
    let mib = usage.ru_maxrss as f64 / kib / 1024.0;
    Measured {
        status: libc::WEXITSTATUS(status),
        stdout: stdout.join().expect("stdout is read"),
        stderr: stderr.join().expect("stderr is read"),
        mib,
        reading: "wait4 ru_maxrss: the larger of the process's own peak and its reaped children's",
    }
}

/// Wait for `child`, its stdout and stderr piped, reading both, and take its peak memory:
/// `PeakWorkingSetSize` of the process alone, read after it exits and before its handle
/// closes.
///
/// # Panics
/// When the child cannot be waited on or its memory cannot be read.
#[cfg(windows)]
#[must_use]
pub fn wait_measured(mut child: Child) -> Measured {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    let (stdout, stderr) = drain(&mut child);
    let status = child.wait().expect("the child is waited on");
    // SAFETY: an all-zero PROCESS_MEMORY_COUNTERS is a valid value for the call to fill.
    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    let size = u32::try_from(size_of::<PROCESS_MEMORY_COUNTERS>()).expect("a small struct");
    counters.cb = size;
    // SAFETY: the handle is the exited child's, still open while `child` lives, and
    // `counters` is a live local of the size passed.
    let read = unsafe { GetProcessMemoryInfo(child.as_raw_handle(), &raw mut counters, size) };
    assert_ne!(read, 0, "{}", std::io::Error::last_os_error());
    #[allow(clippy::cast_precision_loss)] // A peak in bytes is far below 2^52.
    let mib = counters.PeakWorkingSetSize as f64 / 1024.0 / 1024.0;
    Measured {
        status: status.code().expect("an exit status"),
        stdout: stdout.join().expect("stdout is read"),
        stderr: stderr.join().expect("stderr is read"),
        mib,
        reading: "GetProcessMemoryInfo PeakWorkingSetSize: the process alone, without its children",
    }
}
