//! Work in parallel, its results in order.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::mpsc::{TryRecvError, channel};

/// `work` of each of `0..n` on Rayon's threads, and `take` of the results on this one, in order.
/// The next is begun as soon as one is done, so that a long one holds no thread but its own; at
/// most `ahead` are begun and not yet taken, which bounds what waits in memory. Ends at the first
/// error of `take`, once what was begun is done.
pub fn ordered<T: Send, E>(n: usize, ahead: usize, work: impl Fn(usize) -> T + Sync, mut take: impl FnMut(T) -> Result<(), E>) -> Result<(), E> {
    let (tx, rx) = channel();
    let work = &work;
    rayon::in_place_scope(|scope| {
        let mut waiting = BTreeMap::new();
        let (mut begun, mut taken) = (0, 0);
        while taken < n {
            while begun < n && begun < taken + ahead.max(1) {
                let (tx, i) = (tx.clone(), begun);
                scope.spawn(move |_| {
                    // (Nobody listens after an error.)
                    let _ = tx.send((i, catch_unwind(AssertUnwindSafe(|| work(i)))));
                });
                begun += 1;
            }
            // One of Rayon's own threads works while it waits: it may be the only one.
            let (i, done) = match rx.try_recv() {
                Err(TryRecvError::Empty) => match rayon::yield_now() {
                    None => rx.recv().expect("a sender is kept here"),
                    Some(rayon::Yield::Executed) => continue,
                    Some(rayon::Yield::Idle) => {
                        std::thread::yield_now();
                        continue;
                    }
                },
                got => got.expect("a sender is kept here"),
            };
            waiting.insert(i, done.unwrap_or_else(|panic| resume_unwind(panic)));
            while let Some(done) = waiting.remove(&taken) {
                take(done)?;
                taken += 1;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    fn pool(threads: usize) -> rayon::ThreadPool {
        rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap()
    }

    /// The first of every ten takes long; each uses Rayon itself.
    fn square(i: usize) -> usize {
        if i.is_multiple_of(10) {
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        rayon::join(|| i, || i).0 * i
    }

    #[test]
    fn results_come_in_order_from_inside_and_outside_a_pool() {
        let run = || {
            for n in [0, 1, 7, 100] {
                let mut got = vec![];
                ordered(n, 5, square, |v| {
                    got.push(v);
                    Ok::<_, ()>(())
                })
                .unwrap();
                assert_eq!(got, (0..n).map(|i| i * i).collect::<Vec<_>>());
            }
        };
        run();
        pool(1).install(run);
        pool(3).install(run);
    }

    #[test]
    fn no_more_than_so_many_are_ahead() {
        let (begun, taken) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let work = |i| {
            assert!(begun.fetch_add(1, SeqCst) < taken.load(SeqCst) + 6);
            square(i)
        };
        ordered(200, 5, work, |_| {
            taken.fetch_add(1, SeqCst);
            Ok::<_, ()>(())
        })
        .unwrap();
    }

    #[test]
    fn it_ends_at_an_error_and_passes_a_panic_on() {
        let mut got = 0;
        let end = ordered(1000, 4, square, |v| {
            got += 1;
            if v == 49 { Err("enough") } else { Ok(()) }
        });
        assert_eq!((end, got), (Err("enough"), 8));
        let panicked = catch_unwind(|| ordered(20, 4, |i| assert!(i != 9), |_| Ok::<_, ()>(())));
        assert!(panicked.is_err());
    }
}
