//! `DFIDModelChecker` + `DFIDWorker`: iterative deepening. Each iteration (TLC's "level")
//! runs one worker that searches depth first from every initial state down to the
//! iteration's depth, over a fingerprint → status table ([`fpintset::MemFpIntSet`]) that
//! lets it skip what an earlier iteration finished.
//!
//! TLC asserts one worker, so the worker's state and the checker's are only ever touched by
//! that worker and, between iterations or while it waits, by the main thread.
//!
//! Where TLC picks with an unseeded `RandomGenerator` (the initial state, the successor to
//! descend into), tlars picks the first candidate. TLC's choice differs from run to run, so
//! no recorded output depends on it.

mod fpintset;

use crate::bfs::{is_java_error, java_class, print_process_failure};
use crate::session::Session;
use fpintset::MemFpIntSet;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;
use tlars_java::sync::{Condvar, Mutex};
use tlars_java::time::{Deadline, Remaining};
use tlars_msg::{Ec, Report};
use tlars_tool::{EvalError, EvalErrorKind, Flow, Halt, PartialState, State, Tool, WorkerLocals};

/// `TLCGlobals.progressInterval`.
const PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_millis(60_000);

/// What `this.tool.toString()` prints for the `FastTool` that `modelCheckImpl` names when
/// the call-stack replay of the initial states fails. It is `Object.toString()`, whose hash
/// the JVM picks per run; tlars prints a fixed one.
const FAST_TOOL_IDENTITY: &str = "tlc2.tool.impl.FastTool@1b6d3586";

/// `TLC.process`'s DFID branch: `new DFIDModelChecker(..)` and `modelCheck()`. The caller
/// already printed the banner.
pub(crate) fn model_check(tool: &Tool, session: &Session<'_>) -> Ec {
    let out = &session.reporter;
    let mut main_locals = tool.main_thread_locals();
    // `AbstractChecker`'s constructor: the warning and the `LiveCheck` for a temporal
    // property come before the assertions below throw.
    if tool.has_liveness() {
        if tool.has_symmetry()
            && let Err(w) = out.warning(Ec::TLC_FEATURE_UNSUPPORTED_LIVENESS_SYMMETRY, &[])
        {
            return print_process_failure(out, &EvalError::runtime(w.ec, w.message));
        }
        // The `LiveCheck` opens its dump, which the refusal below leaves with its header only.
        let live = tool.ev(&mut main_locals, out).live_spec().and_then(|spec| match spec {
            Some(spec) => crate::liveness::LiveCheck::new(spec, tool, session.state_writer.as_ref(), out).map(drop),
            None => Ok(()),
        });
        if let Err(e) = live {
            return print_process_failure(out, &e);
        }
    }
    // `createConfig()`, at the end of that constructor.
    tool.graph().interner().ensure(tlars_sany::JavaClass::TlcRuntime);
    tool.graph().interner().ensure(tlars_sany::JavaClass::RecordValue);
    // The `Assert.check`s of the `DFIDModelChecker` constructor, which `TLC.process` reports
    // through `printTLCRuntimeException`.
    let refusal = if tool.globals().workers != 1 {
        Some(
            "Depth-First Iterative Deepening mode does not support multiple workers (https://github.com/tlaplus/tlaplus/issues/548).  Please run TLC with a single worker.",
        )
    } else if tool.has_liveness() {
        Some(
            "Depth-First Iterative Deepening mode does not support checking liveness properties (https://github.com/tlaplus/tlaplus/issues/548).  Please check liveness properties in Breadth-First-Search mode.",
        )
    } else {
        None
    };
    if let Some(message) = refusal {
        return print_process_failure(out, &EvalError::runtime_with_params(Ec::GENERAL, message.to_string(), vec![message.to_string()]));
    }
    tool.attach_main_checker(std::sync::Arc::new(Published { start_millis: session.start_millis, clock: session.env.clock }));
    let max = session.options.dfid.expect("the driver runs DFID only with -dfid");
    let mut mc = DfidChecker {
        tool,
        out,
        max,
        check_deadlock: tool.globals().check_deadlock,
        continuation: tool.globals().continue_after_violation,
        seed: session.seed,
        worker_stack_bytes: session.env.worker_stack_bytes,
        clock: session.env.clock,
        start_millis: session.start_millis,
        fpset: Mutex::new(MemFpIntSet::new()),
        generated: AtomicU64::new(0),
        init_states: Vec::new(),
        init_err_state: None,
        status: Mutex::new(Status { done: false, err: None, error_code: Ec::NO_ERROR, keep_call_stack: false }),
        wake: Condvar::new(),
        writer: session.state_writer.as_ref(),
        expanding_level: std::sync::atomic::AtomicU32::new(1),
        summarized: Mutex::new(false),
    };
    // `AbstractChecker.modelCheck`: the recorded error code stands in for a clean result.
    let result = mc.model_check_impl(&mut main_locals);
    // `cleanup(success)`, which follows every `printSummary`: the dump is closed, then the
    // metadir goes. An early return of `modelCheckImpl` skips both.
    if *mc.summarized.lock() {
        if let Some(writer) = mc.writer {
            writer.close();
        }
        session.delete_meta_dir(result == Ec::NO_ERROR);
    }
    if result != Ec::NO_ERROR { result } else { mc.status.lock().error_code }
}

/// `TLCGlobals.mainChecker` for `TLCGet`: `DFIDModelChecker` keeps `AbstractChecker`'s
/// defaults, so every counter is -1.
struct Published {
    start_millis: i64,
    clock: crate::Clock,
}

impl tlars_tool::MainChecker for Published {
    fn distinct(&self) -> i64 {
        -1
    }
    fn generated(&self) -> i64 {
        -1
    }
    fn initial(&self) -> i64 {
        -1
    }
    fn queue(&self) -> i64 {
        -1
    }
    fn diameter(&self) -> i32 {
        -1
    }
    fn duration_secs(&self) -> i64 {
        (self.clock.now_millis() - self.start_millis) / 1000
    }
    fn stop(&self) {
        todo!("M5: TLCSet(\"exit\", TRUE) under -dfid, where AbstractChecker.stop throws UnsupportedOperationException");
    }
    fn fpset_contains(&self, _fp: tlars_tool::Fp) -> bool {
        todo!("M5: TLCExt!PickSuccessor under -dfid, which casts the DFIDModelChecker to a ModelChecker");
    }
    fn fpset_put(&self, _fp: tlars_tool::Fp) {
        todo!("M5: TLCExt!PickSuccessor under -dfid, which casts the DFIDModelChecker to a ModelChecker");
    }
    fn trace_fingerprints(&self, _uid: Option<tlars_tool::TraceUid>) -> tlars_tool::EvalResult<Vec<tlars_tool::TraceStep>> {
        Err(EvalError::from(tlars_tool::EvalErrorData {
            ec: Ec::GENERAL,
            message: "getTraceInfo(TLCState) not implemented for this AbstractChecker".into(),
            loc: None,
            kind: EvalErrorKind::Jvm { class: "java.lang.UnsupportedOperationException" },
            params: Vec::new(),
        }))
    }
}

/// `AbstractChecker`'s `done`, `errState`/`predErrState`, `errorCode` and `keepCallStack`.
struct Status {
    done: bool,
    /// `predErrState`, set with `errState`; TLC only asks whether `errState` is null.
    err: Option<State>,
    error_code: Ec,
    keep_call_stack: bool,
}

struct DfidChecker<'a> {
    tool: &'a Tool,
    out: &'a dyn Report,
    /// `TLCGlobals.DFIDMax`.
    max: i32,
    check_deadlock: bool,
    /// `TLCGlobals.continuation`.
    continuation: bool,
    seed: i64,
    worker_stack_bytes: usize,
    clock: crate::Clock,
    /// `startTime`, which the coverage report's overhead note compares against.
    start_millis: i64,
    fpset: Mutex<MemFpIntSet>,
    /// `numOfGenStates`.
    generated: AtomicU64,
    /// `theInitStates` and `theInitFPs`.
    init_states: Vec<(State, i64)>,
    /// `errState` as `doInit` leaves it when it throws: the state it was working on.
    init_err_state: Option<State>,
    status: Mutex<Status>,
    /// Woken when `done` is set (`notify`/`notifyAll` on the checker).
    wake: Condvar,
    /// `allStateWriter` (`-dump`).
    writer: Option<&'a crate::state_writer::StateWriter>,
    /// `getLevel()` of the state `doNext` last expanded, which the replay on the main
    /// thread expands again.
    expanding_level: std::sync::atomic::AtomicU32,
    /// `printSummary` ran, which TLC always follows with `cleanup`.
    summarized: Mutex<bool>,
}

/// What escaped `doInit` or `doNext`.
enum Thrown {
    Eval(EvalError),
    /// The `ClassCastException` of `IdThread.GetId()` on the main thread: the call-stack
    /// replay of `doNext` runs there, so any trace it tries to print fails.
    ClassCast,
}

impl From<EvalError> for Thrown {
    fn from(e: EvalError) -> Thrown {
        Thrown::Eval(e)
    }
}

/// The successor `doNext` was working on, for the trace of an error.
enum Succ {
    Partial(PartialState),
    Full(State),
}

/// The stack of the worker that prints a trace: `stateStack` and `curLevel`. `None` in
/// the replay on the main thread.
struct Stack<'s> {
    states: &'s [Option<State>],
    cur_level: usize,
}

impl<'a> DfidChecker<'a> {
    /// `modelCheckImpl` (`DFIDModelChecker.java:84-241`).
    fn model_check_impl(&mut self, locals: &mut WorkerLocals) -> Ec {
        let assumptions = self.tool.ev(locals, self.out).check_assumptions();
        if assumptions != Ec::NO_ERROR {
            return assumptions;
        }
        let mut result = Ec::NO_ERROR;
        match self.do_init(locals) {
            Ok(Ec::NO_ERROR) => {}
            Ok(ec) => return ec,
            Err(e) => {
                match self.init_err_state.take() {
                    Some(state) => {
                        let shown = match self.tool.ev(locals, self.out).print_state(&state, None) {
                            Ok(shown) => shown,
                            Err(e) => return print_process_failure(self.out, &e),
                        };
                        self.out.error(Ec::TLC_INITIAL_STATE, &[&init_message(&e), &shown]);
                    }
                    None => {
                        let body = tlars_msg::unexpected_exception_while("computing initial states", java_class(&e), &init_message(&e));
                        self.out.error(Ec::GENERAL, &[&body]);
                    }
                }
                // The replay under a `CallStackTool`: TLC prints `this.tool`, not the call
                // stack, if it fails again.
                self.generated.store(0, Relaxed);
                if self.do_init(locals).is_err() {
                    result = self.out.error(Ec::TLC_NESTED_EXPRESSION, &[FAST_TOOL_IDENTITY]);
                }
                self.print_summary();
                return result;
            }
        }
        self.out.message(Ec::TLC_INIT_GENERATED4, &[&self.generated.load(Relaxed).to_string(), &self.init_states.len().to_string()]);
        if self.tool.actions().is_empty() {
            self.report_success();
            self.print_summary();
            return result;
        }
        result = Ec::GENERAL;
        let mut terminated = false;
        let mut level = 2;
        while level <= self.max {
            if terminated {
                let replay = {
                    let status = self.status.lock();
                    status.err.as_ref().map(|pred| (pred.clone(), status.keep_call_stack))
                };
                match replay {
                    None => {
                        result = Ec::NO_ERROR;
                        self.report_success();
                    }
                    Some((pred, true)) => self.replay_next(locals, &pred),
                    Some((_, false)) => {}
                }
                break;
            }
            let (generated, distinct) = (self.generated.load(Relaxed), self.fpset.lock().size());
            self.out.message(Ec::TLC_PROGRESS_START_STATS_DFID, &[&level.to_string(), &generated.to_string(), &distinct.to_string()]);
            self.fpset.lock().inc_level();
            let outcome;
            (result, outcome) = self.run_tlc(level);
            self.status.lock().done = false;
            if result != Ec::NO_ERROR {
                self.print_summary();
                return result;
            }
            terminated = outcome.terminated || !outcome.more_level;
            level += 1;
        }
        self.print_summary();
        result
    }

    /// `doInit` (`:272-361`): every initial state first, then each in turn. `Err` is what
    /// it throws, with [`Self::init_err_state`] holding the state it was on.
    fn do_init(&mut self, locals: &mut WorkerLocals) -> Result<Ec, EvalError> {
        self.init_err_state = None;
        let mut ev = self.tool.ev(locals, self.out);
        let mut partials = Vec::new();
        match ev.init_states(&mut CollectInit { states: &mut partials }) {
            Ok(()) => {}
            Err(Halt::Eval(e)) => return Err(e),
            Err(Halt::Stop) => unreachable!("the init collector never stops"),
        }
        self.generated.store(partials.len() as u64, Relaxed);
        self.init_states = Vec::with_capacity(partials.len());
        for partial in &partials {
            let Some(state) = ev.complete(partial) else {
                let shown = ev.print_partial_state(partial);
                return Ok(self.out.error(Ec::TLC_STATE_NOT_COMPLETELY_SPECIFIED_INITIAL, &[&shown]));
            };
            match self.check_init_state(&mut ev, &state) {
                Ok(Ec::NO_ERROR) => {}
                Ok(ec) => return Ok(ec),
                Err(e) => {
                    self.init_err_state = Some(state);
                    return Err(e);
                }
            }
        }
        Ok(Ec::NO_ERROR)
    }

    /// One initial state of `doInit`, after `isGoodState`.
    fn check_init_state(&mut self, ev: &mut tlars_tool::Ev<'_>, state: &State) -> Result<Ec, EvalError> {
        let mut status = fpintset::NEW;
        if ev.is_in_model(state)? {
            let fp = ev.fingerprint(state)?.raw() as i64;
            status = self.fpset.lock().set_status(fp, fpintset::NEW);
            if status == fpintset::NEW {
                self.init_states.push((state.clone(), fp));
                // `allStateWriter.writeState(curState)`.
                if let Some(writer) = self.writer {
                    let node = crate::state_writer::Node { state, fp: tlars_tool::Fp::from_raw(fp as u64), level: 1 };
                    writer.write_state(ev, node)?;
                }
            }
        }
        if status != fpintset::NEW {
            return Ok(Ec::NO_ERROR);
        }
        for id in self.tool.invariants() {
            if !ev.check_invariant(id, state)? {
                let shown = ev.print_initial_violation(state)?;
                self.out.error(Ec::TLC_INVARIANT_VIOLATED_INITIAL, &[self.tool.invariant_name(id), &shown]);
                if !self.continuation {
                    return Ok(Ec::TLC_INVARIANT_VIOLATED_INITIAL);
                }
            }
        }
        for id in self.tool.implied_inits() {
            if !ev.check_implied_init(id, state)? {
                let shown = ev.print_initial_violation(state)?;
                return Ok(self.out.error(Ec::TLC_PROPERTY_VIOLATED_INITIAL, &[self.tool.implied_init_name(id), &shown]));
            }
        }
        Ok(Ec::NO_ERROR)
    }

    /// `runTLC(depth)` (`AbstractChecker.java:422-506`) with one `DFIDWorker`: the worker on
    /// its own thread, the main thread's progress loop, and what the worker left behind.
    fn run_tlc(&self, depth: i32) -> (Ec, Outcome) {
        let outcome = Mutex::new(Outcome { terminated: false, more_level: false });
        let builder = std::thread::Builder::new().name("TLCWorkerThread-000".to_string()).stack_size(self.worker_stack_bytes);
        self.tool.start_dfid_worker();
        let worker = || {
            let mut worker = Worker::new(self, depth);
            worker.run();
            *outcome.lock() = Outcome { terminated: worker.stop_code == 2, more_level: worker.more_level };
        };
        crate::threads::run(self, [(builder, worker)], || self.periodic_loop());
        let status = self.status.lock();
        let ec = if status.keep_call_stack { Ec::NO_ERROR } else { status.error_code };
        (ec, outcome.into_inner())
    }

    /// The main thread's loop in `runTLC`: the first report after 3 s, then one every
    /// `progressInterval` (`runTLCContinueDoing`), until the worker is done.
    fn periodic_loop(&self) {
        if self.wait_done(self.clock.deadline(std::time::Duration::from_millis(3000))) {
            return;
        }
        // `count = coverageInterval / progressInterval`, as in the BFS checker.
        let interval = self.tool.globals().coverage.unwrap_or(0);
        let mut count = interval;
        loop {
            if self.status.lock().done {
                return;
            }
            let (generated, distinct) = (self.generated.load(Relaxed), self.fpset.lock().size());
            self.out.message(Ec::TLC_PROGRESS_STATS_DFID, &[&generated.to_string(), &distinct.to_string()]);
            if count == 0 {
                self.report_coverage();
                count = interval;
            } else {
                count -= 1;
            }
            if self.wait_done(self.clock.deadline(PROGRESS_INTERVAL)) {
                return;
            }
        }
    }

    /// `this.wait(ms)` while `done` is false; whether it is set now.
    fn wait_done(&self, deadline: Deadline) -> bool {
        let mut status = self.status.lock();
        while !status.done {
            status = match deadline.remaining() {
                Remaining::Passed => return false,
                Remaining::Unbounded => self.wake.wait(status),
                Remaining::For(left) => self.wake.wait_timeout(status, left).0,
            };
        }
        true
    }

    /// `setDone()` and `notifyAll()`.
    fn set_done(&self) {
        self.status.lock().done = true;
        self.wake.notify_all();
    }

    /// `setErrState(curState, succState, keepCallStack, errorCode)`: `false` once an error
    /// is recorded in this iteration, unless `-continue`. The caller stops its worker.
    fn set_err_state(&self, cur: &State, keep_call_stack: bool, ec: Ec) -> bool {
        let mut status = self.status.lock();
        if !self.continuation && status.done {
            return false;
        }
        status.err = Some(cur.clone());
        status.error_code = ec;
        status.done = true;
        status.keep_call_stack = keep_call_stack;
        drop(status);
        self.wake.notify_all();
        true
    }

    /// The `keepCallStack` branch of `modelCheckImpl`: `doNext` again on the main thread
    /// under a `CallStackTool`, whose stack is printed if it throws.
    fn replay_next(&self, locals: &mut WorkerLocals, pred: &State) {
        locals.record_call_stack();
        let thrown = {
            let mut ev = self.tool.ev(locals, self.out);
            match ev.fingerprint(pred) {
                Ok(fp) => {
                    let mut succs = Vec::new();
                    self.do_next(&mut ev, None, &mut None, pred, fp.raw() as i64, true, &mut succs).is_err()
                }
                Err(_) => true,
            }
        };
        let stack = locals.take_call_stack().expect("recording was switched on");
        if thrown {
            self.out.error(Ec::TLC_NESTED_EXPRESSION, &[&stack.to_tlc_string(self.tool)]);
        }
    }

    /// `doNext` (`:374-626`). Returns whether no successor is a leaf of this iteration.
    /// Successors not completed in this iteration go to `succs`. `stop` is the worker's
    /// `stopCode`, which a recorded error sets to 2 (`setStop(2)`).
    #[expect(clippy::too_many_arguments, reason = "the parameters of TLC's doNext, plus the worker's stack and stop code")]
    fn do_next(
        &self,
        ev: &mut tlars_tool::Ev<'_>,
        stack: Option<&Stack<'_>>,
        stop: &mut Option<i32>,
        cur: &State,
        cfp: i64,
        is_leaf: bool,
        succs: &mut Vec<(State, i64)>,
    ) -> Result<bool, Thrown> {
        let mut succ: Option<Succ> = None;
        match self.do_next_body(ev, stack, stop, cur, cfp, is_leaf, succs, &mut succ) {
            Ok(no_leaf) => Ok(no_leaf),
            Err(thrown) => {
                // `catch (Throwable e)`: record it unless something already was, print the
                // trace, and rethrow. A stack overflow keeps no call stack.
                let (ec, keep) = match &thrown {
                    Thrown::Eval(e) if matches!(e.kind, EvalErrorKind::StackOverflow) => (Ec::SYSTEM_STACK_OVERFLOW, true),
                    _ => (Ec::GENERAL, false),
                };
                if self.set_err_state(cur, !keep, ec) {
                    *stop = Some(2);
                    let body;
                    let params: Vec<&str> = match &thrown {
                        Thrown::Eval(e) if ec == Ec::GENERAL => {
                            body = tlars_msg::unexpected_exception_while("computing the set of next states", java_class(e), &e.message);
                            vec![&body]
                        }
                        // The trace of a `ClassCastException` fails before it prints.
                        _ => Vec::new(),
                    };
                    self.print_trace(ev, stack, ec, &params, cur, succ.as_ref())?;
                }
                Err(thrown)
            }
        }
    }

    #[expect(clippy::too_many_arguments, reason = "do_next's parameters and the successor its catch reports")]
    fn do_next_body(
        &self,
        ev: &mut tlars_tool::Ev<'_>,
        stack: Option<&Stack<'_>>,
        stop: &mut Option<i32>,
        cur: &State,
        cfp: i64,
        is_leaf: bool,
        succs: &mut Vec<(State, i64)>,
        current: &mut Option<Succ>,
    ) -> Result<bool, Thrown> {
        let mut dead_locked = true;
        let mut all_succ_done = true;
        let mut all_succ_non_leaf = true;
        let actions = self.tool.actions();
        for action in actions {
            let mut partials = Vec::new();
            match ev.next_states_of(cur, action.id(), &mut CollectNext { states: &mut partials }) {
                Ok(()) => {}
                Err(Halt::Eval(e)) => return Err(e.into()),
                Err(Halt::Stop) => unreachable!("the successor collector never stops"),
            }
            // `Tool.getNextStates(action, state)`: `action.cm.incInvocations(nss.size())`.
            ev.coverage_generated(action.id(), partials.len() as u64);
            self.generated.fetch_add(partials.len() as u64, Relaxed);
            dead_locked = dead_locked && partials.is_empty();
            'succ: for partial in &partials {
                *current = Some(Succ::Partial(partial.copy()));
                let Some(state) = ev.complete(partial) else {
                    let ec = Ec::TLC_STATE_NOT_COMPLETELY_SPECIFIED_NEXT;
                    if self.set_err_state(cur, false, ec) {
                        *stop = Some(2);
                        let unassigned = ev.unassigned(partial);
                        let plural = if unassigned.len() > 1 { "s are" } else { " is" };
                        let names = unassigned.join(", ");
                        let label;
                        let params: Vec<&str> = if actions.len() == 1 {
                            vec![plural, &names]
                        } else {
                            label = ev.action_name(action.id());
                            vec![&label, plural, &names]
                        };
                        self.print_trace(ev, stack, ec, &params, cur, current.as_ref())?;
                    }
                    return Ok(all_succ_non_leaf);
                };
                *current = Some(Succ::Full(state.clone()));
                let in_model = ev.is_in_model(&state)? && ev.is_in_actions(cur, &state)?;
                let mut status = fpintset::NEW;
                if in_model {
                    let fp = ev.fingerprint(&state)?.raw() as i64;
                    let mut fpset = self.fpset.lock();
                    status = fpset.set_status(fp, fpintset::NEW);
                    all_succ_done = all_succ_done && fpintset::is_done(status);
                    all_succ_non_leaf = all_succ_non_leaf && !fpset.is_leaf(status);
                    let completed = fpset.is_completed(status);
                    drop(fpset);
                    // `writeState(curState, succState, NEW ? IsUnseen : IsSeen)`, with no action.
                    if let Some(writer) = self.writer {
                        use crate::state_writer::{Flags, Node};
                        let level = self.expanding_level.load(Relaxed);
                        let from = Node { state: cur, fp: tlars_tool::Fp::from_raw(cfp as u64), level };
                        let to = Node { state: &state, fp: tlars_tool::Fp::from_raw(fp as u64), level: level + 1 };
                        let flags = if status == fpintset::NEW { Flags::Unseen } else { Flags::Seen };
                        writer.write_successor(ev, from, to, flags, None, None)?;
                    }
                    if !completed {
                        succs.push((state.clone(), fp));
                    }
                }
                if status == fpintset::NEW {
                    for id in self.tool.invariants() {
                        let name = self.tool.invariant_name(id);
                        match ev.check_invariant(id, &state) {
                            Ok(true) => {}
                            Ok(false) => {
                                let ec = Ec::TLC_INVARIANT_VIOLATED_BEHAVIOR;
                                if self.continuation {
                                    self.print_trace(ev, stack, ec, &[name], cur, current.as_ref())?;
                                    // `break`, then `if (k < len) continue`: the implied
                                    // actions of this successor are skipped.
                                    continue 'succ;
                                }
                                if self.set_err_state(cur, false, ec) {
                                    *stop = Some(2);
                                    self.print_trace(ev, stack, ec, &[name], cur, current.as_ref())?;
                                }
                                return Ok(all_succ_non_leaf);
                            }
                            // A `java.lang.Error` is not an `Exception`.
                            Err(e) if is_java_error(&e) => return Err(e.into()),
                            Err(_) => {
                                let ec = Ec::TLC_INVARIANT_EVALUATION_FAILED;
                                if self.set_err_state(cur, true, ec) {
                                    *stop = Some(2);
                                    self.print_trace(ev, stack, ec, &[name], cur, current.as_ref())?;
                                }
                                return Ok(all_succ_non_leaf);
                            }
                        }
                    }
                }
                // The implied actions, even for a successor seen before.
                for id in self.tool.implied_actions() {
                    let name = self.tool.implied_action_name(id);
                    match ev.check_implied_action(id, cur, &state) {
                        Ok(true) => {}
                        Ok(false) => {
                            let ec = Ec::TLC_ACTION_PROPERTY_VIOLATED_BEHAVIOR;
                            if self.continuation {
                                self.print_trace(ev, stack, ec, &[name], cur, current.as_ref())?;
                                continue 'succ;
                            }
                            if self.set_err_state(cur, false, ec) {
                                *stop = Some(2);
                                self.print_trace(ev, stack, ec, &[name], cur, current.as_ref())?;
                            }
                            return Ok(all_succ_non_leaf);
                        }
                        Err(e) if is_java_error(&e) => return Err(e.into()),
                        Err(_) => {
                            let ec = Ec::TLC_ACTION_PROPERTY_EVALUATION_FAILED;
                            if self.set_err_state(cur, true, ec) {
                                *stop = Some(2);
                                self.print_trace(ev, stack, ec, &[name], cur, current.as_ref())?;
                            }
                            return Ok(all_succ_non_leaf);
                        }
                    }
                }
            }
            *current = None;
        }
        if dead_locked && self.check_deadlock {
            let ec = Ec::TLC_DEADLOCK_REACHED;
            if self.set_err_state(cur, false, ec) {
                *stop = Some(2);
                self.print_trace(ev, stack, ec, &[], cur, None)?;
            }
            return Ok(all_succ_non_leaf);
        }
        // DONE once every successor is, or for a leaf none of whose successors is new.
        if all_succ_done || (is_leaf && all_succ_non_leaf) {
            self.fpset.lock().set_status(cfp, fpintset::DONE);
        }
        Ok(all_succ_non_leaf)
    }

    /// `printTrace` (`:628-638`): the worker's `printInvariantTrace` for a violated
    /// invariant, its `printErrorTrace` for anything else.
    fn print_trace(
        &self,
        ev: &mut tlars_tool::Ev<'_>,
        stack: Option<&Stack<'_>>,
        ec: Ec,
        params: &[&str],
        s1: &State,
        s2: Option<&Succ>,
    ) -> Result<(), Thrown> {
        let Some(stack) = stack else { return Err(Thrown::ClassCast) };
        self.out.error(ec, params);
        self.out.error(Ec::TLC_BEHAVIOR_UP_TO_THIS_POINT, &[]);
        let at = |idx: usize| -> Result<&State, Thrown> {
            stack.states.get(idx).and_then(Option::as_ref).ok_or_else(|| {
                Thrown::Eval(EvalError::unimplemented(
                    "a -dfid trace through a stack entry the worker never set, which TLC prints as a NullPointerException (M5)".into(),
                ))
            })
        };
        if ec == Ec::TLC_INVARIANT_VIOLATED_BEHAVIOR {
            // `printInvariantTrace`: the stack up to and including `curLevel`, which is `s1`,
            // then `s2`, each as 2217 with no action and no ALIAS.
            for idx in 0..=stack.cur_level {
                let prev = if idx == 0 { None } else { Some(at(idx - 1)?) };
                self.print_invariant_line(ev, at(idx)?, prev, idx + 1)?;
            }
            let Some(Succ::Full(s2)) = s2 else { unreachable!("an invariant is checked on a complete successor") };
            self.print_invariant_line(ev, s2, Some(s1), stack.cur_level + 2)?;
            return Ok(());
        }
        // `printErrorTrace`: the stack below `curLevel`, then `s1` and `s2`, each as 2216.
        for idx in 0..stack.cur_level {
            let shown = ev.print_state(at(idx)?, None)?;
            self.out.state(Ec::TLC_STATE_PRINT1, &[&(idx + 1).to_string(), &shown]);
        }
        let shown = ev.print_state(s1, None)?;
        self.out.state(Ec::TLC_STATE_PRINT1, &[&(stack.cur_level + 1).to_string(), &shown]);
        if let Some(s2) = s2 {
            let shown = match s2 {
                Succ::Partial(p) => ev.print_partial_state(p),
                Succ::Full(s) => ev.print_state(s, None)?,
            };
            self.out.state(Ec::TLC_STATE_PRINT1, &[&(stack.cur_level + 2).to_string(), &shown]);
        }
        Ok(())
    }

    /// `StatePrinter.printInvariantViolationStateTraceState` over `new TLCStateInfo(state,
    /// ordinal)`, whose info is empty.
    fn print_invariant_line(&self, ev: &mut tlars_tool::Ev<'_>, state: &State, prev: Option<&State>, number: usize) -> Result<(), Thrown> {
        let prev = prev.filter(|_| self.tool.globals().difftrace);
        let shown = ev.print_state(state, prev)?;
        let fp = ev.fingerprint(state)?.raw() as i64;
        ev.record_trace_state(&tlars_tool::PartialState::from_state(state), number as i32)?;
        self.out.state(Ec::TLC_STATE_PRINT2, &[&number.to_string(), "", &shown, &fp.to_string()]);
        Ok(())
    }

    /// `reportSuccess(size, checkFPs(), numOfGenStates)` (`AbstractChecker.java:216-235`).
    fn report_success(&self) {
        let (distinct, distance) = {
            let fpset = self.fpset.lock();
            (fpset.size(), fpset.check_fps())
        };
        let generated = self.generated.load(Relaxed);
        if distinct == 0 && generated == 0 {
            self.out.message(Ec::TLC_SUCCESS, &["val = 0.0", "val = 0.0"]);
            return;
        }
        if distance <= 0 {
            todo!("M5: a non-positive distance from MemFPIntSet.checkFPs, which only Math.abs(Long.MIN_VALUE) gives");
        }
        let optimistic = crate::bfs::probability_to_string(crate::bfs::optimistic_probability(distinct, generated), 2);
        let actual = crate::bfs::probability_to_string(tlars_java::reciprocal_two_digits(distance), 2);
        self.out.message(Ec::TLC_SUCCESS, &[&format!("val = {optimistic}"), &format!("val = {actual}")]);
    }

    /// `reportCoverage(workers)` (`AbstractChecker.java:197-204`).
    fn report_coverage(&self) {
        if self.tool.has_coverage() && !self.tool.actions().is_empty() {
            let overhead = self.clock.now_millis() - self.start_millis > 5 * 60 * 1000;
            self.tool.report_coverage(self.out, overhead);
        }
    }

    /// `printSummary` (`:744-761`).
    fn print_summary(&self) {
        *self.summarized.lock() = true;
        self.report_coverage();
        let generated = self.generated.load(Relaxed).to_string();
        let distinct = self.fpset.lock().size().to_string();
        if self.tool.globals().tool_mode {
            self.out.message(Ec::TLC_PROGRESS_STATS_DFID, &[&generated, &distinct]);
        }
        self.out.message(Ec::TLC_STATS_DFID, &[&generated, &distinct]);
    }
}

impl crate::threads::SearchEnd for DfidChecker<'_> {
    fn end(&self) {
        self.set_done();
    }
}

/// `e.getMessage()` of what `doInit` threw. A `StackOverflowError` has none, and TLC passes
/// the null on as a parameter.
fn init_message(e: &EvalError) -> String {
    if matches!(e.kind, EvalErrorKind::StackOverflow) {
        todo!("M5: a StackOverflowError while -dfid computes the initial states, whose null message TLC prints as a parameter");
    }
    e.message.clone()
}

/// What the worker of one iteration leaves for `modelCheckImpl`.
struct Outcome {
    /// `isTerminated()`: an error stopped it.
    terminated: bool,
    /// `hasMoreLevel()`: some successor was a leaf of this iteration.
    more_level: bool,
}

/// `DFIDWorker` (`DFIDWorker.java`).
struct Worker<'c, 'a> {
    mc: &'c DfidChecker<'a>,
    locals: WorkerLocals,
    /// `stateStack` and `fpStack`. An entry outlives the search that wrote it, which shows
    /// in the trace of an error found below a later initial state.
    states: Vec<Option<State>>,
    fps: Vec<i64>,
    /// `succStateStack` and `succFPStack`.
    succs: Vec<Vec<(State, i64)>>,
    /// `theInitStates`/`theInitFPs`, of which the first `initLen` are not done.
    init: Vec<(State, i64)>,
    to_level: usize,
    cur_level: usize,
    stop_code: i32,
    more_level: bool,
}

impl<'c, 'a> Worker<'c, 'a> {
    fn new(mc: &'c DfidChecker<'a>, to_level: i32) -> Self {
        let to_level = to_level as usize;
        Worker {
            mc,
            // A new `IdThread` per iteration, so its `RandomElement` stream starts over.
            locals: WorkerLocals::with_plain_random(0, mc.seed),
            states: vec![None; to_level],
            fps: vec![0; to_level],
            succs: vec![Vec::new(); to_level],
            init: mc.init_states.clone(),
            to_level,
            cur_level: 0,
            stop_code: 0,
            more_level: false,
        }
    }

    /// `getInit()`: an initial state not completed in this iteration, dropping the others.
    fn get_init(&mut self) -> Option<usize> {
        while !self.init.is_empty() {
            let index = 0;
            let status = self.mc.fpset.lock().get_status(self.init[index].1);
            if !self.mc.fpset.lock().is_completed(status) {
                return Some(index);
            }
            self.init.swap_remove(index);
        }
        None
    }

    /// `getNext(curState, cfp)`: a successor of the state at `curLevel - 1` that is not
    /// completed and was found at a deeper iteration than `curLevel`.
    fn get_next(&mut self) -> Option<usize> {
        let succs = &mut self.succs[self.cur_level - 1];
        while !succs.is_empty() {
            let index = 0;
            let fpset = self.mc.fpset.lock();
            let status = fpset.get_status(succs[index].1);
            if !fpset.is_completed(status) && (self.cur_level as i64) < i64::from(fpintset::get_level(status)) {
                return Some(index);
            }
            drop(fpset);
            succs.swap_remove(index);
        }
        None
    }

    /// `run()`: a depth-first search from each initial state in turn, until none is left or
    /// an error stops the worker.
    fn run(&mut self) {
        let mut cur: Option<State> = None;
        if let Err(thrown) = self.search(&mut cur) {
            // `catch (Throwable e)`: `doNext` has recorded the error already, so this prints
            // only under `-continue`.
            self.stop_code = 2;
            if let Some(cur) = &cur
                && self.mc.set_err_state(cur, true, Ec::GENERAL)
                && let Thrown::Eval(e) = &thrown
            {
                let body = tlars_msg::unexpected_exception(java_class(e), &e.message);
                self.mc.out.error(Ec::GENERAL, &[&body]);
            }
        }
        self.mc.set_done();
    }

    fn search(&mut self, cur: &mut Option<State>) -> Result<(), Thrown> {
        while self.stop_code == 0 {
            let Some(index) = self.get_init() else {
                self.stop_code = 1;
                return Ok(());
            };
            let (state, fp) = self.init[index].clone();
            *cur = Some(state.clone());
            self.states[0] = Some(state.clone());
            self.fps[0] = fp;
            self.succs[0].clear();
            let mut is_leaf = self.to_level < 2;
            let no_leaf = self.do_next(&state, fp, is_leaf, 0)?;
            self.more_level = self.more_level || !no_leaf;
            self.cur_level = 1;
            let mut cfp = fp;
            while !is_leaf {
                match self.get_next() {
                    None => {
                        // Nothing more to explore below the current state: back up.
                        self.mc.fpset.lock().set_leveled(cfp);
                        if self.cur_level == 1 {
                            break;
                        }
                        self.cur_level -= 1;
                        *cur = self.states[self.cur_level - 1].clone();
                        cfp = self.fps[self.cur_level - 1];
                    }
                    Some(index) => {
                        let cur_state;
                        (cur_state, cfp) = self.succs[self.cur_level - 1][index].clone();
                        *cur = Some(cur_state.clone());
                        self.states[self.cur_level] = Some(cur_state.clone());
                        self.fps[self.cur_level] = cfp;
                        self.succs[self.cur_level].clear();
                        is_leaf = self.cur_level + 1 >= self.to_level;
                        let no_leaf = self.do_next(&cur_state, cfp, is_leaf, self.cur_level)?;
                        self.more_level = self.more_level || !no_leaf;
                        self.cur_level += 1;
                    }
                }
            }
        }
        Ok(())
    }

    /// `tlc.doNext(curState, cfp, isLeaf, succStateStack[level], succFPStack[level])`.
    fn do_next(&mut self, cur: &State, cfp: i64, is_leaf: bool, level: usize) -> Result<bool, Thrown> {
        // The state at stack index `level` is at TLC level `level + 1`.
        self.mc.expanding_level.store(level as u32 + 1, Relaxed);
        let mut succs = std::mem::take(&mut self.succs[level]);
        let mut stop = None;
        let result = {
            let stack = Stack { states: &self.states, cur_level: self.cur_level };
            let mut ev = self.mc.tool.ev(&mut self.locals, self.mc.out);
            self.mc.do_next(&mut ev, Some(&stack), &mut stop, cur, cfp, is_leaf, &mut succs)
        };
        self.succs[level] = succs;
        if let Some(code) = stop {
            self.stop_code = code;
        }
        result
    }
}

/// `getInitStates()` into a `StateVec`.
struct CollectInit<'v> {
    states: &'v mut Vec<PartialState>,
}

impl tlars_tool::InitSink for CollectInit<'_> {
    fn add_init(&mut self, ev: &mut tlars_tool::Ev<'_>, s: &PartialState) -> Flow {
        state_vec_room(ev, self.states.len())?;
        self.states.push(s.copy());
        Ok(())
    }
}

/// `getNextStates(action, state)` into a `StateVec`, complete or not.
struct CollectNext<'v> {
    states: &'v mut Vec<PartialState>,
}

impl tlars_tool::NextSink for CollectNext<'_> {
    fn add_next(&mut self, ev: &mut tlars_tool::Ev<'_>, _s0: &State, _action: tlars_tool::ActionId, s1: &PartialState) -> Flow {
        state_vec_room(ev, self.states.len())?;
        self.states.push(s1.copy());
        Ok(())
    }
}

/// `StateVec.addElement` on a vector of `len` states. It starts empty and grows to at most
/// `TLCGlobals.setBound` (`-maxSetSize`) entries, so adding one more fails with
/// `Assert.fail(TLC_TOO_MNY_POSSIBLE_STATES)`.
fn state_vec_room(ev: &mut tlars_tool::Ev<'_>, len: usize) -> Flow {
    if len as i64 >= i64::from(ev.tool().globals().max_set_size) {
        let message = ev.out().text(Ec::TLC_TOO_MNY_POSSIBLE_STATES, &[]);
        return Err(Halt::Eval(EvalError::runtime(Ec::TLC_TOO_MNY_POSSIBLE_STATES, message)));
    }
    Ok(())
}
