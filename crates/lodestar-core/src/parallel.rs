//! Work on every core.
use std::sync::atomic::{AtomicUsize, Ordering};

/// `work` on each, in the same order. Two cores stay free, so that the computer can be used.
pub(crate) fn parallel<T: Sync, R: Send>(all: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let cores = std::thread::available_parallelism().map_or(4, usize::from);
    let cores = cores.saturating_sub(2).max(1);
    // Smaller parts than cores, since some take longer
    let part = all.len().div_ceil(cores * 8).max(1);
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
