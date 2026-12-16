//! `xtask conformance record|run`: tla-ts's TLC corpus (`$TLA_TS_CORPUS`) against TLC at the
//! pinned revision (`$TLA2TOOLS_JAR`) and against tlars.
//!
//! `record` runs TLC on every case and context and writes the normalised outcomes to
//! `crates/tlars-conformance/expected/<suite>-<context>.txt`, every [`RECORD_CHUNK`] cases;
//! `record --resume` skips the cases already there. `run` runs tlars in-process on
//! the same cases, prints pass counts per category and writes the failures to
//! `target/conformance/<suite>-<context>.report.txt`. The cases that pass are listed in
//! `expected/<suite>-<context>.passing`; `run --check` fails when one of them no longer
//! passes, and `run --update` rewrites the list.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tlars_conformance::{Case, Context, Corpus, Expectations, Outcome, RECORDING_LOCALE, TLC_JVM_ARGS, transcript};

pub(crate) struct Args {
    pub(crate) suite: String,
    pub(crate) context: Context,
    pub(crate) filter: Option<String>,
    pub(crate) jobs: usize,
    pub(crate) mode: RunMode,
    /// `record` only: skip the cases the expectations already hold.
    pub(crate) resume: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunMode {
    Report,
    Check,
    Update,
}

const TIMEOUT: Duration = Duration::from_secs(120);

fn corpus() -> Result<Corpus, String> {
    let root = std::env::var_os("TLA_TS_CORPUS").ok_or("TLA_TS_CORPUS is not set; run inside `nix develop`")?;
    Ok(Corpus::open(Path::new(&root)))
}

fn expected_path(root: &Path, args: &Args) -> PathBuf {
    root.join(format!("crates/tlars-conformance/expected/{}-{}.txt", args.suite, args.context.name()))
}

/// Expectations whose text is larger than this are kept gzip-compressed, at the expected path
/// with `.gz` appended; smaller ones stay text, so a re-recording reads as a diff.
const PLAIN_LIMIT: usize = 8 << 20;

fn compressed_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".gz");
    PathBuf::from(name)
}

/// The expectations at `path` or its compressed form; `None` when neither exists.
fn read_expectations(path: &Path) -> Result<Option<Expectations>, String> {
    let gz = compressed_path(path);
    let text = match (path.exists(), gz.exists()) {
        (false, false) => return Ok(None),
        (true, true) => return Err(format!("both {} and {} exist; remove one", path.display(), gz.display())),
        (true, false) => std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?,
        (false, true) => {
            let file = std::fs::File::open(&gz).map_err(|e| format!("{}: {e}", gz.display()))?;
            let mut text = String::new();
            flate2::read::GzDecoder::new(file).read_to_string(&mut text).map_err(|e| format!("{}: {e}", gz.display()))?;
            text
        }
    };
    Ok(Some(Expectations::parse(&text)))
}

/// Writes the expectations as text or, past [`PLAIN_LIMIT`], compressed, and removes the
/// other form. The gzip header has no time stamp, so the same expectations give the same bytes.
fn write_expectations(path: &Path, expected: &Expectations) -> Result<(), String> {
    let text = expected.render();
    let gz = compressed_path(path);
    let (target, other, bytes) = if text.len() > PLAIN_LIMIT {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        let bytes = encoder.write_all(text.as_bytes()).and_then(|()| encoder.finish()).map_err(|e| format!("{}: {e}", gz.display()))?;
        (gz.as_path(), path, bytes)
    } else {
        (path, gz.as_path(), text.into_bytes())
    };
    std::fs::write(target, bytes).map_err(|e| format!("{}: {e}", target.display()))?;
    if other.exists() {
        std::fs::remove_file(other).map_err(|e| format!("{}: {e}", other.display()))?;
    }
    Ok(())
}

fn passing_path(root: &Path, args: &Args) -> PathBuf {
    expected_path(root, args).with_extension("passing")
}

/// The cases of the suite that run in the context, filtered.
fn selected(args: &Args) -> Result<Vec<Case>, String> {
    let cases = corpus()?.cases(&format!("tlc/{}", args.suite)).map_err(|e| e.to_string())?;
    Ok(cases
        .into_iter()
        .filter(|c| c.contexts().contains(&args.context))
        .filter(|c| args.filter.as_ref().is_none_or(|f| c.id.contains(f.as_str())))
        .collect())
}

/// Runs `work` over `items` on `jobs` threads; results in input order.
fn parallel<T: Send + Sync + 'static, R: Send + 'static>(
    items: Vec<T>,
    jobs: usize,
    work: impl Fn(&T) -> R + Send + Sync + 'static,
) -> Vec<R> {
    let items = Arc::new(items);
    let next = Arc::new(Mutex::new(0usize));
    let work = Arc::new(work);
    let (tx, rx) = mpsc::channel();
    let handles: Vec<_> = (0..jobs.max(1))
        .map(|_| {
            let (items, next, work, tx) = (items.clone(), next.clone(), work.clone(), tx.clone());
            std::thread::spawn(move || {
                loop {
                    let i = {
                        let mut n = next.lock().expect("lock");
                        let i = *n;
                        *n += 1;
                        i
                    };
                    let Some(item) = items.get(i) else { break };
                    let _ = tx.send((i, work(item)));
                }
            })
        })
        .collect();
    drop(tx);
    let mut results: BTreeMap<usize, R> = rx.into_iter().collect();
    for h in handles {
        let _ = h.join();
    }
    (0..results.len()).map(|i| results.remove(&i).expect("every result")).collect()
}

fn scratch_dir(root: &Path, engine: &str, case: &Case, context: Context) -> Result<PathBuf, String> {
    let dir = root.join("target/conformance").join(engine).join(&case.id).join(context.name());
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

enum ChildError {
    Timeout,
    /// The resident set passed the limit, in bytes.
    Memory(u64),
    Spawn(String),
}

/// The resident set a tlars child may reach before it is stopped. TLC records with `-Xmx1g`;
/// a case that needs far more in tlars would take the machine down with it in a parallel run.
const TLARS_RSS_LIMIT: u64 = 4 << 30;

/// How often [`run_child`] reads the child's resident set.
const RSS_POLL: Duration = Duration::from_millis(100);

/// `VmRSS` of process `pid` in bytes, from `/proc`; `None` once it has exited.
fn resident_bytes(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let kb = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?.trim().trim_end_matches("kB").trim();
    kb.parse::<u64>().ok().map(|kb| kb * 1024)
}

/// Runs `command` with its stdout captured and stderr discarded, killed after [`TIMEOUT`] or
/// once its resident set passes `rss_limit`. The stdout reaches end of file when the child
/// exits, so the wait ends as soon as the child does; the limit is checked every [`RSS_POLL`].
fn run_child(mut command: std::process::Command, rss_limit: Option<u64>) -> Result<(std::process::ExitStatus, Vec<u8>), ChildError> {
    let mut child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| ChildError::Spawn(e.to_string()))?;
    let mut stdout = child.stdout.take().expect("piped");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let deadline = std::time::Instant::now() + TIMEOUT;
    let stop = loop {
        let wait = deadline.saturating_duration_since(std::time::Instant::now()).min(RSS_POLL);
        match rx.recv_timeout(wait) {
            Ok(out) => return child.wait().map(|s| (s, out)).map_err(|e| ChildError::Spawn(e.to_string())),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(ChildError::Spawn("the stdout reader stopped".into())),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if let Some(rss) = rss_limit.and_then(|limit| resident_bytes(child.id()).filter(|&rss| rss > limit)) {
            break ChildError::Memory(rss);
        }
        if std::time::Instant::now() >= deadline {
            break ChildError::Timeout;
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    Err(stop)
}

/// TLC on one case: the JVM `hosts.ts` runs, killed after [`TIMEOUT`].
fn run_tlc(jar: &str, root: &Path, case: &Case, context: Context) -> Result<Outcome, String> {
    let dir = scratch_dir(root, "tlc", case, context)?;
    let args = case.materialize(context, &dir).map_err(|e| e.to_string())?;
    let jvm: Vec<String> = TLC_JVM_ARGS.iter().map(|a| if *a == "-Xss2m" { case.stack() } else { a.to_string() }).collect();
    let mut command = std::process::Command::new("java");
    command.args(&jvm).args(["-cp", jar, "tlc2.TLC"]).args(&args).current_dir(&dir).env("LC_ALL", RECORDING_LOCALE);
    // No limit of ours: `-Xmx1g` bounds the JVM, and running out of it is part of the outcome.
    let (status, out) = match run_child(command, None) {
        Ok(done) => done,
        Err(ChildError::Timeout) => return Err(format!("{}: TLC timed out", case.id)),
        Err(ChildError::Memory(rss)) => return Err(format!("{}: TLC reached {rss} bytes", case.id)),
        Err(ChildError::Spawn(e)) => return Err(format!("java: {e}")),
    };
    let out = String::from_utf8_lossy(&out).into_owned();
    let exit = status.code().ok_or_else(|| format!("{}: TLC killed by a signal", case.id))?;
    let transcript = if case.is_exit_only() {
        String::new()
    } else {
        transcript::normalize(&out, &dir.display().to_string(), context.keeps_state_space())
    };
    Ok(Outcome { exit, transcript })
}

/// Cases recorded between two writes of the expectations, so that a long recording that
/// stops loses at most this many.
const RECORD_CHUNK: usize = 1000;

pub(crate) fn record(root: &Path, args: &Args) -> Result<(), String> {
    let jar = std::env::var("TLA2TOOLS_JAR").map_err(|_| "TLA2TOOLS_JAR is not set; run inside `nix develop`")?;
    let context = args.context;
    let path = expected_path(root, args);
    let mut expected = read_expectations(&path)?.unwrap_or_default();
    let cases: Vec<Case> =
        selected(args)?.into_iter().filter(|c| !args.resume || !expected.0.contains_key(&(c.id.clone(), context))).collect();
    std::fs::create_dir_all(path.parent().expect("parent")).map_err(|e| e.to_string())?;
    let mut failures = Vec::new();
    let mut recorded = 0;
    for chunk in cases.chunks(RECORD_CHUNK) {
        let (jar, root_owned) = (jar.clone(), root.to_path_buf());
        let results = parallel(chunk.to_vec(), args.jobs, move |case| run_tlc(&jar, &root_owned, case, context));
        for (case, result) in chunk.iter().zip(results) {
            match result {
                Ok(outcome) => {
                    expected.0.insert((case.id.clone(), context), outcome);
                    recorded += 1;
                }
                Err(e) => failures.push(e),
            }
        }
        write_expectations(&path, &expected)?;
        println!("recorded {recorded}/{} cases into {}", cases.len(), path.display());
    }
    if cases.is_empty() && !expected.0.is_empty() {
        // Nothing left to record: rewrite in the form the size calls for.
        write_expectations(&path, &expected)?;
    }
    if failures.is_empty() { Ok(()) } else { Err(failures.join("\n")) }
}

enum Verdict {
    Pass,
    /// A difference tlars did not announce: wrong behaviour rather than a missing feature.
    Mismatch(String),
    /// tlars stopped at a construct it does not implement, and said so.
    Unimplemented(String),
    Panic(String),
    Timeout,
    /// Stopped at [`TLARS_RSS_LIMIT`]; the resident set it had reached, in bytes.
    Memory(u64),
}

/// TLC stopped with `SYSTEM_OUT_OF_MEMORY` (1001, exit 255): where the `-Xmx1g` heap of
/// the recording runs out depends on the JVM's allocations, not on TLC's evaluation, so
/// tlars has nothing to agree with. A run that needs an array longer than the JVM allows
/// fails the same way at any heap size and is compared (`Requested array size exceeds VM
/// limit`), but only when a Java override reports it: at the top level it is 1001 as well.
fn tlc_ran_out_of_heap(want: &Outcome) -> bool {
    want.exit == 255 && want.transcript.lines().any(|l| l.starts_with("1001:"))
}

/// What a `todo!` panic says. A panic message cannot come from the spec under test, so
/// matching on it is unambiguous; `EvalError::unimplemented` is reported out of band instead
/// (`Invocation::unimplemented`), because a spec's own `Print` could imitate its text.
const UNIMPLEMENTED_PANIC: &str = "not yet implemented";

/// A run that reported a construct tlars does not implement never counts as a pass, however
/// its exit status compares: the agreement would be accidental, and an `exit-only` case has
/// no transcript that would expose it.
fn verdict(want: &Outcome, got: &Outcome, unimplemented: bool) -> Verdict {
    if unimplemented {
        let difference = if got == want {
            "exit and transcript agree, but the run stopped at an unimplemented construct".to_string()
        } else {
            first_difference(want, got)
        };
        return Verdict::Unimplemented(difference);
    }
    if got == want {
        return Verdict::Pass;
    }
    Verdict::Mismatch(first_difference(want, got))
}

/// tlars on one case, in a child process (`xtask conformance run-one`) that is killed after
/// [`TIMEOUT`] or at [`TLARS_RSS_LIMIT`]. A process per case returns what the run allocated: SANY's object graph is
/// `Rc` cycles that outlive the run, about 4 MB a case, and a timed-out run stops for good.
fn run_tlars(root: &Path, case: &Case, context: Context) -> Result<(Outcome, bool), Verdict> {
    let dir = scratch_dir(root, "tlars", case, context).map_err(Verdict::Panic)?;
    let args = case.materialize(context, &dir).map_err(|e| Verdict::Panic(e.to_string()))?;
    let exe = std::env::current_exe().map_err(|e| Verdict::Panic(e.to_string()))?;
    let mut command = std::process::Command::new(exe);
    command.args(["conformance", "run-one"]).arg(&dir).args(&args);
    let (status, out) = match run_child(command, Some(TLARS_RSS_LIMIT)) {
        Ok(done) => done,
        Err(ChildError::Timeout) => return Err(Verdict::Timeout),
        Err(ChildError::Memory(rss)) => return Err(Verdict::Memory(rss)),
        Err(ChildError::Spawn(e)) => return Err(Verdict::Panic(e)),
    };
    let out = String::from_utf8_lossy(&out);
    let (header, body) = out.split_once('\n').unwrap_or((&out, ""));
    match header.split(' ').collect::<Vec<_>>().as_slice() {
        ["exit", exit, unimplemented] => {
            let exit = exit.parse().map_err(|_| Verdict::Panic(format!("run-one header {header:?}")))?;
            let transcript = if case.is_exit_only() {
                String::new()
            } else {
                transcript::normalize(body, &dir.display().to_string(), context.keeps_state_space())
            };
            Ok((Outcome { exit, transcript }, *unimplemented == "1"))
        }
        ["panic"] => Err(Verdict::Panic(body.to_string())),
        // No header: the process died before it could write one (an abort, a signal).
        _ => Err(Verdict::Panic(format!("run-one ended with {status} and no result"))),
    }
}

/// `xtask conformance run-one <dir> <args>`: tlars once, in-process, on a thread with a stack
/// as large as `-Xss`. Writes `exit <status> <unimplemented 0|1>` and then tlars's stdout, or
/// `panic` and then the panic message, for [`run_tlars`] to read.
pub(crate) fn run_one(dir: PathBuf, args: Vec<String>) -> Result<(), String> {
    // A panic is a verdict here; the default hook would print it to stderr.
    std::panic::set_hook(Box::new(|_| {}));
    let result = std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            let out = Arc::new(Mutex::new(Vec::new()));
            let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let inv = tlars_check::Invocation {
                args,
                system_properties: Vec::new(),
                cwd: dir,
                stdout: Box::new(SharedBuf(out.clone())),
                stderr: Box::new(std::io::sink()),
                // Hermetic: `System.in` at end of file, so a paused run resumes at once.
                stdin: Box::new(std::io::empty()),
                env: tlars_check::Env::hermetic(),
                unimplemented: Some(flag.clone()),
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tlars_check::run(inv)));
            let text = std::mem::take(&mut *out.lock().expect("lock"));
            match result {
                Ok(status) => {
                    let unimplemented = u8::from(flag.load(std::sync::atomic::Ordering::Relaxed));
                    let mut reply = format!("exit {} {unimplemented}\n", status as i32).into_bytes();
                    reply.extend_from_slice(&text);
                    reply
                }
                Err(p) => format!("panic\n{}", panic_message(&p)).into_bytes(),
            }
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "run-one thread".to_string())?;
    std::io::stdout().write_all(&result).map_err(|e| e.to_string())
}

struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for SharedBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn panic_message(p: &Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default()
}

fn first_difference(expected: &Outcome, actual: &Outcome) -> String {
    if expected.exit != actual.exit {
        return format!("exit: TLC {} tlars {}", expected.exit, actual.exit);
    }
    let (e, a): (Vec<&str>, Vec<&str>) = (expected.transcript.lines().collect(), actual.transcript.lines().collect());
    let i = e.iter().zip(&a).position(|(x, y)| x != y).unwrap_or(e.len().min(a.len()));
    format!("line {}: TLC {:?} tlars {:?}", i + 1, e.get(i), a.get(i))
}

pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    let path = expected_path(root, args);
    let expected = Arc::new(
        read_expectations(&path)?.ok_or_else(|| format!("{}: no expectations; run `xtask conformance record` first", path.display()))?,
    );
    let (deferred, cases): (Vec<Case>, Vec<Case>) = selected(args)?
        .into_iter()
        .filter(|c| expected.0.contains_key(&(c.id.clone(), args.context)))
        .partition(|c| c.deferred_to().is_some());
    let (out_of_heap, cases): (Vec<Case>, Vec<Case>) =
        cases.into_iter().partition(|c| tlc_ran_out_of_heap(&expected.0[&(c.id.clone(), args.context)]));
    let mut later: BTreeMap<&str, usize> = BTreeMap::new();
    for c in &deferred {
        *later.entry(c.deferred_to().expect("deferred")).or_default() += 1;
    }
    let context = args.context;
    let root_owned = root.to_path_buf();
    let exp = expected.clone();
    let verdicts = parallel(cases.clone(), args.jobs, move |case| {
        let want = &exp.0[&(case.id.clone(), context)];
        match run_tlars(&root_owned, case, context) {
            Ok((got, unimplemented)) => verdict(want, &got, unimplemented),
            Err(Verdict::Panic(m)) if m.contains(UNIMPLEMENTED_PANIC) => Verdict::Unimplemented(format!("panic: {m}")),
            Err(v) => v,
        }
    });

    let category = |id: &str| id.split('/').nth(2).unwrap_or("?").to_string();
    let mut by_category: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut passing = Vec::new();
    let mut report = String::new();
    let mut panics: BTreeMap<String, usize> = BTreeMap::new();
    let mut real = 0;
    let mut unimplemented = 0;
    for (case, v) in cases.iter().zip(&verdicts) {
        let entry = by_category.entry(category(&case.id)).or_default();
        entry.1 += 1;
        match v {
            Verdict::Pass => {
                entry.0 += 1;
                passing.push(case.id.clone());
            }
            Verdict::Mismatch(d) => {
                real += 1;
                report.push_str(&format!("REAL {} mismatch: {d}\n", case.id));
            }
            Verdict::Unimplemented(d) => {
                unimplemented += 1;
                report.push_str(&format!("{} unimplemented: {d}\n", case.id));
            }
            Verdict::Panic(m) => {
                real += 1;
                let first = m.lines().next().unwrap_or("").to_string();
                *panics.entry(first.clone()).or_default() += 1;
                report.push_str(&format!("REAL {} panic: {first}\n", case.id));
            }
            Verdict::Timeout => {
                real += 1;
                report.push_str(&format!("REAL {} timeout\n", case.id));
            }
            Verdict::Memory(rss) => {
                real += 1;
                report.push_str(&format!("REAL {} memory: stopped at {} MB\n", case.id, rss >> 20));
            }
        }
    }
    let total: usize = by_category.values().map(|v| v.1).sum();
    for (c, (p, n)) in &by_category {
        println!("  {c:<16} {p:>4}/{n}");
    }
    println!(
        "{} {}: {}/{total} pass, {real} real mismatches, {unimplemented} blocked on unimplemented features",
        args.suite,
        context.name(),
        passing.len()
    );
    if !later.is_empty() {
        println!("  not run (later milestones): {}", later.iter().map(|(m, n)| format!("{m} {n}")).collect::<Vec<_>>().join(", "));
    }
    if !out_of_heap.is_empty() {
        println!("  not run (TLC ran out of its -Xmx1g heap): {}", out_of_heap.len());
    }
    for (m, n) in panics.iter().rev().take(5) {
        println!("  {n:>4} panics: {m}");
    }
    let report_path = root.join(format!("target/conformance/{}-{}.report.txt", args.suite, context.name()));
    std::fs::create_dir_all(report_path.parent().expect("parent")).map_err(|e| e.to_string())?;
    std::fs::write(&report_path, &report).map_err(|e| e.to_string())?;
    println!("failures: {}", report_path.display());

    let listed: Vec<String> =
        std::fs::read_to_string(passing_path(root, args)).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default();
    let regressed: Vec<&String> = listed.iter().filter(|id| cases.iter().any(|c| &&c.id == id) && !passing.contains(id)).collect();
    match args.mode {
        RunMode::Update if args.filter.is_none() => {
            std::fs::write(passing_path(root, args), passing.iter().map(|p| format!("{p}\n")).collect::<String>())
                .map_err(|e| e.to_string())?;
            println!("wrote {}", passing_path(root, args).display());
        }
        RunMode::Update => return Err("--update needs the whole suite (no --filter)".into()),
        _ => {}
    }
    if !regressed.is_empty() {
        let msg = format!(
            "{} listed cases no longer pass:\n{}",
            regressed.len(),
            regressed.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n")
        );
        if args.mode == RunMode::Check {
            return Err(msg);
        }
        println!("{msg}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expectations(cases: usize, line: &str) -> Expectations {
        let mut e = Expectations::default();
        for i in 0..cases {
            e.0.insert((format!("tlc/x/{i}"), Context::Assume), Outcome { exit: 10, transcript: format!("{line} {i}") });
        }
        e
    }

    #[test]
    fn a_child_past_the_memory_limit_is_stopped() {
        // `tail` keeps the last line in memory, and `/dev/zero` is one line that never ends.
        let mut command = std::process::Command::new("tail");
        command.args(["-n", "1", "/dev/zero"]);
        let started = std::time::Instant::now();
        match run_child(command, Some(64 << 20)) {
            Err(ChildError::Memory(rss)) => assert!(rss > 64 << 20, "{rss}"),
            Err(ChildError::Timeout) => panic!("timed out instead of stopping at the limit"),
            Err(ChildError::Spawn(e)) => panic!("{e}"),
            Ok((status, _)) => panic!("finished with {status}"),
        }
        assert!(started.elapsed() < TIMEOUT / 2);
    }

    #[test]
    fn large_expectations_are_compressed_and_read_back() {
        let dir = std::env::temp_dir().join(format!("xtask-expectations-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("s-assume.txt");
        let small = expectations(3, "2105:1 small");
        write_expectations(&path, &small).expect("write");
        assert!(path.exists() && !compressed_path(&path).exists());
        assert_eq!(read_expectations(&path).expect("read").expect("some").0, small.0);

        let large = expectations(PLAIN_LIMIT / 100 + 1, &"2105:1 large ".repeat(8));
        write_expectations(&path, &large).expect("write");
        assert!(!path.exists() && compressed_path(&path).exists());
        let first = std::fs::read(compressed_path(&path)).expect("bytes");
        assert!(first.len() < PLAIN_LIMIT / 10);
        assert_eq!(read_expectations(&path).expect("read").expect("some").0, large.0);
        write_expectations(&path, &large).expect("write");
        assert_eq!(std::fs::read(compressed_path(&path)).expect("bytes"), first, "the same expectations give the same bytes");

        write_expectations(&path, &small).expect("write");
        assert!(path.exists() && !compressed_path(&path).exists());
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}
