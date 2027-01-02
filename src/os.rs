//! What is asked of the operating system, for Linux and macOS.

/// Whether a process runs. When that cannot be told, it does.
pub fn alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    // Safety: signal 0 is not sent, only checked.
    // One of another user's may not be sent signals (EPERM), but is there.
    unsafe { libc::kill(pid, 0) == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) }
}

/// Have as many files open as the system lets this process: at first macOS lets it have 256, and
/// Linux often 1,024, fewer than the inputs may be. What cannot be raised stays as it is.
pub fn allow_open_files() {
    // macOS says there is no limit, and then refuses more than its own (`kern.maxfilesperproc`).
    const ENOUGH: [libc::rlim_t; 2] = [65_536, 10_240];
    let mut r = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // Safety: both calls read or write only `r`.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) != 0 {
            return;
        }
        for n in ENOUGH {
            let n = n.min(r.rlim_max);
            if n <= r.rlim_cur || libc::setrlimit(libc::RLIMIT_NOFILE, &libc::rlimit { rlim_cur: n, ..r }) == 0 {
                return;
            }
        }
    }
}

/// Keep this process off transparent huge pages, on Linux: without them the planet took 11% less
/// time in Shortbread and 22% less in OpenMapTiles, much of it time in the kernel, with the same
/// tiles. `MIMALLOC_ALLOW_THP`, when set, decides instead (`1`: use them).
pub fn avoid_huge_pages() {
    #[cfg(target_os = "linux")]
    if std::env::var_os("MIMALLOC_ALLOW_THP").is_none() {
        // Safety: sets a flag of this process, and takes no pointer. A system that does not know it
        // refuses, and nothing changes.
        unsafe { libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0) };
    }
}

/// Resident, peak and anonymous memory of this process in bytes, where the system tells.
#[cfg(target_os = "linux")]
pub fn memory() -> Option<[u64; 3]> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    let get = |k: &str| Some(s.lines().find(|l| l.starts_with(k))?.split_whitespace().nth(1)?.parse::<u64>().ok()? << 10);
    Some([get("VmRSS:")?, get("VmHWM:")?, get("RssAnon:")?])
}

/// Resident and peak memory, and the footprint: what Activity Monitor shows, without the pages of
/// files.
#[cfg(target_os = "macos")]
pub fn memory() -> Option<[u64; 3]> {
    // Safety: plain numbers, for which zeros are valid; each call fills the struct it is given.
    unsafe {
        let mut now: libc::rusage_info_v2 = std::mem::zeroed();
        let mut all: libc::rusage = std::mem::zeroed();
        let got =
            libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, &mut now as *mut _ as *mut libc::rusage_info_t) == 0 && libc::getrusage(libc::RUSAGE_SELF, &mut all) == 0;
        got.then(|| [now.ri_resident_size, all.ru_maxrss as u64, now.ri_phys_footprint])
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn memory() -> Option<[u64; 3]> {
    None
}

#[cfg(test)]
mod tests {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn memory_is_told() {
        let held = std::hint::black_box(vec![1u8; 64 << 20]);
        let [now, peak, anonymous] = super::memory().unwrap();
        assert!(now > 64 << 20 && anonymous > 64 << 20 && peak >= 64 << 20, "{now} {peak} {anonymous}");
        // In bytes, not in units of 1,024 of them.
        assert!(peak < 64 << 30 && !held.is_empty());
    }

    #[test]
    fn this_process_is_alive_and_an_impossible_one_is_not() {
        assert!(super::alive(std::process::id()));
        // The first process is another user's.
        assert!(super::alive(1));
        assert!(!super::alive(999_999_999) && !super::alive(u32::MAX));
    }
}
