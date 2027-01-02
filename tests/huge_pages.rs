//! The program keeps itself off transparent huge pages, unless it is told otherwise.
#![cfg(target_os = "linux")]
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Kills the program when the test is over, also when it fails.
struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Whether the system says, within `wait`, that the running program is off huge pages. The program
/// waits for its input, a pipe nobody writes to.
fn off_huge_pages(allow: Option<&str>, wait: Duration) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in.geojsonl");
    assert!(Command::new("mkfifo").arg(&input).status().unwrap().success());
    let mut c = Command::new(env!("CARGO_BIN_EXE_cosmotiler"));
    c.arg("vector").arg(&input).arg(dir.path().join("out.pmtiles")).arg("--cache").arg(dir.path().join("cache"));
    c.env_remove("MIMALLOC_ALLOW_THP").envs(allow.map(|v| ("MIMALLOC_ALLOW_THP", v))).stdout(Stdio::null()).stderr(Stdio::null());
    let mut run = Running(c.spawn().unwrap());
    let end = Instant::now() + wait;
    loop {
        let status = std::fs::read_to_string(format!("/proc/{}/status", run.0.id())).unwrap();
        let off = status.lines().any(|l| l.split_whitespace().eq(["THP_enabled:", "0"]));
        if off || Instant::now() > end {
            assert!(run.0.try_wait().unwrap().is_none(), "the program did not wait for its input");
            return off;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn no_huge_pages_unless_allowed() {
    // Where huge pages are off for everything, or the kernel does not say, there is nothing to see.
    if !std::fs::read_to_string("/proc/self/status").unwrap().lines().any(|l| l.split_whitespace().eq(["THP_enabled:", "1"])) {
        return;
    }
    assert!(off_huge_pages(None, Duration::from_secs(10)));
    assert!(off_huge_pages(Some("0"), Duration::from_secs(10)));
    assert!(!off_huge_pages(Some("1"), Duration::from_millis(500)));
}
