//! The worker behind [`crate::load`]: `SpecProcessor.processSpec`'s call of `SANY.parse` and
//! its checks of the result, then [`super::freeze`].

use super::driver::{self, SanyExitCode, SanySettings};
use super::files::FilenameToStream;
use super::generated::SpecObj;
use super::java::*;
use super::support::{self, ErrorCode};
use crate::{Interner, SanyErrorCode, SanyFailed, graph};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;

/// What a load needs, owned, to move to the worker thread.
pub(crate) struct LoadJob {
    pub(crate) root_file: String,
    pub(crate) user_dir: Option<PathBuf>,
    pub(crate) library_paths: Vec<PathBuf>,
    pub(crate) working_dir: PathBuf,
    pub(crate) interner: Arc<Interner>,
    pub(crate) suppressed_codes: Vec<SanyErrorCode>,
    pub(crate) messages_as_errors: Vec<SanyErrorCode>,
    pub(crate) host: crate::Host,
    pub(crate) extra_root_extends: Vec<String>,
    /// The `-inv` expressions, which `TLCDebuggerExpression.process` turns into operators.
    pub(crate) debugger_exprs: Vec<String>,
    /// The cfg's `_POSSIBLE` names, which `processConfigPossible` wraps in a generated module.
    pub(crate) possible: Vec<String>,
}

/// One `println` by `SimpleSanyOutput`, or one to TLC's `ToolIO.out` or `ToolIO.err`.
pub(crate) enum ConsoleLine {
    Log(String),
    Out(String),
    Err(String),
}

thread_local! {
    /// Where this thread's console lines go during a load.
    static CONSOLE: RefCell<Option<Sender<ConsoleLine>>> = const { RefCell::new(None) };
}

/// Sends a console line, if a load is listening on this thread.
pub(crate) fn console(line: ConsoleLine) {
    CONSOLE.with(|c| {
        if let Some(tx) = &*c.borrow() {
            let _ = tx.send(line);
        }
    });
}

pub(crate) fn load_on_this_thread(job: LoadJob, tx: Sender<ConsoleLine>) -> Result<graph::SemanticGraph, SanyFailed> {
    CONSOLE.with(|c| *c.borrow_mut() = Some(tx));
    support::enter(&job.interner);
    support::set_host(job.host.clone());
    support::set_extra_root_extends(job.extra_root_extends.clone());
    let result = run(&job);
    CONSOLE.with(|c| *c.borrow_mut() = None);
    match result {
        Ok(r) => r,
        // Exceptions SANY itself does not catch escape `SANY.parse` as they would the JVM.
        Err(e) => panic!("uncaught exception in SANY: {e:?}"),
    }
}

fn error_strings(errors: JArr<JStr>) -> Vec<String> {
    errors.jget().iter().map(JToString::java_string).collect()
}

fn run(job: &LoadJob) -> JResult<Result<graph::SemanticGraph, SanyFailed>> {
    let resolver = FilenameToStream::new(job.user_dir.clone(), job.library_paths.clone(), job.working_dir.clone());
    let spec = SpecObj::new_2(JStr::of(&job.root_file), resolver.clone())?;
    let out = support::SanyOutput::new_0();
    // `SanySettings.forExternalCaller(suppressed, elevated)`.
    let settings = SanySettings {
        strict_error_codes: true,
        semantic_analysis: true,
        level_checking: true,
        linting: true,
        validate_pcal_translation: true,
        suppressed_codes: job.suppressed_codes.iter().map(|c| ErrorCode::of(c.name)).collect(),
        messages_as_error_codes: job.messages_as_errors.iter().map(|c| ErrorCode::of(c.name)).collect(),
    };
    let exit = match driver::parse(&spec, &out, &settings) {
        Ok(code) => code,
        Err(_) => return Ok(Err(SanyFailed::FrontEnd)),
    };
    let parse_errors = spec.getParseErrors()?;
    if !parse_errors.isSuccess()? {
        return Ok(Err(SanyFailed::Parse { errors: error_strings(parse_errors.getErrors()?) }));
    }
    let semantic_errors = spec.getSemanticErrors()?;
    if !semantic_errors.isSuccess()? {
        return Ok(Err(SanyFailed::Semantic { errors: error_strings(semantic_errors.getErrors()?) }));
    }
    if exit != SanyExitCode::Ok {
        return Ok(Err(SanyFailed::Exit(exit.code())));
    }
    let table = spec.getExternalModuleTable()?;
    let root = table.getRootModule()?;
    let mut processed = Vec::new();
    for expr in &job.debugger_exprs {
        processed.push(super::debugger_expr::process(&table, &root, expr)?);
    }
    let (mut extra, mut ops) = (Vec::new(), Vec::new());
    for p in &processed {
        if let super::debugger_expr::Processed::Op { op, module } = p {
            extra.extend(module.iter().cloned());
            ops.push(op.clone());
        }
    }
    let possible = match job.possible.as_slice() {
        [] => None,
        names => Some(super::possible::generate(&table, &root, &resolver, names)?),
    };
    let mut late = Vec::new();
    if let Some(Ok(p)) = &possible {
        late.extend(p.dependencies.iter().cloned());
        late.push(p.module.clone());
        ops.extend(p.track.iter().chain(&p.check).cloned());
    }
    let (mut graph, op_ids) = super::freeze::freeze(&table, &extra, &late, &ops, job.interner.clone())?;
    let mut op_ids = op_ids.into_iter();
    let exprs = processed
        .iter()
        .map(|p| p.failure().unwrap_or_else(|| graph::DebuggerExpr::Op(op_ids.next().expect("one id per operator"))))
        .collect();
    graph.set_debugger_exprs(exprs);
    let possible = possible.map(|p| {
        p.map(|p| {
            let track: Vec<_> = op_ids.by_ref().take(p.track.len()).collect();
            track.into_iter().zip(op_ids).map(|(track, check)| graph::PossibleOps { track, check }).collect()
        })
    });
    graph.set_possible(possible);
    Ok(Ok(graph))
}
