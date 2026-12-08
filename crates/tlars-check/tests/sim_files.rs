//! The files the simulator writes besides its output, compared byte for byte with the ones
//! TLC wrote for the same fixture, recorded by `tools/golden/sim_files_golden.sh`: the
//! `stats=` action flow graph and the `file=` trace modules. The conformance harness only
//! compares the output, so nothing else checks them.

use std::path::{Path, PathBuf};
use tlars_check::{Env, Invocation, run};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/sim_files");
const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/sim_files");

/// The names and contents of the files in `dir`, sorted by name.
fn files(dir: &Path, skip: &[String]) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .expect("read dir")
        .map(|e| e.expect("dir entry").path())
        .filter(|p| p.is_file())
        .map(|p| (p.file_name().expect("file name").to_string_lossy().into_owned(), p))
        .filter(|(name, _)| !skip.contains(name))
        .map(|(name, p)| (name, std::fs::read(p).expect("read file")))
        .collect();
    out.sort();
    out
}

fn run_fixture(name: &str) -> PathBuf {
    let fixture = Path::new(FIXTURES).join(name);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sim_files-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clear scratch");
    }
    std::fs::create_dir_all(&dir).expect("scratch");
    for ext in ["tla", "cfg"] {
        std::fs::copy(fixture.join(format!("{name}.{ext}")), dir.join(format!("{name}.{ext}"))).expect("copy fixture");
    }
    let mut args: Vec<String> =
        ["-tool", "-workers", "1", "-fp", "0", "-seed", "4", "-lncheck", "final", "-noGenerateSpecTE"].map(String::from).into();
    args.extend(["-metadir".into(), dir.join(".meta").display().to_string()]);
    let extra = std::fs::read_to_string(fixture.join("args")).expect("args");
    args.extend(extra.lines().filter(|l| !l.is_empty()).map(String::from));
    args.extend(["-config".into(), format!("{name}.cfg"), format!("{name}.tla")]);
    let status = run(Invocation {
        args,
        system_properties: Vec::new(),
        cwd: dir.clone(),
        stdout: Box::new(std::io::sink()),
        stderr: Box::new(std::io::sink()),
        stdin: Box::new(std::io::empty()),
        env: Env::hermetic(),
        unimplemented: None,
    });
    assert_eq!(status.code(), 0, "{name}: exit status");
    dir
}

#[test]
fn simulator_files_match_tlc() {
    let mut cases: Vec<String> =
        std::fs::read_dir(FIXTURES).expect("fixtures").map(|e| e.expect("dir entry").file_name().to_string_lossy().into_owned()).collect();
    cases.sort();
    assert!(!cases.is_empty(), "no fixtures under {FIXTURES}");
    let mut failures = Vec::new();
    for name in &cases {
        let dir = run_fixture(name);
        let written = files(&dir, &[format!("{name}.tla"), format!("{name}.cfg")]);
        let expected = files(&Path::new(GOLDEN).join(name), &[]);
        assert!(!expected.is_empty(), "{name}: TLC wrote no file; record with tools/golden/sim_files_golden.sh");
        let names = |v: &[(String, Vec<u8>)]| v.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
        if names(&written) != names(&expected) {
            failures.push(format!("{name}: tlars wrote {:?}, TLC wrote {:?}", names(&written), names(&expected)));
            continue;
        }
        for ((file, actual), (_, wanted)) in written.iter().zip(&expected) {
            if actual != wanted {
                failures.push(format!(
                    "{name}/{file}:\n--- tlars\n{}\n--- tlc\n{}",
                    String::from_utf8_lossy(actual),
                    String::from_utf8_lossy(wanted)
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures.join("\n"));
}
