//! Whole-spec runs compared with TLC, for behaviour the corpus does not reach: each fixture
//! under `tests/specs/<case>/` is a spec and a cfg, and `tests/golden/specs.txt` holds the
//! exit status and normalised `-tool` transcript TLC at the pinned revision produced for it
//! (recorded by `tools/golden/spec_golden.sh`). tlars runs the same arguments in-process and
//! must agree on both. A fixture's `outputs` file names files the run writes; their contents
//! follow the transcript and must agree too.
//!
//! A fixture holding a `blocked` file asks for the opposite: tlars must stop at a construct
//! it does not implement and say so, because TLC's output depends on something tlars has no
//! way to produce. Agreeing by accident is a failure there too, as it is in
//! `xtask conformance run`, and so is still announcing a construct for a fixture with no
//! `blocked` file.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tlars_conformance::{DETERMINISTIC_ARGS, transcript};

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Undoes the recorder's escaping in one left-to-right pass: a transcript can hold a
/// literal `\n` of its own (a message TLC embedded in a string), which two passes of
/// `replace` would turn into a newline.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn specs_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/specs")
}

/// The fixture's files copied into a scratch directory, so the run writes nothing into the
/// repository, and the extra arguments its `args` file asks for. A `-D<prop>=<value>` there
/// is a JVM argument to TLC, so it becomes a system property rather than an argument.
fn materialize(case: &str, dir: &Path) -> (Vec<String>, Vec<(String, String)>) {
    let source = specs_dir().join(case);
    let mut extra = Vec::new();
    let mut properties = Vec::new();
    for entry in std::fs::read_dir(&source).expect("fixture directory") {
        let path = entry.expect("entry").path();
        let name = path.file_name().expect("file name").to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&path).expect("fixture file");
        if name == "args" {
            for line in text.lines().filter(|l| !l.is_empty()) {
                match line.strip_prefix("-D").and_then(|p| p.split_once('=')) {
                    Some((key, value)) => properties.push((key.to_string(), value.to_string())),
                    None => extra.push(line.to_string()),
                }
            }
        } else if name != "blocked" && name != "outputs" {
            std::fs::write(dir.join(&name), text).expect("write fixture");
        }
    }
    let mut args = vec!["-tool".to_string()];
    args.extend(DETERMINISTIC_ARGS.iter().map(|a| a.to_string()));
    args.push("-metadir".into());
    args.push(dir.join(".meta").display().to_string());
    // An `args` file that names its own -config (a cfg embedded in the .tla) keeps it.
    if !extra.iter().any(|a| a == "-config") {
        extra.push("-config".into());
        extra.push(format!("{case}.cfg"));
    }
    args.extend(extra);
    args.push(format!("{case}.tla"));
    properties.push(("tlc2.output.MP.noTimestamps".into(), "true".into()));
    (args, properties)
}

/// tlars on one fixture, in-process on a thread with a stack as large as TLC's `-Xss`.
/// The flag is `EvalError::unimplemented` reported out of band, as the corpus harness reads
/// it: a spec's own `Print` could otherwise imitate the text.
fn run_tlars(case: &str) -> (i32, String, bool) {
    run_tlars_in(case, "spec_golden")
}

/// [`run_tlars`] with its scratch directory under `CARGO_TARGET_TMPDIR/<scratch>/<case>`, so
/// runs of one case on several threads do not share files.
fn run_tlars_in(case: &str, scratch: &str) -> (i32, String, bool) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(scratch).join(case);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clear scratch");
    }
    std::fs::create_dir_all(&dir).expect("scratch");
    let (args, properties) = materialize(case, &dir);
    let out = Captured::default();
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (captured, scratch, announced) = (out.clone(), dir.clone(), flag.clone());
    let status = std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            tlars_check::run(tlars_check::Invocation {
                args,
                system_properties: properties,
                cwd: scratch,
                stdout: Box::new(captured),
                stderr: Box::new(std::io::sink()),
                stdin: Box::new(std::io::empty()),
                // A time of thirteen digits, as in the recordings: the modules TLC generates
                // have it in the names of their definitions, which shifts the columns.
                env: tlars_check::Env {
                    clock: tlars_check::Clock::Fixed { epoch_millis: 1_700_000_000_000, utc_offset_minutes: 0 },
                    ..tlars_check::Env::hermetic()
                },
                unimplemented: Some(announced),
            })
        })
        .expect("spawn")
        .join()
        .expect("tlars panicked");
    let text = String::from_utf8_lossy(&out.0.lock().expect("lock")).into_owned();
    let directory = dir.display().to_string();
    let mut transcript = transcript::normalize(&text, &directory, true);
    transcript.push('\n');
    transcript.push_str(&written_files(case, &dir, &directory));
    (status as i32, transcript, flag.load(std::sync::atomic::Ordering::Relaxed))
}

/// A trace-exploration spec's `\* Generated on <date>` line, which holds the wall-clock time
/// it was written at, with the time replaced by `<date>` as the recorder does.
fn generated_on(text: &str) -> String {
    const PREFIX: &str = "\\* Generated on ";
    let lines: Vec<String> =
        text.split('\n').map(|l| if l.starts_with(PREFIX) { format!("{PREFIX}<date>") } else { l.to_string() }).collect();
    lines.join("\n")
}

/// The files the fixture's `outputs` file names, as the recorder appends them: `== file
/// <name>`, then the exact contents with the run directory replaced by `<dir>`.
fn written_files(case: &str, dir: &Path, directory: &str) -> String {
    let Ok(list) = std::fs::read_to_string(specs_dir().join(case).join("outputs")) else { return String::new() };
    let mut text = String::new();
    for name in list.lines().filter(|l| !l.is_empty()) {
        match std::fs::read(dir.join(name)) {
            Ok(bytes) => {
                let content = generated_on(&String::from_utf8_lossy(&bytes)).replace(directory, "<dir>");
                text.push_str(&format!("== file {name}\n{content}\n"));
            }
            Err(_) => text.push_str(&format!("== missing {name}\n")),
        }
    }
    text
}

#[test]
fn spec_runs_match_tlc() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/specs.txt");
    let text = std::fs::read_to_string(&path).expect("golden file");
    let mut cases = Vec::new();
    let mut failures = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split('\u{1f}').collect();
        let case = f[0];
        let expected_status: i32 = f[1].parse().expect("status");
        let expected = unescape(f[2]);
        cases.push(case.to_string());
        let (status, actual, announced) = run_tlars(case);
        let blocked = specs_dir().join(case).join("blocked").exists();
        if blocked {
            if !announced {
                failures.push(format!(
                    "{case}: tlars no longer stops at an unimplemented construct; drop the `blocked` file\n  tlars ({status}):\n{actual}"
                ));
            }
            continue;
        }
        if announced {
            failures.push(format!("{case}: tlars stopped at an unimplemented construct\n  tlars ({status}):\n{actual}"));
        } else if status != expected_status || actual.trim_end() != expected.trim_end() {
            failures.push(format!("{case}\n  tlars ({status}):\n{actual}\n  tlc   ({expected_status}):\n{expected}"));
        }
    }
    let fixtures: Vec<String> = std::fs::read_dir(specs_dir())
        .expect("specs directory")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    let unrecorded: Vec<&String> = fixtures.iter().filter(|f| !cases.contains(f)).collect();
    assert!(unrecorded.is_empty(), "fixtures with no recording; run tools/golden/spec_golden.sh: {unrecorded:?}");
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures.join("\n"));
}

/// DESIGN.md decision 10: every Java static lives in a per-run `Session`, so runs that share a
/// process do not see each other. Each fixture runs once alone, then again on two threads at
/// the same time that go through the fixtures in opposite orders; all three runs must agree.
#[test]
fn runs_in_one_process_do_not_share_state() {
    let mut cases: Vec<String> = std::fs::read_dir(specs_dir())
        .expect("specs directory")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    cases.sort();
    let alone: Vec<_> = cases.iter().map(|c| run_tlars_in(c, "isolation-alone")).collect();
    let (forward, backward) = std::thread::scope(|scope| {
        let forward = scope.spawn(|| cases.iter().map(|c| run_tlars_in(c, "isolation-forward")).collect::<Vec<_>>());
        let backward = scope.spawn(|| {
            let mut runs: Vec<_> = cases.iter().rev().map(|c| run_tlars_in(c, "isolation-backward")).collect();
            runs.reverse();
            runs
        });
        (forward.join().expect("forward runs"), backward.join().expect("backward runs"))
    });
    let mut differ = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        if alone[i] != forward[i] || alone[i] != backward[i] {
            differ.push(format!("{case}\n  alone:\n{}\n  forward:\n{}\n  backward:\n{}", alone[i].1, forward[i].1, backward[i].1));
        }
    }
    assert!(
        differ.is_empty(),
        "{} fixtures depend on what else ran in the process. Move the state into `Session` (tlars-check) \
         or reset it in `support::enter` (tlars-sany):\n{}",
        differ.len(),
        differ.join("\n")
    );
}
