//! The threads of one search: the workers and the main thread's loop.

use crate::queue::StateQueue;
use std::thread::Builder;

/// Starts `workers`, runs `main` on this thread, and returns once every worker is done.
/// A panic on any of these threads is a bug in tlars. It ends the search, so that no thread
/// waits for one that is gone, and goes on to the caller with its own message.
pub(super) fn run<W: FnOnce() + Send>(queue: &StateQueue, workers: impl IntoIterator<Item = (Builder, W)>, main: impl FnOnce()) {
    std::thread::scope(|scope| {
        // The scope joins the workers even when this thread panics, so they have to stop.
        let _done = queue.finish_on_drop();
        let mut started = Vec::new();
        for (builder, worker) in workers {
            let body = move || {
                let _done = queue.finish_on_drop();
                worker();
            };
            started.push(builder.spawn_scoped(scope, body).expect("spawn TLC worker"));
        }
        main();
        for worker in started {
            worker.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::run;
    use crate::queue::StateQueue;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::mpsc;
    use std::thread::Builder;
    use std::time::Duration;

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
}
