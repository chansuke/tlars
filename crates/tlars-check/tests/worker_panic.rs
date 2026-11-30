//! A panic on a worker thread is a bug in tlars. It has to end the run and reach the caller
//! of `run`, where a test or the conformance harness sees it. `Worker.run` ends TLC's run
//! for an unexpected `Throwable` too (`finishAll` + `notify`).

use std::io::Write;
use std::path::Path;
use std::time::Duration;
use tlars_check::{Env, Invocation, run};

const SPEC: &str = r"---- MODULE WorkerPanic ----
EXTENDS Naturals, TLC
VARIABLE x
Init == x = 0
Next == x < 3 /\ PrintT(x) /\ x' = x + 1
====
";

const PANIC: &str = "stdout failed on a worker";

/// How long a run of four states may take before it counts as hung.
const HUNG: Duration = Duration::from_secs(60);

/// Panics when a worker writes, which `PrintT` in the next-state relation makes it do.
struct PanicsOnWorker;

impl Write for PanicsOnWorker {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let on_worker = std::thread::current().name().is_some_and(|n| n.starts_with("TLCWorkerThread"));
        assert!(!on_worker, "{PANIC}");
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The message of the panic that came out of `run`. The run has its own thread, so a hang
/// fails the test instead of stopping it.
fn panic_message(workers: &str) -> String {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("worker_panic-{workers}"));
    std::fs::create_dir_all(&dir).expect("scratch");
    std::fs::write(dir.join("WorkerPanic.tla"), SPEC).expect("write spec");
    std::fs::write(dir.join("WorkerPanic.cfg"), "INIT Init\nNEXT Next\n").expect("write cfg");
    let mut args: Vec<String> = ["-tool", "-fp", "0", "-seed", "4", "-noGenerateSpecTE", "-workers", workers].map(String::from).into();
    args.extend(["-metadir".into(), dir.join(".meta").display().to_string()]);
    args.extend(["-config", "WorkerPanic.cfg", "WorkerPanic.tla"].map(String::from));

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(|| {
            run(Invocation {
                args,
                system_properties: Vec::new(),
                cwd: dir,
                stdout: Box::new(PanicsOnWorker),
                stderr: Box::new(std::io::sink()),
                stdin: Box::new(std::io::empty()),
                env: Env::hermetic(),
                unimplemented: None,
            })
            .code()
        });
        tx.send(result).expect("the test waits for the result");
    });
    let result = rx.recv_timeout(HUNG).unwrap_or_else(|e| panic!("-workers {workers}: the run did not end: {e}"));
    let payload = result.expect_err("the worker's panic did not reach the caller of run");
    *payload.downcast::<String>().expect("a formatted panic message")
}

#[test]
fn a_panic_on_the_only_worker_reaches_the_caller() {
    assert_eq!(panic_message("1"), PANIC);
}

/// The other worker waits for a state that the panicked one will never add.
#[test]
fn a_panic_on_one_of_two_workers_reaches_the_caller() {
    assert_eq!(panic_message("2"), PANIC);
}
