//! Locks for state that threads share. A thread that panics while it holds one poisons it.
//! A thread that then takes it stops with a [`PoisonedLock`] payload instead of a panic of
//! its own, so the code that collects the panics of a run can tell the cause by its type.
#![expect(clippy::disallowed_methods, reason = "the one place that wraps the std locks")]

use std::fmt;
use std::panic::resume_unwind;
use std::sync::{LockResult, PoisonError};
use std::time::Duration;

pub use std::sync::{MutexGuard, RwLockReadGuard, RwLockWriteGuard};

/// The unwind payload of a thread that took a lock another thread poisoned. That thread's
/// own panic is the cause, and the default hook has already printed it.
#[derive(Debug)]
pub struct PoisonedLock {
    /// The type the lock holds.
    pub holds: &'static str,
}

impl fmt::Display for PoisonedLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a lock on {} was poisoned by a panic on another thread", self.holds)
    }
}

/// The guard, or [`poisoned`]. Inlined like the std locks, so taking a lock costs what it did.
#[inline]
fn unwind_from<T: ?Sized, G>(result: LockResult<G>) -> G {
    match result {
        Ok(guard) => guard,
        Err(_) => poisoned::<T>(),
    }
}

/// Stops this thread without the panic hook, which would print a second message for one bug.
#[cold]
#[inline(never)]
fn poisoned<T: ?Sized>() -> ! {
    resume_unwind(Box::new(PoisonedLock { holds: std::any::type_name::<T>() }))
}

#[derive(Debug, Default)]
pub struct Mutex<T: ?Sized>(std::sync::Mutex<T>);

impl<T> Mutex<T> {
    #[inline]
    pub const fn new(value: T) -> Self {
        Mutex(std::sync::Mutex::new(value))
    }
    #[inline]
    pub fn into_inner(self) -> T {
        unwind_from::<T, _>(self.0.into_inner())
    }
}

impl<T: ?Sized> Mutex<T> {
    #[inline]
    pub fn lock(&self) -> MutexGuard<'_, T> {
        unwind_from::<T, _>(self.0.lock())
    }
    /// For code that must still run after a panic, such as ending the search.
    #[inline]
    pub fn lock_even_if_poisoned(&self) -> MutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    #[inline]
    pub fn is_poisoned(&self) -> bool {
        self.0.is_poisoned()
    }
}

#[derive(Debug, Default)]
pub struct RwLock<T: ?Sized>(std::sync::RwLock<T>);

impl<T> RwLock<T> {
    #[inline]
    pub const fn new(value: T) -> Self {
        RwLock(std::sync::RwLock::new(value))
    }
}

impl<T: ?Sized> RwLock<T> {
    #[inline]
    pub fn read(&self) -> RwLockReadGuard<'_, T> {
        unwind_from::<T, _>(self.0.read())
    }
    #[inline]
    pub fn write(&self) -> RwLockWriteGuard<'_, T> {
        unwind_from::<T, _>(self.0.write())
    }
}

#[derive(Debug, Default)]
pub struct Condvar(std::sync::Condvar);

impl Condvar {
    #[inline]
    pub const fn new() -> Self {
        Condvar(std::sync::Condvar::new())
    }
    #[inline]
    pub fn wait<'a, T>(&self, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
        unwind_from::<T, _>(self.0.wait(guard))
    }
    /// Also `true` when the wait timed out.
    #[inline]
    pub fn wait_timeout<'a, T>(&self, guard: MutexGuard<'a, T>, timeout: Duration) -> (MutexGuard<'a, T>, bool) {
        let (guard, result) = unwind_from::<T, _>(self.0.wait_timeout(guard, timeout));
        (guard, result.timed_out())
    }
    #[inline]
    pub fn notify_one(&self) {
        self.0.notify_one();
    }
    #[inline]
    pub fn notify_all(&self) {
        self.0.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::{Condvar, Mutex, PoisonedLock, RwLock};
    use std::panic::{AssertUnwindSafe, catch_unwind};

    fn poison<T>(take: impl FnOnce() -> T) {
        assert!(
            catch_unwind(AssertUnwindSafe(|| {
                let _held = take();
                panic!("cause");
            }))
            .is_err()
        );
    }

    fn payload(take: impl FnOnce()) -> PoisonedLock {
        *catch_unwind(AssertUnwindSafe(take)).expect_err("the lock is poisoned").downcast::<PoisonedLock>().expect("a PoisonedLock")
    }

    #[test]
    fn a_poisoned_mutex_stops_the_next_thread_with_its_own_payload() {
        let lock = Mutex::new(1u8);
        poison(|| lock.lock());
        assert!(lock.is_poisoned());
        assert_eq!(payload(|| drop(lock.lock())).holds, "u8");
        assert_eq!(*lock.lock_even_if_poisoned(), 1);
        assert_eq!(payload(|| _ = lock.into_inner()).holds, "u8");
    }

    #[test]
    fn a_poisoned_rwlock_stops_readers_and_writers() {
        let lock = RwLock::new(());
        poison(|| lock.write());
        assert_eq!(payload(|| drop(lock.read())).holds, "()");
        assert_eq!(payload(|| drop(lock.write())).holds, "()");
    }

    #[test]
    fn a_wait_that_wakes_on_a_poisoned_mutex_stops_with_its_own_payload() {
        let (waiting, wake) = (Mutex::new(false), Condvar::new());
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                payload(|| {
                    let mut waiting_now = waiting.lock();
                    *waiting_now = true;
                    wake.notify_all();
                    loop {
                        waiting_now = wake.wait(waiting_now);
                    }
                })
            });
            poison(|| {
                let mut waiter_waits = waiting.lock();
                while !*waiter_waits {
                    waiter_waits = wake.wait(waiter_waits);
                }
                wake.notify_all();
                waiter_waits
            });
            assert_eq!(waiter.join().expect("the waiter stops").holds, "bool");
        });
    }
}
