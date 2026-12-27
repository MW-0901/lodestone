//! Work on many cores at once.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static COOLER: AtomicBool = AtomicBool::new(false);

/// Uses 80% of the cores from now on, or all of them.
pub(crate) fn keep_cooler(cooler: bool) {
    COOLER.store(cooler, Ordering::Relaxed);
}

pub(crate) fn cores() -> usize {
    let all = std::thread::available_parallelism().map_or(4, usize::from);
    if COOLER.load(Ordering::Relaxed) {
        (all * 4 / 5).max(1)
    } else {
        all
    }
}

/// `work` on each, in the same order.
pub(crate) fn parallel<T: Sync, R: Send>(all: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let cores = cores();
    // Smaller parts than cores, since some take longer
    let part = (all.len() / (cores * 16)).max(1);
    let next = AtomicUsize::new(0);
    let some = || {
        let mut done = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(items) = all.chunks(part).nth(i) else {
                return done;
            };
            done.push((i, items.iter().map(&work).collect::<Vec<_>>()));
        }
    };
    let mut parts: Vec<_> = std::thread::scope(|s| {
        let threads: Vec<_> = (0..cores.min(all.len())).map(|_| s.spawn(some)).collect();
        let done = threads.into_iter().map(|t| t.join().expect("no panic"));
        done.flatten().collect()
    });
    parts.sort_by_key(|p| p.0);
    parts.into_iter().flat_map(|p| p.1).collect()
}
