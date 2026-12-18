//! A title texture's staging buffer made with the staging table let go
//! (`VICTORY_STAGING_MADE_FREE`, on; `=0`: made under the table's lock, as
//! before). Making one may make a 64 MiB block of upload memory (a committed
//! resource, made resident and mapped); under the table's lock, every thread
//! that looks a texture up waits for it. At the pool of the boat save, with
//! the pass over textures picked by index on a thread of ours
//! (`VICTORY_TEXTURE_PASS_BESIDE=1`), the eight list threads stood 209 ms
//! together at the table behind one such make (timeline svf1-on.150).
//!
//! The texture is marked as being made, the table let go, the buffer made,
//! and the table locked again. A texture the title released, or whose buffer
//! was let go, in the meantime ([`cancel`]) is not put back: what was made
//! serves the upload that asked for it, as a buffer made just before the
//! release did. One that another thread put in the table meanwhile, and that
//! fits, is taken; what was made is dropped, once the table is let go.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Textures whose buffer is being made, each with the ticket of its maker.
/// A few at a time: a list.
pub(crate) struct Pending {
    next: u64,
    keys: Vec<(usize, u64)>,
}

impl Pending {
    pub(crate) const fn new() -> Self {
        Pending { next: 0, keys: Vec::new() }
    }

    /// `key`'s buffer is being made: its maker's ticket. (A second maker of
    /// the same key takes the mark; the first one's is then stale.)
    fn begin(&mut self, key: usize) -> u64 {
        self.next += 1;
        self.keys.retain(|&(k, _)| k != key);
        self.keys.push((key, self.next));
        self.next
    }

    /// `key` was released or its buffer let go: what is being made for it
    /// is not put in the table.
    pub(crate) fn cancel(&mut self, key: usize) {
        self.keys.retain(|&(k, _)| k != key);
    }

    /// The make of `ticket` is over: whether what it made may go in the
    /// table. The mark goes either way.
    fn settle(&mut self, key: usize, ticket: u64) -> bool {
        let at = self.keys.iter().position(|&k| k == (key, ticket));
        at.inspect(|&at| {
            self.keys.swap_remove(at);
        })
        .is_some()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.keys.len()
    }
}

/// Makes with the table let go; those that found a fitting one put there
/// meanwhile; those not put back (released or let go meanwhile).
pub(crate) static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// What `table` holds for `key` if it `fits`, else what `make` makes, put in
/// the table. `free`: `make` runs with the table let go (marked in
/// `pending`); else under its lock. Lock order: the table, then `pending`.
pub(crate) fn get_or_make<V: Clone>(
    table: &Mutex<Option<HashMap<usize, V>>>,
    pending: &Mutex<Pending>,
    free: bool,
    key: usize,
    fits: impl Fn(&V) -> bool,
    make: impl FnOnce() -> Option<V>,
) -> Option<V> {
    let mut map = table.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(have) = map.get_or_insert_with(HashMap::new).get(&key).filter(|v| fits(v)) {
        return Some(have.clone());
    }
    if !free {
        let made = make()?;
        map.get_or_insert_with(HashMap::new).insert(key, made.clone());
        return Some(made);
    }
    let ticket = pending.lock().unwrap_or_else(|e| e.into_inner()).begin(key);
    drop(map);
    COUNTS[0].fetch_add(1, Relaxed);
    let made = make();
    let mut map = table.lock().unwrap_or_else(|e| e.into_inner());
    let keep = pending.lock().unwrap_or_else(|e| e.into_inner()).settle(key, ticket);
    let map_ = map.get_or_insert_with(HashMap::new);
    if let Some(have) = map_.get(&key).filter(|v| fits(v)).cloned() {
        drop(map);
        // (Ours goes now, with the table let go: a staging piece goes back
        // to the pool under the pool's own lock.)
        if made.is_some() {
            COUNTS[1].fetch_add(1, Relaxed);
        }
        drop(made);
        return Some(have);
    }
    let made = made?;
    if keep {
        map_.insert(key, made.clone());
    } else {
        COUNTS[2].fetch_add(1, Relaxed);
    }
    Some(made)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    type Table = Mutex<Option<HashMap<usize, (u32, u32)>>>;

    /// Runs `f` on another thread, as another list thread would: whether it
    /// was over within two seconds. (Bounded: a table held across the make
    /// fails the test instead of hanging it.)
    fn beside(f: impl FnOnce() + Send + 'static) -> bool {
        let (done, over) = channel();
        std::thread::spawn(move || {
            f();
            let _ = done.send(());
        });
        over.recv_timeout(Duration::from_secs(2)).is_ok()
    }

    /// (serial, first level): fits when the serial is 1 and its first
    /// level is at most 2, as `texture::staging` asks.
    fn fits(v: &(u32, u32)) -> bool {
        v.0 == 1 && v.1 <= 2
    }

    #[test]
    fn the_table_is_let_go_while_a_buffer_is_made() {
        let table: Table = Mutex::new(None);
        let pending = Mutex::new(Pending::new());
        let got = get_or_make(&table, &pending, true, 7, fits, || {
            // Another thread could look the table up now.
            assert!(table.try_lock().is_ok(), "the table is held across the make");
            Some((1, 0))
        });
        assert_eq!(got, Some((1, 0)));
        // Put back, and found by the next look without a make.
        assert_eq!(get_or_make(&table, &pending, true, 7, fits, || panic!("made again")), Some((1, 0)));
        assert_eq!(pending.lock().unwrap().len(), 0);
    }

    #[test]
    fn another_thread_looks_up_while_a_slow_make_runs() {
        let table: Arc<Table> = Arc::new(Mutex::new(Some(HashMap::from([(3, (1, 0))]))));
        let pending = Arc::new(Mutex::new(Pending::new()));
        let (go, wait) = channel::<()>();
        let (t, p) = (table.clone(), pending.clone());
        let slow = std::thread::spawn(move || {
            get_or_make(&t, &p, true, 9, fits, || {
                // Bounded: a test that would hang fails instead.
                let _ = wait.recv_timeout(Duration::from_secs(5));
                Some((1, 1))
            })
        });
        // A list thread's look at another texture, while the make runs.
        let (seen, looked) = channel();
        let (t, p) = (table.clone(), pending.clone());
        std::thread::spawn(move || {
            let _ = seen.send(get_or_make(&t, &p, true, 3, fits, || None));
        });
        let found = looked.recv_timeout(Duration::from_secs(2));
        let _ = go.send(());
        assert_eq!(slow.join().unwrap(), Some((1, 1)));
        assert_eq!(found, Ok(Some((1, 0))), "a look waited for another texture's make");
    }

    #[test]
    fn a_texture_released_while_its_buffer_is_made_is_not_put_back() {
        let table: Arc<Table> = Arc::new(Mutex::new(None));
        let pending = Arc::new(Mutex::new(Pending::new()));
        let (t, p) = (table.clone(), pending.clone());
        let got = get_or_make(&table, &pending, true, 5, fits, move || {
            // The title releases it (`texture::forget`), or the pass lets
            // its buffer go (`texture::unstage`), on another thread.
            assert!(beside(move || {
                let mut map = t.lock().unwrap_or_else(|e| e.into_inner());
                map.as_mut().map(|m| m.remove(&5));
                p.lock().unwrap_or_else(|e| e.into_inner()).cancel(5);
            }));
            Some((1, 0))
        });
        // The upload that asked has its buffer; the table does not.
        assert_eq!(got, Some((1, 0)));
        assert!(table.lock().unwrap().as_ref().is_none_or(|m| !m.contains_key(&5)));
        assert!(COUNTS[2].load(Relaxed) > 0);
        // A later make of the same texture is put back.
        assert_eq!(get_or_make(&table, &pending, true, 5, fits, || Some((1, 2))), Some((1, 2)));
        assert_eq!(table.lock().unwrap().as_ref().and_then(|m| m.get(&5).copied()), Some((1, 2)));
    }

    #[test]
    fn one_put_there_meanwhile_that_fits_is_taken() {
        let table: Arc<Table> = Arc::new(Mutex::new(None));
        let pending = Arc::new(Mutex::new(Pending::new()));
        let (t, p) = (table.clone(), pending.clone());
        let got = get_or_make(&table, &pending, true, 4, fits, move || {
            // Another thread made and put one there first.
            assert!(beside(move || {
                assert_eq!(get_or_make(&t, &p, true, 4, fits, || Some((1, 1))), Some((1, 1)));
            }));
            Some((1, 0))
        });
        assert_eq!(got, Some((1, 1)));
        assert_eq!(table.lock().unwrap().as_ref().and_then(|m| m.get(&4).copied()), Some((1, 1)));
        assert_eq!(pending.lock().unwrap().len(), 0);
    }

    #[test]
    fn one_that_no_longer_fits_is_replaced_and_a_failed_make_leaves_no_mark() {
        let table: Table = Mutex::new(Some(HashMap::from([(2, (0, 0))])));
        let pending = Mutex::new(Pending::new());
        // Of an older copy of the texture (serial 0): made anew.
        assert_eq!(get_or_make(&table, &pending, true, 2, fits, || Some((1, 0))), Some((1, 0)));
        assert_eq!(table.lock().unwrap().as_ref().and_then(|m| m.get(&2).copied()), Some((1, 0)));
        // A make that fails returns nothing and leaves no mark behind.
        assert_eq!(get_or_make(&table, &pending, true, 8, fits, || None), None);
        assert_eq!(pending.lock().unwrap().len(), 0);
        // The old path, under the lock: same answers.
        assert_eq!(get_or_make(&table, &pending, false, 6, fits, || Some((1, 0))), Some((1, 0)));
        assert_eq!(get_or_make(&table, &pending, false, 6, fits, || panic!("made again")), Some((1, 0)));
    }
}
