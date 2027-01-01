//! A file that is written on a thread of its own, behind the one that makes its bytes.

use std::fs::File;
use std::io::{Error, Result, Seek, SeekFrom, Write};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;

/// Writes that wait for the disk at once; the next one waits for room.
const WAITING: usize = 4;

/// Takes each write as it is, so it wants a large buffer in front. At the first flush or seek it
/// waits for the thread, and from then on writes by itself. An error of the thread comes back
/// with the next write, flush or seek: flush before dropping it.
pub struct Behind {
    state: State,
}

enum State {
    Ahead(SyncSender<Vec<u8>>, JoinHandle<Result<File>>),
    Direct(File),
    Failed,
}

impl Behind {
    pub fn new(mut file: File) -> Behind {
        let (tx, rx) = sync_channel::<Vec<u8>>(WAITING);
        let thread = std::thread::spawn(move || {
            for buf in rx {
                file.write_all(&buf)?;
            }
            Ok(file)
        });
        Behind { state: State::Ahead(tx, thread) }
    }

    /// The file, with all that was written to it.
    fn caught_up(&mut self) -> Result<&mut File> {
        if let State::Ahead(..) = self.state
            && let State::Ahead(tx, thread) = std::mem::replace(&mut self.state, State::Failed)
        {
            drop(tx);
            self.state = State::Direct(thread.join().unwrap_or_else(|e| std::panic::resume_unwind(e))?);
        }
        match &mut self.state {
            State::Direct(file) => Ok(file),
            _ => Err(Error::other("the file could not be written before")),
        }
    }
}

impl Write for Behind {
    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        match &self.state {
            State::Ahead(tx, _) if tx.send(buf.to_vec()).is_ok() => Ok(buf.len()),
            // The thread has stopped on an error, which this returns, or is done.
            _ => self.caught_up()?.write(buf),
        }
    }

    fn flush(&mut self) -> Result<()> {
        self.caught_up()?.flush()
    }
}

impl Seek for Behind {
    fn seek(&mut self, pos: SeekFrom) -> Result<u64> {
        self.caught_up()?.seek(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_written_behind_has_the_same_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        let mut f = Behind::new(File::create(&path).unwrap());
        let mut want = vec![];
        for i in 0..1000u32 {
            let part = vec![i as u8; (i * 37 % 1013) as usize];
            f.write_all(&part).unwrap();
            want.extend(part);
        }
        // Back to the start, as an archive does for its header, then on at the end.
        f.rewind().unwrap();
        f.write_all(b"header").unwrap();
        want[..6].copy_from_slice(b"header");
        assert_eq!(f.seek(SeekFrom::End(0)).unwrap(), want.len() as u64);
        f.write_all(b"end").unwrap();
        want.extend(b"end");
        f.flush().unwrap();
        assert!(std::fs::read(&path).unwrap() == want);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_full_disk_is_told() {
        let full = || Behind::new(std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap());
        let mut f = full();
        f.write_all(b"one").unwrap();
        assert!(f.flush().is_err());
        assert!(f.write_all(b"two").is_err());
        assert!(f.flush().is_err());
        // Without a flush too, at the latest when the thread is found gone.
        let mut f = full();
        assert!((0..100_000).any(|_| f.write_all(b"one").is_err()));
    }
}
