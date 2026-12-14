//! Bounded assistance for unusually large units. The caller handles one
//! chunk. Never wait for a permit while holding one (nested classes recurse).
use std::sync::atomic::{AtomicUsize, Ordering};

static HELPERS: AtomicUsize = AtomicUsize::new(0);

struct Permits(usize);

impl Drop for Permits {
    fn drop(&mut self) {
        HELPERS.fetch_sub(self.0, Ordering::Relaxed);
    }
}

pub(crate) fn try_chunks<T: Sync, R: Send, E: Send>(
    items: &[T],
    grain: usize,
    work: impl Fn(&[T]) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    if items.len() < grain * 2 {
        return work(items).map(|value| vec![value]);
    }
    let limit = std::thread::available_parallelism().map_or(0, |n| (n.get() / 3).min(6));
    let wanted = (items.len() / grain - 1).min(3);
    let used = HELPERS.load(Ordering::Relaxed);
    let next = (used + wanted).min(limit);
    if next <= used
        || HELPERS
            .compare_exchange(used, next, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return work(items).map(|value| vec![value]);
    }
    let helpers = Permits(next - used);
    std::thread::scope(|scope| {
        let mut chunks = items.chunks(items.len().div_ceil(helpers.0 + 1));
        let first = chunks.next().unwrap();
        let work = &work;
        let handles: Vec<_> = chunks
            .map(|chunk| scope.spawn(move || work(chunk)))
            .collect();
        // Preserve the first diagnostic in declaration order, even if a
        // later chunk finished earlier. The scope joins all outstanding work.
        let mut results = vec![work(first)?];
        for handle in handles {
            results.push(handle.join().unwrap()?);
        }
        Ok(results)
    })
}
