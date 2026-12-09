//! The threads of one search: the workers and the main thread's loop.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::thread::Builder;
use tlars_java::sync::{Mutex, PoisonedLock};

type Payload = Box<dyn Any + Send>;

/// What ends a search for every thread in it, so that none waits for one that is gone:
/// `finishAll` on BFS's state queue, the `done` flag of a DFID level.
pub(crate) trait SearchEnd: Sync {
    fn end(&self);
}

impl SearchEnd for crate::queue::StateQueue {
    fn end(&self) {
        self.finish_all();
    }
}

/// Starts `workers`, runs `main` on this thread, and returns once every worker is done.
/// A panic on any of these threads is a bug in tlars. It ends the search, so that no thread
/// waits for one that is gone, and goes on to the caller with its own message. If several
/// threads panic, the caller gets the first panic that is not a [`PoisonedLock`].
pub(crate) fn run<W: FnOnce() + Send>(queue: &impl SearchEnd, workers: impl IntoIterator<Item = (Builder, W)>, main: impl FnOnce()) {
    let panics = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        end_search_after(queue, &panics, || {
            for (builder, worker) in workers {
                let panics = &panics;
                builder.spawn_scoped(scope, move || end_search_after(queue, panics, worker)).expect("spawn TLC worker");
            }
            main();
        });
    });
    let mut panics = panics.into_inner();
    if let Some(cause) = panics.iter().position(|p| !p.is::<PoisonedLock>()) {
        resume_unwind(panics.swap_remove(cause));
    }
    // Only a thread outside the search can have poisoned the lock, so this one says which.
    if let Some(poisoned) = panics.first().and_then(|p| p.downcast_ref::<PoisonedLock>()) {
        panic!("{poisoned}");
    }
}

/// Runs `body` and ends the search however it ends. A panic is recorded first, so one that
/// another thread runs into because the search is over comes after it.
fn end_search_after(queue: &impl SearchEnd, panics: &Mutex<Vec<Payload>>, body: impl FnOnce()) {
    // `run` panics again once the threads are done, so its caller never sees what `body`
    // left half-changed.
    if let Err(payload) = catch_unwind(AssertUnwindSafe(body)) {
        panics.lock().push(payload);
    }
    queue.end();
}

#[cfg(test)]
mod tests {
    use super::run;
    use crate::queue::StateQueue;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::mpsc;
    use std::thread::Builder;
    use std::time::Duration;
    use tlars_java::sync::Mutex;
    use tlars_java::time::Deadline;

    type Job<'a> = Box<dyn FnOnce() + Send + 'a>;

    /// How long a search with nothing to expand may take before it counts as hung.
    const HUNG: Duration = Duration::from_secs(60);

    /// The message of the panic that comes out of `search`. The search has its own thread,
    /// so a hang fails the test instead of stopping it.
    fn panic_message(search: impl FnOnce() + Send + 'static) -> String {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || tx.send(catch_unwind(AssertUnwindSafe(search))));
        let payload = rx.recv_timeout(HUNG).expect("the search ends").expect_err("the panic reaches the caller");
        match payload.downcast::<String>() {
            Ok(text) => *text,
            Err(payload) => payload.downcast::<&str>().expect("a panic message").to_string(),
        }
    }

    /// Waits for a state, which nobody adds, as an idle worker does.
    fn idle(queue: &StateQueue) {
        assert!(queue.dequeue().is_none());
    }

    #[test]
    fn a_worker_that_cannot_start_ends_the_search() {
        let message = panic_message(|| {
            let queue = StateQueue::new(2);
            let no_such_stack = Builder::new().stack_size(1 << 60);
            let workers: [(Builder, Job<'_>); 2] =
                [(Builder::new(), Box::new(|| idle(&queue))), (no_such_stack, Box::new(|| idle(&queue)))];
            run(&queue, workers, || panic!("the main loop started"));
        });
        assert!(message.starts_with("spawn TLC worker: "), "{message}");
    }

    #[test]
    fn a_panic_in_the_main_loop_ends_the_search() {
        let message = panic_message(|| {
            // Two workers are expected and one starts, so it waits until it is told to stop.
            let queue = StateQueue::new(2);
            run(&queue, [(Builder::new(), || idle(&queue))], || panic!("main"));
        });
        assert_eq!(message, "main");
    }

    /// The worker that panics after the search has ended is joined first.
    #[test]
    fn the_first_of_two_panics_reaches_the_caller() {
        let message = panic_message(|| {
            let queue = StateQueue::new(2);
            let late = || {
                queue.wait_finished(&Deadline::Never);
                panic!("late");
            };
            let workers: [(Builder, Job<'_>); 2] = [(Builder::new(), Box::new(late)), (Builder::new(), Box::new(|| panic!("first")))];
            run(&queue, workers, || assert!(queue.wait_finished(&Deadline::Never)));
        });
        assert_eq!(message, "first");
    }

    /// Dropped after the lock its thread held, it lets the other thread run into the poisoned
    /// lock and keeps its own thread unwinding until that thread has ended the search.
    struct Unwinding<'a> {
        poisoned: mpsc::Sender<()>,
        queue: &'a StateQueue,
    }

    impl Drop for Unwinding<'_> {
        fn drop(&mut self) {
            self.poisoned.send(()).expect("the other thread waits");
            self.queue.wait_finished(&Deadline::Never);
        }
    }

    /// Runs `cause` with a lock held on a worker. The second panic, on the poisoned lock, is
    /// over before the first one is.
    fn poisoning_search(second_on_main: bool) {
        poisoning_search_with(second_on_main, "cause");
    }

    fn poisoning_search_with(second_on_main: bool, message: &'static str) {
        let queue = StateQueue::new(2);
        let lock = Mutex::new(());
        let (tx, rx) = mpsc::channel();
        let cause = || {
            let _unwinding = Unwinding { poisoned: tx, queue: &queue };
            let _held = lock.lock();
            panic!("{message}");
        };
        let (rx, lock) = (Mutex::new(rx), &lock);
        let effect = || {
            rx.lock().recv().expect("the lock is poisoned");
            let _held = lock.lock();
        };
        if second_on_main {
            run(&queue, [(Builder::new(), cause)], effect);
        } else {
            let workers: [(Builder, Job<'_>); 2] = [(Builder::new(), Box::new(effect)), (Builder::new(), Box::new(cause))];
            run(&queue, workers, || assert!(queue.wait_finished(&Deadline::Never)));
        }
    }

    #[test]
    fn a_poisoned_lock_on_a_worker_does_not_hide_its_cause() {
        assert_eq!(panic_message(|| poisoning_search(false)), "cause");
    }

    #[test]
    fn a_poisoned_lock_on_the_main_thread_does_not_hide_its_cause() {
        assert_eq!(panic_message(|| poisoning_search(true)), "cause");
    }

    /// The cause is told from a panic on a poisoned lock by its type, not by its text.
    #[test]
    fn a_cause_that_reads_like_a_poisoned_lock_is_still_the_cause() {
        const CAUSE: &str = "cause: PoisonError { .. }";
        assert_eq!(panic_message(|| poisoning_search_with(false, CAUSE)), CAUSE);
    }

    #[test]
    fn a_lock_poisoned_outside_the_search_is_named() {
        let lock = Mutex::new(());
        assert!(
            catch_unwind(AssertUnwindSafe(|| {
                let _held = lock.lock();
                panic!("before the search");
            }))
            .is_err()
        );
        let message = panic_message(move || {
            let queue = StateQueue::new(1);
            run(&queue, [(Builder::new(), || drop(lock.lock()))], || assert!(queue.wait_finished(&Deadline::Never)));
        });
        assert_eq!(message, "a lock on () was poisoned by a panic on another thread");
    }
}
