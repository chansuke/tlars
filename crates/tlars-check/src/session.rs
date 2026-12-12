//! Per-run replacement for every Java static TLC depends on.

use crate::cli::Options;
use crate::{Env, Invocation, property_is_true};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use tlars_java::sync::Mutex;
use tlars_msg::{Ec, ExitStatus, Reporter, ReporterConfig};
use tlars_sany::Interner;

pub(crate) struct Session<'a> {
    pub(crate) reporter: Reporter<'a>,
    /// `ToolIO.err`.
    pub(crate) stderr: Mutex<Box<dyn Write + Send + 'a>>,
    /// `System.in`, handed to the `Tool` so `TLCSet("pause", TRUE)` can wait on it.
    pub(crate) stdin: Mutex<Option<Box<dyn std::io::Read + Send>>>,
    /// Created before the cfg is parsed: cfg strings take the first tokens.
    pub(crate) interner: Arc<Interner>,
    pub(crate) options: Options,
    pub(crate) env: Env,
    pub(crate) cwd: PathBuf,
    /// Java system properties, in the order given (a later one wins).
    pub(crate) properties: Vec<(String, String)>,
    /// `TLC.startTime`, taken at the end of `handleParameters` (`TLC.java:1194`).
    pub(crate) start_millis: i64,
    /// `-fp`, or the TLC constructor's `new Random().nextInt(FP64.Polys.length)`.
    pub(crate) fp_index: usize,
    /// `-seed`, or `process()`'s `rng.nextLong()`.
    pub(crate) seed: i64,
    /// `TLC.metadir`, which `FileUtil.makeMetaDir` created at the end of
    /// `handleParameters`.
    pub(crate) metadir: String,
    /// `-dump`'s `IStateWriter`; `None` is TLC's `NoopStateWriter`.
    pub(crate) state_writer: Option<crate::state_writer::StateWriter>,
    /// `TLC.teSpec`: where the trace-exploration spec goes, when one is written.
    pub(crate) te_spec: Option<crate::te_spec::TeSpec>,
    /// `ModelConfig.getRawConstants()`, which the trace-exploration spec copies.
    pub(crate) raw_constants: std::sync::OnceLock<Vec<String>>,
}

impl<'a> Session<'a> {
    pub(crate) fn new(
        inv: Invocation<'a>,
        options: Options,
        system_properties: Vec<(String, String)>,
        user_file: Option<std::fs::File>,
    ) -> Self {
        let no_timestamps = property_is_true(&system_properties, "tlc2.output.MP.noTimestamps");
        let reporter = Reporter::new(
            inv.stdout,
            ReporterConfig {
                tool_mode: options.tool_mode,
                warnings_enabled: options.warnings_enabled,
                suppressed: options.suppressed.clone(),
                as_errors: options.messages_as_errors.clone(),
                debug: property_is_true(&system_properties, "tlc2.output.MP.noDebug"),
                now: inv.env.now_formatter(no_timestamps),
                unimplemented: inv.unimplemented.clone(),
            },
        );
        let reporter = match user_file {
            Some(file) => reporter.with_user_output(Box::new(file)),
            None => reporter,
        };
        let mut rng = tlars_java::JavaRandom::new(inv.env.entropy.seed());
        let fp_index = options.fp_index.unwrap_or_else(|| rng.next_int_bounded(crate::cli::MAX_FP_INDEX as i32 + 1) as usize);
        let seed = options.seed.unwrap_or_else(|| rng.next_long());
        // TODO(M3): `FileUtil.makeMetaDir` creates the states directory here; nothing writes
        // to it until the FPSet and trace files exist.
        Session {
            reporter,
            stderr: Mutex::new(inv.stderr),
            stdin: Mutex::new(Some(inv.stdin)),
            interner: Arc::new(Interner::new()),
            start_millis: inv.env.clock.now_millis(),
            options,
            env: inv.env,
            cwd: inv.cwd,
            properties: system_properties,
            fp_index,
            seed,
            metadir: String::new(),
            state_writer: None,
            te_spec: None,
            raw_constants: std::sync::OnceLock::new(),
        }
    }

    /// The end of `handleParameters` after the options are read (`TLC.java:1270-1302`):
    /// `-cleanup` empties `states`, the metadir is created, and the `-dump` file is opened.
    /// `Err` is the dump file TLC could not create.
    pub(crate) fn finish_parameters(&mut self) -> Result<(), String> {
        if self.options.generate_te_spec {
            let te = crate::te_spec::TeSpec::new(&self.options.spec, self.options.te_spec_out.as_deref(), self.start_millis);
            // The binary trace is a postcondition after the command line's own.
            if self.options.generate_te_spec_binary {
                self.options.extras.postconditions.push(te.binary_trace());
            }
            self.te_spec = Some(te);
        }
        if self.options.cleanup && self.options.recover.is_none() {
            // `FileUtil.deleteDir(TLCGlobals.metaRoot, true)`, relative to the working
            // directory; its result is ignored.
            let _ = std::fs::remove_dir_all(self.cwd.join("states"));
        }
        self.metadir = self.make_meta_dir();
        if let Some(dump) = &self.options.dump {
            self.state_writer = Some(crate::state_writer::StateWriter::open(dump, &self.metadir, &self.cwd)?);
        }
        Ok(())
    }

    /// `FileUtil.makeMetaDir(new Date(startTime), specDir, fromChkpt)`
    /// (`FileUtil.java:268-304`): the `-recover` directory as given, else a new directory
    /// named after the start time inside `-metadir`, or inside `states` next to a spec given
    /// by an absolute path, or inside `states` in the working directory.
    fn make_meta_dir(&self) -> String {
        if let Some(dir) = &self.options.recover {
            return dir.clone();
        }
        let root = match &self.options.metadir {
            Some(dir) => java_path(dir),
            None => {
                let spec = std::path::Path::new(&self.options.spec);
                let spec_dir = if spec.is_absolute() { spec.parent().map(|p| p.display().to_string()) } else { None };
                java_path(&spec_dir.map_or_else(|| "states".to_string(), |d| format!("{d}/states")))
            }
        };
        let pattern = if self.property("util.FileUtil.milliseconds").is_none_or(|v| v.eq_ignore_ascii_case("true")) {
            tlars_java::time::Pattern::MetaDir
        } else {
            tlars_java::time::Pattern::MetaDirSeconds
        };
        // A fixed clock carries its offset; the system clock is read as UTC, as `MP.now()`
        // reads it, where TLC uses `TimeZone.getDefault()`.
        let offset = match self.env.clock {
            crate::Clock::Fixed { utc_offset_minutes, .. } => utc_offset_minutes,
            crate::Clock::System => 0,
        };
        let name = tlars_java::time::format(pattern, self.start_millis, offset);
        let dir = if root.is_empty() { name.clone() } else { format!("{root}/{name}") };
        // `createExclusiveDirectoryWithApproximateName`: the parents, then the directory
        // itself, which must not exist yet.
        let absolute = self.cwd.join(&dir);
        let parent = absolute.parent().map(std::path::Path::to_path_buf).unwrap_or_default();
        let created = std::fs::create_dir_all(&parent).and_then(|()| std::fs::create_dir(&absolute));
        match created {
            Ok(()) => dir,
            // `Files.createTempDirectory(parent, name)` appends a random number; any
            // unused suffix names an equally fresh directory.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (0u64..)
                .map(|n| parent.join(format!("{name}{n}")))
                .find(|candidate| std::fs::create_dir(candidate).is_ok())
                .map(|p| p.display().to_string())
                .expect("an unused directory name"),
            Err(_) => todo!("M5: SYSTEM_METADIR_CREATION_ERROR when the metadir cannot be created"),
        }
    }

    /// `FileUtil.deleteDir(metadir, success)` in the checkers' `cleanup`: the whole tree
    /// after a run without errors, otherwise the directory only if it is empty.
    pub(crate) fn delete_meta_dir(&self, success: bool) {
        let path = self.cwd.join(&self.metadir);
        let _ = if success { std::fs::remove_dir_all(path) } else { std::fs::remove_dir(path) };
    }

    pub(crate) fn property(&self, name: &str) -> Option<&str> {
        self.properties.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub(crate) fn property_is_true(&self, name: &str) -> bool {
        property_is_true(&self.properties, name)
    }

    pub(crate) fn now_millis(&self) -> i64 {
        self.env.clock.now_millis()
    }

    /// `EC.ExitStatus.errorConstantToExitStatus` (`TLC.java:384`). Under `-continue` the
    /// checker itself returns `NO_ERROR` for violations; every other error keeps its status.
    pub(crate) fn exit_status(&self, ec: Ec) -> ExitStatus {
        ec.exit_status()
    }
}

/// `Paths.get(path).toString()`: repeated and trailing separators dropped.
fn java_path(path: &str) -> String {
    let absolute = path.starts_with('/');
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let joined = parts.join("/");
    if absolute { format!("/{joined}") } else { joined }
}
