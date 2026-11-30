//! A panic on a worker thread, or on the main thread while the workers run, is a bug in
//! tlars. It has to end the run and reach the caller of `run`, where a test or the conformance harness sees it. `Worker.run` ends TLC's run
//! for an unexpected `Throwable` too (`finishAll` + `notify`).

use std::io::Write;
use std::path::Path;
use std::time::Duration;
use tlars_check::{Clock, Env, Invocation, run};

const SPEC: &str = r"---- MODULE WorkerPanic ----
EXTENDS Naturals, TLC
VARIABLE x
Init == x = 0
Next == x < 3 /\ PrintT(x) /\ x' = x + 1
====
";

/// Takes minutes, at about a millisecond a state, so it is still running when the first
/// progress report is due and holds few states if it is never stopped.
const LONG_SPEC: &str = r"---- MODULE WorkerPanic ----
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == (\A i \in 1..10000 : i + x > 0) /\ x' = x + 1
====
";

const PANIC: &str = "stdout failed";

/// How long a run may take before it counts as hung.
const HUNG: Duration = Duration::from_secs(60);

/// Panics on a write that `fails` picks from the writing thread's name and the text.
struct PanicsOn(fn(&str, &str) -> bool);

impl Write for PanicsOn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let thread = std::thread::current();
        let fails = (self.0)(thread.name().unwrap_or_default(), &String::from_utf8_lossy(buf));
        assert!(!fails, "{PANIC}");
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The message of the panic that came out of `run`. The run has its own thread, so a hang
/// fails the test instead of stopping it.
fn panic_message(case: &str, spec: &str, workers: &str, clock: Clock, stdout: PanicsOn) -> String {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("worker_panic-{case}"));
    std::fs::create_dir_all(&dir).expect("scratch");
    std::fs::write(dir.join("WorkerPanic.tla"), spec).expect("write spec");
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
                stdout: Box::new(stdout),
                stderr: Box::new(std::io::sink()),
                stdin: Box::new(std::io::empty()),
                env: Env { clock, ..Env::hermetic() },
                unimplemented: None,
            })
            .code()
        });
        tx.send(result).expect("the test waits for the result");
    });
    let result = rx.recv_timeout(HUNG).unwrap_or_else(|e| panic!("{case}: the run did not end: {e}"));
    let payload = result.expect_err("the panic did not reach the caller of run");
    *payload.downcast::<String>().expect("a formatted panic message")
}

/// `PrintT` in the next-state relation makes a worker write.
fn panic_on_a_worker(workers: &str) -> String {
    let stdout = PanicsOn(|thread, _| thread.starts_with("TLCWorkerThread"));
    panic_message(&format!("workers-{workers}"), SPEC, workers, Env::hermetic().clock, stdout)
}

#[test]
fn a_panic_on_the_only_worker_reaches_the_caller() {
    assert_eq!(panic_on_a_worker("1"), PANIC);
}

/// The other worker waits for a state that the panicked one will never add.
#[test]
fn a_panic_on_one_of_two_workers_reaches_the_caller() {
    assert_eq!(panic_on_a_worker("2"), PANIC);
}

/// The main thread prints its first progress report (2200) after three seconds of real time,
/// while the workers search. They have to stop before the panic can reach the caller.
#[test]
fn a_panic_in_a_progress_report_reaches_the_caller() {
    let stdout = PanicsOn(|thread, text| thread == "main" && text.contains("2200"));
    assert_eq!(panic_message("progress", LONG_SPEC, "2", Clock::System, stdout), PANIC);
}
