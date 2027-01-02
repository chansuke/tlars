//! `Simulator` + `SimulationWorker`: random behaviours up to `-depth`, chosen with a
//! `RandomGenerator` per worker seeded from `-seed` and `-aril`, `-simulate num=N`.
//!
//! TLC's workers hand their results to the main thread through a queue, and the main thread
//! prints them while the workers go on. A worker on a small spec is done long before the
//! main thread has printed its first behaviour, which is what the recordings show: the
//! summary under the first violation already counts every behaviour of `num=N`. tlars runs
//! the workers to their end first and then lets the main thread work through their results
//! in order. A worker with no `num` and no `-continue` stops at its first violation, where
//! TLC's main thread would interrupt it.

mod action_graph;
mod rl;

use crate::cli::{SimSched, SimStats, SimulateArgs};
use crate::liveness::{self, Lasso1};
use crate::session::Session;
use rl::{Learner, Scheduler};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU64};
use tlars_java::RandomGenerator;
use tlars_msg::{Ec, Report};
use tlars_tool::{
    ActionId, Ev, EvalError, EvalErrorKind, EvalResult, Flow, Halt, LiveSpec, PartialState, State, StateRef, StepAction, Tool, Value,
    WorkerLocals,
};

/// `TLC.process`'s `RunMode.SIMULATE` branch after the tool exists: `new Simulator(..)`, then
/// `simulate()`.
pub(crate) fn simulate(tool: &Tool, session: &Session<'_>, args: &SimulateArgs) -> Ec {
    let mut simulator = Simulator::new(tool, session, args);
    simulator.simulate()
}

/// The counters the workers share, which `TLCGet` reads live.
struct Counters {
    /// `numOfGenStates`.
    generated: AtomicU64,
    /// `numOfGenTraces`.
    traces: AtomicU64,
    /// `welfordM2AndMean`: the mean in the low 32 bits, the sum of squares above them.
    welford: AtomicU64,
    /// `SimulationWorker.stopped` for every worker.
    stopped: AtomicBool,
    /// `workers.get(0).statistics.globalTraceCnt`.
    first_worker_trace: AtomicU64,
    start_millis: i64,
    clock: crate::Clock,
    /// `statistics.actionStats` of every worker, summed as `getActionFlowGraphSnapshot`
    /// sums them: row-major over `getSpecActions()`, and empty without `stats=`.
    action_stats: Vec<AtomicU64>,
}

impl tlars_tool::Simulator for Counters {
    fn generated(&self) -> u64 {
        self.generated.load(Relaxed)
    }
    fn traces(&self) -> u64 {
        self.traces.load(Relaxed)
    }
    fn level_mean_and_m2(&self) -> (u64, u64) {
        let packed = self.welford.load(Relaxed);
        (packed & 0xFFFF_FFFF, packed >> 32)
    }
    fn duration_secs(&self) -> i64 {
        (self.clock.now_millis() - self.start_millis) / 1000
    }
    fn first_worker_trace_id(&self) -> u64 {
        self.first_worker_trace.load(Relaxed)
    }
    fn stop(&self) {
        self.stopped.store(true, Relaxed);
    }
}

impl Counters {
    /// `collectPostTrace(s)`: Welford's running mean and sum of squares over the behaviour
    /// lengths, in TLC's packing (an `int` mean, the sum shifted into the high half).
    fn collect_post_trace(&self, level: u32, max_depth: u32) {
        let length = i64::from(level.min(max_depth));
        let _ = self.welford.try_update(Relaxed, Relaxed, |acc| {
            let mut mean = (acc & 0xFFFF_FFFF) as u32 as i32;
            let mut m2 = (acc >> 32) as i64;
            let delta = length - i64::from(mean);
            let traces = (self.traces.load(Relaxed) as i64).max(1);
            mean = (i64::from(mean) + delta / traces) as i32;
            m2 = m2.wrapping_add(delta.wrapping_mul(length - i64::from(mean)));
            Some(((m2 << 32) as u64) | (mean as u32 as u64))
        });
    }
}

/// `SimulationWorkerError`: the code and parameters of the message, the behaviour that
/// led to it, and the exception, when the worker stopped on one.
struct WorkerError {
    ec: Ec,
    params: Vec<String>,
    trace: Vec<Step>,
    exception: Option<EvalError>,
    /// The `LiveCounterExampleException` of a liveness violation.
    live: Option<LiveViolation>,
}

/// A liveness violation `LiveCheck1` found in a behaviour, before and after it is printed.
enum LiveViolation {
    /// The behaviour as `getTrace` relinked it, and the lasso found in it.
    Found(Vec<State>, Lasso1),
    /// The counterexample the exception carries, which only a postcondition reads.
    Printed(Option<Value>),
}

/// One state of a behaviour as `getTrace` returns it. The last one can be the successor
/// the next-state relation left incomplete.
struct Step {
    state: PartialState,
    action: Option<StepAction>,
}

enum WorkerResult {
    /// `SimulationWorkerResult.OK(id)`: the worker is done.
    Done,
    Error(WorkerError),
}

struct Simulator<'s> {
    tool: &'s Tool,
    out: &'s dyn Report,
    /// `-Xss` of the worker threads.
    worker_stack_bytes: usize,
    /// What `unsupported` refuses.
    missing: Option<&'static str>,
    check_deadlock: bool,
    /// `traceDepth`, `Integer.MAX_VALUE` for `-depth -1`.
    depth: u32,
    /// `traceNum`; `None` is `Long.MAX_VALUE`.
    num: Option<u64>,
    seed: i64,
    /// `this.aril`, which `simulate()` sets to the generator's count once the initial states
    /// are done.
    aril: i64,
    rng: RandomGenerator,
    worker_seeds: Vec<i64>,
    counters: Arc<Counters>,
    /// The solutions of `Liveness.processLiveness` that every `LiveCheck1` checks; `None`
    /// is `NoOpLiveCheck`, when the spec has no temporal property.
    live: Option<LiveSpec>,
    /// `traceActions` (`stats=`), with the file the action flow graph goes to.
    stats: Option<(SimStats, PathBuf)>,
    /// `traceFile` (`file=`): the prefix of each behaviour's trace module.
    trace_file: Option<String>,
    /// `getSpecActions().size()`.
    spec_action_count: usize,
    /// Which worker class the constructor makes.
    scheduler: Scheduler,
    rl_params: rl::Params,
}

/// `Integer.MAX_VALUE`, which `-depth -1` stands for.
const UNBOUNDED_DEPTH: u32 = i32::MAX as u32;

impl<'s> Simulator<'s> {
    /// The constructor (`Simulator.java:96-170`): the workers' seeds come from the run's
    /// generator in worker order, and `createConfig()` runs last.
    fn new(tool: &'s Tool, session: &'s Session<'_>, args: &SimulateArgs) -> Self {
        let options = &session.options;
        // `rng.setSeed(seed, aril)` for a given seed; a seed TLC drew itself is set without
        // the aril (`TLC.java:1363-1370`).
        let mut rng = match options.seed {
            Some(seed) => RandomGenerator::with_aril(seed, options.aril),
            None => RandomGenerator::new(session.seed),
        };
        let workers = options.workers.max(1);
        let worker_seeds = (0..workers).map(|_| rng.next_long()).collect();
        let depth = if options.depth == -1 { UNBOUNDED_DEPTH } else { options.depth.max(0) as u32 };
        let num = args.num.map(|n| n.max(0) as u64);
        // `Boolean.getBoolean(Simulator.class.getName() + ".rl")`, which `sched=rl` sets.
        let sched_property = |name: &str, arg: SimSched| {
            args.sched_flags.contains(&arg)
                || session.property(&format!("tlc2.tool.Simulator.{name}")).is_some_and(|v| v.eq_ignore_ascii_case("true"))
        };
        let scheduler = if sched_property("rl", SimSched::Rl) {
            Scheduler::Rl
        } else if sched_property("rlaction", SimSched::RlAction) {
            Scheduler::RlAction
        } else {
            Scheduler::Random
        };
        let rl_params = rl_params(session);
        let spec_action_count = tool.init_predicate_count() + tool.actions().len();
        let stats_cells = if args.stats.is_some() { spec_action_count * spec_action_count } else { 0 };
        let counters = Arc::new(Counters {
            action_stats: (0..stats_cells).map(|_| AtomicU64::new(0)).collect(),
            generated: AtomicU64::new(0),
            traces: AtomicU64::new(0),
            welford: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            first_worker_trace: AtomicU64::new(0),
            start_millis: session.start_millis,
            clock: session.env.clock,
        });
        let config = tlars_tool::SimulatorConfig {
            generate: args.generate,
            depth: if depth == UNBOUNDED_DEPTH { -1 } else { depth as i32 },
            // `(int) (numWorkers * traceNum)`: `Long.MAX_VALUE` narrows to -1.
            traces: (workers as i64).wrapping_mul(num.map_or(i64::MAX, |n| n as i64)) as i32,
            deadlock: tool.globals().check_deadlock,
            seed: session.seed,
            aril: 0,
            workers: workers as i32,
            sched: scheduler.name(),
        };
        // `TLCGlobals.simulator = simulator` follows the constructor (`TLC.java:1384`).
        tool.attach_simulator(counters.clone(), &config);
        // `getRootName()`: the last name of the main file's path, without `.tla`.
        let root_name = session.options.spec.rsplit('/').next().unwrap_or_default();
        let stats = args.stats.map(|s| (s, tool.globals().cwd.join(format!("{root_name}_actions.dot"))));
        let missing = if scheduler != Scheduler::Random && session.property_is_true("tlc2.tool.Simulator.rl.enabledOnly") {
            Some("-Dtlc2.tool.Simulator.rl.enabledOnly=true, which filters the actions by evaluating each (M5)")
        } else if scheduler != Scheduler::Random && rl_params.is_err() {
            Some("an RL parameter property that Double.valueOf rejects, which fails RLSimulationWorker's class initialisation (M5)")
        } else if workers > 1 {
            Some("simulation with more than one worker (M6)")
        } else {
            None
        };
        Simulator {
            tool,
            out: &session.reporter,
            worker_stack_bytes: session.env.worker_stack_bytes,
            missing,
            check_deadlock: tool.globals().check_deadlock,
            depth,
            num,
            seed: session.seed,
            aril: 0,
            rng,
            worker_seeds,
            counters,
            live: None,
            stats,
            trace_file: args.file.clone(),
            spec_action_count,
            scheduler,
            rl_params: rl_params.unwrap_or(rl::Params { alpha: 0.0, gamma: 0.0, reward: 0.0 }),
        }
    }

    /// `Simulator.simulate()` (`Simulator.java:200-296`).
    fn simulate(&mut self) -> Ec {
        // The constructor makes a `LiveCheck1` per worker when the spec has a temporal
        // property, and the first one's `processLiveness` reports 2212.
        if self.tool.has_liveness() {
            let mut locals = WorkerLocals::with_plain_random(0, self.seed);
            match self.tool.ev(&mut locals, self.out).live_spec() {
                Err(e) => return crate::bfs::print_process_failure(self.out, &e),
                Ok(spec) => self.live = Some(spec.unwrap_or(LiveSpec { solutions: Box::new([]) })),
            }
        }
        if let Some(e) = self.unsupported() {
            return self.out.error(Ec::GENERAL, &[&e.message]);
        }
        let mut locals = self.tool.main_thread_locals();
        let res = self.tool.ev(&mut locals, self.out).check_assumptions();
        if res != Ec::NO_ERROR {
            return res;
        }
        let init_states = match self.init_states(&mut locals) {
            Ok(states) => states,
            Err(ec) => return ec,
        };
        self.aril = self.rng.aril();
        let result = self.run_workers(&init_states);
        let mut error_code = match &result {
            Some(error) => error.ec,
            None => Ec::NO_ERROR,
        };
        let pc_error_code = match self.postconditions(&mut locals, result.as_ref()) {
            Ok(ec) => ec,
            Err(ec) => return ec,
        };
        if pc_error_code.exit_status() as i32 > error_code.exit_status() as i32 {
            error_code = pc_error_code;
        }
        self.last_progress_round();
        if error_code == Ec::NO_ERROR {
            self.print_summary();
        }
        error_code
    }

    /// Features of the simulator that tlars does not reproduce yet.
    fn unsupported(&self) -> Option<EvalError> {
        self.missing.map(|m| EvalError::unimplemented(m.to_string()))
    }

    /// The initial states (`Simulator.java:206-262`): all of them first, then the invariants
    /// over each, then the constraints. Implied initial predicates are not checked.
    fn init_states(&mut self, locals: &mut WorkerLocals) -> Result<Vec<State>, Ec> {
        let mut collected = Vec::new();
        let generated = {
            let mut ev = self.tool.ev(locals, self.out);
            let mut sink = CollectInit { states: &mut collected };
            ev.init_states(&mut sink)
        };
        if let Err(halt) = generated {
            let e = match halt {
                Halt::Eval(e) => e,
                Halt::Stop => unreachable!("the init collector never stops"),
            };
            // `curState` is still null: generation failed before the loop below.
            self.report_exception_general(&e);
            self.print_summary();
            return Err(Ec::GENERAL);
        }
        self.counters.generated.fetch_add(collected.len() as u64, Relaxed);
        self.out.message(Ec::TLC_COMPUTING_INIT_PROGRESS, &[&collected.len().to_string()]);
        let last_init = self.tool.init_predicate_count().saturating_sub(1);
        let mut kept = Vec::new();
        for partial in &collected {
            let mut ev = self.tool.ev(locals, self.out);
            let Some(mut state) = ev.complete(partial) else {
                let shown = ev.print_partial_state(partial);
                return Err(self.out.error(Ec::TLC_STATE_NOT_COMPLETELY_SPECIFIED_INITIAL, &[&shown]));
            };
            state.set_ext(StepAction::Init(last_init), None);
            match self.check_initial(&mut ev, &state) {
                Ok(None) => {}
                Ok(Some(ec)) => return Err(ec),
                Err(e) => {
                    // `TLC_INITIAL_STATE` with the state the loop was on.
                    let shown = ev.print_state(&state, None).unwrap_or_default();
                    let message = e.message.clone();
                    self.out.error(Ec::TLC_INITIAL_STATE, &[&message, &shown]);
                    self.print_summary();
                    return Err(Ec::TLC_INITIAL_STATE);
                }
            }
            let mut ev = self.tool.ev(locals, self.out);
            match ev.is_in_model(&state) {
                Ok(true) => kept.push(state),
                Ok(false) => {}
                Err(e) => {
                    let shown = ev.print_state(&state, None).unwrap_or_default();
                    self.out.error(Ec::TLC_INITIAL_STATE, &[&e.message, &shown]);
                    self.print_summary();
                    return Err(Ec::TLC_INITIAL_STATE);
                }
            }
        }
        if collected.is_empty() {
            return Err(self.out.error(Ec::TLC_NO_STATES_SATISFYING_INIT, &[]));
        }
        if kept.is_empty() {
            return Err(self.out.error(Ec::TLC_NO_STATES_SATISFYING_INIT_AND_CONSTRAINT, &[]));
        }
        // `printMessage(TLC_INIT_GENERATED1, size, "")`: the plural is always empty.
        self.out.message(Ec::TLC_INIT_GENERATED1, &[&kept.len().to_string(), ""]);
        Ok(kept)
    }

    /// The invariants over one initial state. A violation prints the state through the
    /// ALIAS and runs the postconditions over it alone.
    fn check_initial(&self, ev: &mut Ev<'_>, state: &State) -> Result<Option<Ec>, EvalError> {
        for id in self.tool.invariants() {
            if !ev.check_invariant(id, state)? {
                let name = self.tool.invariant_name(id).to_string();
                let shown = ev.print_initial_violation(state)?;
                let ec = self.out.error(Ec::TLC_INVARIANT_VIOLATED_INITIAL, &[&name, &shown]);
                let counter_example = crate::bfs::init_counter_example(ev, state)?;
                self.check_postconditions(ev, true, Some(counter_example))?;
                return Ok(Some(ec));
            }
        }
        Ok(None)
    }

    /// Starts the workers, waits for them, and works through their results as
    /// `simulate(initStates)` does (`Simulator.java:298-363`). The result is the last one
    /// taken: an error that ended the loop, or `None` for a worker that finished.
    fn run_workers(&self, init_states: &[State]) -> Option<WorkerError> {
        let stack = self.worker_stack_bytes;
        let mut results: Vec<WorkerResult> = Vec::new();
        std::thread::scope(|scope| {
            let handles: Vec<_> = self
                .worker_seeds
                .iter()
                .enumerate()
                .map(|(id, &seed)| {
                    std::thread::Builder::new()
                        .name(format!("TLCSimulationWorker-{id}"))
                        .stack_size(stack)
                        .spawn_scoped(scope, move || Worker::new(self, id as u16, seed).run(init_states))
                        .expect("spawn TLC simulation worker")
                })
                .collect();
            for handle in handles {
                results.extend(handle.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
            }
        });
        let mut last = None;
        for result in results {
            let WorkerResult::Error(mut error) = result else {
                // `runningWorkers.remove(id)`; with one worker the loop ends here.
                last = None;
                break;
            };
            if let Some(LiveViolation::Found(states, lasso)) = error.live.take() {
                // TLC's worker prints the counterexample before it throws; here it is printed
                // as the result is taken, and the `LiveException` branch adds the summary.
                let mut locals = WorkerLocals::with_plain_random(0, self.seed);
                let printed = liveness::print_lasso(&mut self.tool.ev(&mut locals, self.out), &states, &lasso);
                match printed {
                    Ok(counter_example) => {
                        self.print_summary();
                        error.live = Some(LiveViolation::Printed(counter_example));
                    }
                    Err(e) => {
                        error.ec = self.report_exception(&e, &error.trace);
                        error.exception = Some(e);
                    }
                }
                last = Some(error);
                break;
            }
            if let Some(e) = error.exception.take() {
                error.ec = self.report_exception(&e, &error.trace);
                error.exception = Some(e);
                last = Some(error);
                break;
            }
            self.print_error_behaviour(&error);
            let stop = is_non_continuable(error.ec) || !self.tool.globals().continue_after_violation;
            if stop {
                last = Some(error);
                break;
            }
            // `if (error.errorCode == EC.NO_ERROR) error.errorCode = EC.GENERAL`, which only
            // a code of 0 reaches.
            last = Some(error);
        }
        last
    }

    /// The `error.exception != null` branch: a `TLCRuntimeException` prints itself and the
    /// behaviour, anything else is `EC.GENERAL` with the behaviour and the summary.
    fn report_exception(&self, e: &EvalError, trace: &[Step]) -> Ec {
        let mut locals = WorkerLocals::with_plain_random(0, self.seed);
        match e.kind {
            EvalErrorKind::Runtime => {
                let ec = crate::bfs::print_process_failure(self.out, e);
                self.print_behaviour(&mut locals, trace);
                ec
            }
            EvalErrorKind::Unimplemented => self.out.error(Ec::GENERAL, &[&e.message]),
            _ => {
                let body = tlars_msg::unexpected_exception(crate::bfs::java_class(e), &e.message);
                self.out.error(Ec::GENERAL, &[&body]);
                self.print_behaviour(&mut locals, trace);
                self.print_summary();
                Ec::GENERAL
            }
        }
    }

    /// `MP.printError(EC.GENERAL, e)` for an exception from the initial predicate.
    fn report_exception_general(&self, e: &EvalError) {
        match e.kind {
            EvalErrorKind::Unimplemented => {
                self.out.error(Ec::GENERAL, &[&e.message]);
            }
            _ => {
                let body = tlars_msg::unexpected_exception(crate::bfs::java_class(e), &e.message);
                self.out.error(Ec::GENERAL, &[&body]);
            }
        }
    }

    /// `printBehavior(SimulationWorkerError)`: the message, the behaviour, the summary.
    fn print_error_behaviour(&self, error: &WorkerError) {
        let params: Vec<&str> = error.params.iter().map(String::as_str).collect();
        self.out.error(error.ec, &params);
        let mut locals = WorkerLocals::with_plain_random(0, self.seed);
        self.print_behaviour(&mut locals, &error.trace);
        self.print_summary();
    }

    /// `printBehavior(StateVec)` (`Simulator.java:400-455`): without `-depth` only the last
    /// state, otherwise the behaviour, each state through the ALIAS with its successor.
    fn print_behaviour(&self, locals: &mut WorkerLocals, trace: &[Step]) {
        let mut ev = self.tool.ev(locals, self.out);
        if let Err(e) = self.print_behaviour_with(&mut ev, trace) {
            let body = tlars_msg::unexpected_exception(crate::bfs::java_class(&e), &e.message);
            self.out.error(Ec::GENERAL, &[&body]);
        }
    }

    fn print_behaviour_with(&self, ev: &mut Ev<'_>, trace: &[Step]) -> Result<(), EvalError> {
        if self.depth == UNBOUNDED_DEPTH {
            self.out.message(Ec::TLC_ERROR_STATE, &[]);
            let Some(last) = trace.last() else { return Ok(()) };
            let shown = match ev.complete(&last.state) {
                Some(state) => ev.print_state(&state, None)?,
                None => ev.print_partial_state(&last.state),
            };
            self.out.state(Ec::TLC_STATE_PRINT1, &["", &shown]);
            return Ok(());
        }
        self.out.error(Ec::TLC_BEHAVIOR_UP_TO_THIS_POINT, &[]);
        let difftrace = self.tool.globals().difftrace;
        let mut last_fp: Option<tlars_tool::Fp> = None;
        let mut last_printed: Option<tlars_tool::Aliased> = None;
        let mut omitted = 0;
        for (i, step) in trace.iter().enumerate() {
            let successor = &trace[(i + 1).min(trace.len() - 1)].state;
            let fp = match ev.complete(&step.state) {
                Some(state) => Some(ev.fingerprint(&state)?),
                None => None,
            };
            if i > 0 && difftrace && fp.is_some() && fp == last_fp {
                omitted += 1;
                last_fp = fp;
                continue;
            }
            let aliased = ev.eval_alias(StateRef::Partial(&step.state), StateRef::Partial(successor), None)?;
            let prev = if i > 0 && difftrace { last_printed.as_ref() } else { None };
            let shown = ev.print_aliased(&aliased, prev)?;
            let printed_fp = match ev.aliased_fingerprint(&aliased)? {
                Some(fp) => fp.raw() as i64,
                None => -1,
            };
            let label = match step.action {
                Some(action) => ev.step_label(action, i == 0),
                None => "<Initial predicate>".to_string(),
            };
            let number = (i + 1).to_string();
            ev.record_trace_state(&step.state, i as i32 + 1)?;
            self.out.state(Ec::TLC_STATE_PRINT2, &[&number, &label, &shown, &printed_fp.to_string()]);
            last_printed = Some(aliased);
            last_fp = fp;
        }
        if omitted > 0 {
            let text = format!(
                "difftrace requested: Shortened behavior by omitting finite stuttering ({omitted} states), which is an artifact of simulation mode.\n"
            );
            self.out.message(Ec::GENERAL, &[&text]);
        }
        Ok(())
    }

    /// `checkPostConditionWithCounterExample` over the behaviour of the error that ended
    /// the run, or `checkPostCondition()` when there is none. Neither is inside a `try` of
    /// `simulate()`, so an exception from either ends the run in `TLC.process`, without the
    /// last progress report: that is `Err`.
    fn postconditions(&self, locals: &mut WorkerLocals, result: Option<&WorkerError>) -> Result<Ec, Ec> {
        let mut ev = self.tool.ev(locals, self.out);
        let checked = match result.filter(|e| !e.trace.is_empty()) {
            Some(WorkerError { live: Some(LiveViolation::Printed(counter_example)), .. }) => {
                self.check_postconditions(&mut ev, true, counter_example.clone())
            }
            None => self.check_postconditions(&mut ev, false, None),
            Some(error) => counter_example(&mut ev, &error.trace).and_then(|v| self.check_postconditions(&mut ev, true, v)),
        };
        checked.map_err(|e| crate::bfs::print_process_failure(self.out, &e))
    }

    /// `checkPostConditionWithContext`: the code it printed, or the exception one of its
    /// lookups raised.
    fn check_postconditions(&self, ev: &mut Ev<'_>, with_trace: bool, counter_example: Option<tlars_tool::Value>) -> Result<Ec, EvalError> {
        if let Some(e) = ev.postcondition_exception(with_trace) {
            return Err(e);
        }
        if let Some(e) = ev.postcondition_unimplemented(with_trace) {
            return Err(e);
        }
        match ev.check_postconditions(counter_example) {
            Ok(()) => Ok(Ec::NO_ERROR),
            Err((ec, params)) => {
                let params: Vec<&str> = params.iter().map(String::as_str).collect();
                Ok(self.out.error(ec, &params))
            }
        }
    }

    /// `TLC_PROGRESS_SIMU` as the progress thread prints it.
    fn print_progress(&self) {
        let traces = self.counters.traces.load(Relaxed);
        let (mean, m2) = tlars_tool::Simulator::level_mean_and_m2(&*self.counters);
        let variance = java_round(m2 as f64 / (traces as f64 + 1.0));
        let sd = java_round((m2 as f64 / (traces as f64 + 1.0)).sqrt());
        self.out.message(
            Ec::TLC_PROGRESS_SIMU,
            &[
                &self.counters.generated.load(Relaxed).to_string(),
                &traces.to_string(),
                &mean.to_string(),
                &variance.to_string(),
                &sd.to_string(),
            ],
        );
    }

    /// `ProgressReport.run()`'s last round, once the thread has been told to stop
    /// (`Simulator.java:668-707`): the report, the action flow graph and `_PERIODIC`, whose
    /// exception kills the thread. `FALSE` reports the failed assumption; the result TLC
    /// queues with it comes after the main thread stopped reading.
    fn last_progress_round(&self) {
        self.print_progress();
        // `count = coverageInterval / progressInterval` before the first round, and the
        // coverage is reported once it is down to 1, so with a run shorter than a progress
        // interval only `-coverage 0` and `-coverage 1` report here.
        if self.tool.globals().coverage.is_some_and(|minutes| minutes <= 1) {
            self.report_coverage();
        }
        if self.write_action_flow_graph().is_err() {
            self.out.tlc_bug(Ec::TLC_REPORTER_DIED, &[]);
            return;
        }
        let mut locals = WorkerLocals::with_plain_random(0, self.seed);
        match self.tool.ev(&mut locals, self.out).periodic_is_false() {
            Ok(Some(text)) => {
                self.out.error(Ec::TLC_ASSUMPTION_FALSE, &[&text]);
            }
            Ok(None) => {}
            Err(e) if matches!(e.kind, EvalErrorKind::Unimplemented) => {
                self.out.error(Ec::GENERAL, &[&e.message]);
            }
            Err(_) => self.out.tlc_bug(Ec::TLC_REPORTER_DIED, &[]),
        }
    }

    /// `reportCoverage()` (`Simulator.java:650-654`).
    fn report_coverage(&self) {
        if self.tool.has_coverage() {
            let overhead = self.counters.clock.now_millis() - self.counters.start_millis > 5 * 60 * 1000;
            self.tool.report_coverage(self.out, overhead);
        }
    }

    /// `printSummary()` (`Simulator.java:621-643`).
    fn print_summary(&self) {
        self.report_coverage();
        if self.write_action_flow_graph().is_err() {
            self.out.tlc_bug(Ec::TLC_REPORTER_DIED, &[]);
        }
        let generated = self.counters.generated.load(Relaxed).to_string();
        if self.tool.globals().tool_mode {
            self.out.message(Ec::TLC_PROGRESS_SIMU, &[&generated, &self.counters.traces.load(Relaxed).to_string()]);
        }
        self.out.message(Ec::TLC_STATS_SIMU, &[&generated, &self.seed.to_string(), &self.aril.to_string()]);
    }
}

impl Simulator<'_> {
    /// `writeActionFlowGraph()`; `Err` is the `IOException` its callers report as a dead
    /// progress thread. `new FileOutputStream` failing prints its own line first
    /// (`FileUtil.newBFOS`).
    fn write_action_flow_graph(&self) -> Result<(), ()> {
        let Some((stats, path)) = &self.stats else { return Ok(()) };
        let mut locals = WorkerLocals::with_plain_random(0, self.seed);
        let actions = match self.tool.ev(&mut locals, self.out).spec_actions() {
            Ok(actions) => actions,
            Err(e) => todo!("M5: {}", e.message),
        };
        let counts: Vec<u64> = self.counters.action_stats.iter().map(|c| c.load(Relaxed)).collect();
        let text = action_graph::render(*stats, &actions, &counts);
        if action_graph::write(path, &text).is_err() {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            self.out.raw(&format!("Error: Unable to write to file {name}\n"));
            return Err(());
        }
        Ok(())
    }
}

/// `RLSimulationWorker`'s `ALPHA`, `GAMMA` and `REWARD`: `Double.valueOf` of a system
/// property, or of the default text.
fn rl_params(session: &Session<'_>) -> Result<rl::Params, tlars_java::NumberFormatError> {
    let read = |name: &str, default: &str| {
        tlars_java::parse_double(session.property(&format!("tlc2.tool.Simulator.rl.{name}")).unwrap_or(default))
    };
    Ok(rl::Params { alpha: read("alpha", ".3d")?, gamma: read("gamma", ".7d")?, reward: read("reward", "-10d")? })
}

/// `isNonContinuableError`.
fn is_non_continuable(ec: Ec) -> bool {
    matches!(
        ec,
        Ec::TLC_INVARIANT_EVALUATION_FAILED | Ec::TLC_ACTION_PROPERTY_EVALUATION_FAILED | Ec::TLC_STATE_NOT_COMPLETELY_SPECIFIED_NEXT
    )
}

/// `Math.round(double)`.
fn java_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

/// `SimulationWorkerError.getCounterExample()`: each state through the ALIAS with its
/// successor, as `new CounterExample(getTrace())`. The ALIAS runs whether or not a
/// postcondition reads the result; `None` is a result nothing reads.
fn counter_example(ev: &mut Ev<'_>, trace: &[Step]) -> tlars_tool::EvalResult<Option<tlars_tool::Value>> {
    let mut aliases = Vec::with_capacity(trace.len());
    for (i, step) in trace.iter().enumerate() {
        let successor = &trace[(i + 1).min(trace.len() - 1)].state;
        aliases.push(ev.eval_alias(StateRef::Partial(&step.state), StateRef::Partial(successor), None)?);
    }
    if !ev.tool().has_postconditions() {
        return Ok(None);
    }
    let mut steps = Vec::with_capacity(trace.len());
    for (i, (step, aliased)) in trace.iter().zip(&aliases).enumerate() {
        let record = ev.aliased_record(aliased)?;
        let action = match step.action {
            Some(StepAction::Next(id)) => Some(id),
            _ => None,
        };
        steps.push(tlars_tool::CounterExampleStep { number: (i + 1) as i32, record, action });
    }
    tlars_tool::counter_example_of(ev, &steps, true).map(Some)
}

/// `getInitStates()` into a `StateVec`.
struct CollectInit<'v> {
    states: &'v mut Vec<PartialState>,
}

impl tlars_tool::InitSink for CollectInit<'_> {
    fn add_init(&mut self, _ev: &mut Ev<'_>, s: &PartialState) -> Flow {
        self.states.push(s.copy());
        Ok(())
    }
}

/// One `SimulationWorker`.
struct Worker<'w, 's> {
    sim: &'w Simulator<'s>,
    id: u16,
    /// With the worker's `RandomGenerator` in it, where `-generate` draws from it too.
    locals: WorkerLocals,
    /// `traceCnt`.
    finished: u64,
    results: Vec<WorkerResult>,
    /// The Q-values of `RLSimulationWorker`; `None` for a plain `SimulationWorker`.
    learner: Option<Learner>,
}

impl<'w, 's> Worker<'w, 's> {
    fn new(sim: &'w Simulator<'s>, id: u16, seed: i64) -> Self {
        let mut locals = WorkerLocals::with_plain_random(id, sim.seed);
        locals.set_simulation_rng(seed);
        let learner = match sim.scheduler {
            Scheduler::Random => None,
            scheduler => Some(Learner::new(scheduler, sim.rl_params, sim.tool.actions().len())),
        };
        Worker { sim, id, locals, finished: 0, results: Vec::new(), learner }
    }

    /// `run()`: one behaviour after another until `num` behaviours are done, the worker is
    /// stopped, or a behaviour ends in an exception.
    fn run(mut self, init_states: &[State]) -> Vec<WorkerResult> {
        let continuing = self.sim.tool.globals().continue_after_violation;
        loop {
            let global = self.sim.counters.traces.fetch_add(1, Relaxed) + 1;
            if self.id == 0 {
                self.sim.counters.first_worker_trace.store(global, Relaxed);
            }
            self.locals.set_simulation_trace(self.finished, global);
            match self.simulate_random_trace(init_states) {
                Outcome::Interrupted => {
                    self.results.push(WorkerResult::Done);
                    return self.results;
                }
                Outcome::Exception(error) => {
                    self.results.push(WorkerResult::Error(error));
                    return self.results;
                }
                Outcome::Error(error) => {
                    self.finished += 1;
                    self.results.push(WorkerResult::Error(error));
                    // Where TLC's main thread would interrupt a worker that has no end.
                    if self.sim.num.is_none() && !continuing {
                        self.results.push(WorkerResult::Done);
                        return self.results;
                    }
                }
                Outcome::Finished => self.finished += 1,
            }
            if self.sim.num.is_some_and(|n| self.finished >= n) {
                self.results.push(WorkerResult::Done);
                return self.results;
            }
        }
    }

    /// `simulateRandomTrace()` (`SimulationWorker.java:660-760`).
    fn simulate_random_trace(&mut self, init_states: &[State]) -> Outcome {
        let sim = self.sim;
        let index = (self.locals.simulation_rng().next_double() * init_states.len() as f64).floor() as usize;
        let mut current = init_states[index].clone();
        let actions: Vec<ActionId> = sim.tool.actions().iter().map(|a| a.id()).collect();
        for _ in 0..sim.depth {
            if sim.counters.stopped.load(Relaxed) {
                return Outcome::Interrupted;
            }
            let nd = self.locals.simulation_rng().next_double();
            let mut index = match &mut self.learner {
                None => (nd * actions.len() as f64).floor() as usize,
                Some(learner) => {
                    let mut ev = sim.tool.ev(&mut self.locals, sim.out);
                    match learner.next_action_index(&mut ev, actions.len(), &current, nd) {
                        Ok(index) => index,
                        Err(e) => return self.exception(&current, e),
                    }
                }
            };
            let p = self.locals.simulation_rng().next_prime() as usize;
            let mut sink = Successors { sim, current: &current, next: Vec::new(), error: None };
            for _ in 0..actions.len() {
                let flow = {
                    let mut ev = sim.tool.ev(&mut self.locals, sim.out);
                    ev.next_states_of(&current, actions[index], &mut sink)
                };
                if let Some(error) = sink.error.take() {
                    return Outcome::Error(error);
                }
                if let Err(halt) = flow {
                    let e = match halt {
                        Halt::Eval(e) => e,
                        Halt::Stop => EvalError::unimplemented("a simulation step that stopped without an error".into()),
                    };
                    let trace = self.trace_of(&current, None);
                    return Outcome::Exception(WorkerError { ec: Ec::NO_ERROR, params: Vec::new(), trace, exception: Some(e), live: None });
                }
                if !sink.next.is_empty() {
                    break;
                }
                if let Some(learner) = &mut self.learner {
                    let mut ev = sim.tool.ev(&mut self.locals, sim.out);
                    if let Err(e) = learner.disabled(&mut ev, index, &current) {
                        return self.exception(&current, e);
                    }
                }
                index = (index + p) % actions.len();
            }
            if sink.next.is_empty() {
                if sim.check_deadlock {
                    let trace = self.trace_of(&current, None);
                    return Outcome::Error(WorkerError {
                        ec: Ec::TLC_DEADLOCK_REACHED,
                        params: Vec::new(),
                        trace,
                        exception: None,
                        live: None,
                    });
                }
                break;
            }
            let pick = (self.locals.simulation_rng().next_double() * sink.next.len() as f64).floor() as usize;
            let (chosen, deferred) = sink.next.swap_remove(pick);
            // `s1.execCallable()`, whose exception ends the worker with `curState` still the
            // parent.
            if let Some(deferred) = deferred {
                let ran = {
                    let mut ev = sim.tool.ev(&mut self.locals, sim.out);
                    ev.run_deferred(&deferred, &current, &chosen)
                };
                if let Err(e) = ran {
                    let trace = self.trace_of(&current, None);
                    return Outcome::Exception(WorkerError { ec: Ec::NO_ERROR, params: Vec::new(), trace, exception: Some(e), live: None });
                }
            }
            self.collect_post_successor(&current, &chosen);
            current = chosen;
        }
        if sim.counters.stopped.load(Relaxed) {
            return Outcome::Interrupted;
        }
        let mut level = current.level();
        if let Some(spec) = &sim.live {
            let checked = {
                let mut ev = sim.tool.ev(&mut self.locals, sim.out);
                check_trace(&mut ev, spec, &current)
            };
            match checked {
                Ok((relinked, None)) => level = relinked,
                Ok((_, Some((states, lasso)))) => {
                    let trace =
                        states.iter().map(|s| Step { state: PartialState::from_state(s), action: s.ext().map(|e| e.action) }).collect();
                    return Outcome::Exception(WorkerError {
                        ec: Ec::TLC_TEMPORAL_PROPERTY_VIOLATED,
                        params: Vec::new(),
                        trace,
                        exception: None,
                        live: Some(LiveViolation::Found(states, lasso)),
                    });
                }
                Err(e) => {
                    let trace = self.trace_of(&current, None);
                    return Outcome::Exception(WorkerError { ec: Ec::NO_ERROR, params: Vec::new(), trace, exception: Some(e), live: None });
                }
            }
        }
        sim.counters.collect_post_trace(level, sim.depth);
        if let Some(prefix) = &sim.trace_file
            && let Err(e) = self.write_trace_module(prefix, &current)
        {
            let trace = self.trace_of(&current, None);
            return Outcome::Exception(WorkerError { ec: Ec::NO_ERROR, params: Vec::new(), trace, exception: Some(e), live: None });
        }
        if self.learner.is_some() {
            let relinked = sim.live.is_some() || sim.trace_file.is_some();
            let learned = {
                let mut ev = sim.tool.ev(&mut self.locals, sim.out);
                let (chain, past_first) = post_trace_chain(&mut ev, &current, relinked);
                self.learner.as_mut().expect("checked above").post_trace(&mut ev, &chain, past_first)
            };
            if let Err(e) = learned {
                return self.exception(&current, e);
            }
        }
        Outcome::Finished
    }

    /// An exception out of `simulateRandomTrace`: `SimulationWorkerError(0, null,
    /// getTrace(curState), e)`.
    fn exception(&mut self, current: &State, e: EvalError) -> Outcome {
        let trace = self.trace_of(current, None);
        Outcome::Exception(WorkerError { ec: Ec::NO_ERROR, params: Vec::new(), trace, exception: Some(e), live: None })
    }

    /// `statistics.collectPostSuccessor(curState, action, s1)`: one more step from the action
    /// that reached `s` to the one that reached `t`.
    fn collect_post_successor(&mut self, s: &State, t: &State) {
        let sim = self.sim;
        if sim.stats.is_none() {
            return;
        }
        let (Some(from), Some(to)) = (s.ext().map(|e| e.action), t.ext().map(|e| e.action)) else { return };
        let ev = sim.tool.ev(&mut self.locals, sim.out);
        let (i, j) = (ev.spec_action_id(from), ev.spec_action_id(to));
        sim.counters.action_stats[i * sim.spec_action_count + j].fetch_add(1, Relaxed);
    }

    /// The behaviour as a TLA+ module in `<file>_<worker>_<traceCnt>`
    /// (`SimulationWorker.java:733-756`): each state as `STATE_i`, under the location of the
    /// action that reached it.
    fn write_trace_module(&mut self, prefix: &str, current: &State) -> EvalResult<()> {
        let sim = self.sim;
        let file_name = format!("{prefix}_{}_{}", self.id, self.finished);
        let path = sim.tool.globals().cwd.join(&file_name);
        let mut file = match std::fs::File::create(&path) {
            Ok(file) => file,
            Err(e) => {
                sim.out.raw(&format!("Error: Unable to write to file {file_name}\n"));
                return Err(EvalError::file_not_found(&sim.tool.globals().locale, &file_name, &e));
            }
        };
        let mut ev = sim.tool.ev(&mut self.locals, sim.out);
        let (states, _) = behaviour(&mut ev, current);
        let mut text = format!("---------------- MODULE {file_name} -----------------\n");
        for (idx, state) in states.iter().enumerate() {
            if let Some(action) = state.ext().map(|e| e.action) {
                text.push_str(&format!("\\* {}\n", ev.spec_action_location(action)));
            }
            text.push_str(&format!("STATE_{} == \n", idx + 1));
            text.push_str(&ev.print_state(state, None)?);
            text.push_str("\n\n");
        }
        text.push_str("=================================================\n");
        // `PrintWriter` swallows write errors.
        let _ = std::io::Write::write_all(&mut file, text.as_bytes());
        Ok(())
    }

    /// `getTrace(t)`: the behaviour that ends in `last`, leaving out a state equal to the
    /// one before it, then `partial` when the last successor was left incomplete.
    fn trace_of(&mut self, last: &State, partial: Option<(PartialState, ActionId)>) -> Vec<Step> {
        let sim = self.sim;
        let mut ev = sim.tool.ev(&mut self.locals, sim.out);
        trace_of(&mut ev, last, partial)
    }
}

/// `getTrace(t)` (`SimulationWorker.java:777-804`): the behaviour that ends in `last`, leaving
/// out each state equal to its predecessor, and whether `last` itself is in it.
fn behaviour(ev: &mut Ev<'_>, last: &State) -> (Vec<State>, bool) {
    let mut states: Vec<State> = Vec::new();
    let mut last_kept = true;
    let mut at = Some(last.clone());
    while let Some(state) = at {
        let predecessor = state.ext().and_then(|e| e.predecessor.clone());
        if let Some(p) = &predecessor
            && ev.states_equal_or_false(&state, p)
        {
            last_kept &= !states.is_empty();
            at = predecessor;
            continue;
        }
        states.push(state);
        at = predecessor;
    }
    states.reverse();
    (states, last_kept)
}

/// The states `postTrace(curState)` walks: `curState.getLevel()` of them, following the
/// predecessor links back from `current`, oldest first, each with the index of the
/// next-state action that reached it.
///
/// When `getTrace` ran over the behaviour (for `LiveCheck1` or `file=`), it relinked the
/// states it kept, numbering them from one, and left a dropped state (equal to its
/// predecessor) with its old link and level. The walk can then run past the first state,
/// which the second value says: `postTrace` reaches `getHash(null)` there.
fn post_trace_chain(ev: &mut Ev<'_>, current: &State, relinked: bool) -> (Vec<(State, Option<usize>)>, bool) {
    let mut original = Vec::new();
    let mut at = Some(current.clone());
    while let Some(state) = at {
        at = state.ext().and_then(|e| e.predecessor.clone());
        original.push(state);
    }
    original.reverse();
    let n = original.len();
    let kept: Vec<bool> = (0..n).map(|k| k == 0 || !relinked || !ev.states_equal_or_false(&original[k], &original[k - 1])).collect();
    let rank: Vec<usize> = kept
        .iter()
        .scan(0, |r, &k| {
            if k {
                *r += 1;
            }
            Some(*r)
        })
        .collect();
    let predecessor = |k: usize| -> Option<usize> {
        if k == 0 {
            None
        } else if kept[k] {
            (0..k).rev().find(|&j| kept[j])
        } else {
            Some(k - 1)
        }
    };
    let last = n - 1;
    let level = if kept[last] { rank[last] } else { current.level() as usize };
    let mut walk = vec![last];
    let mut past_first = false;
    for _ in 1..level {
        match predecessor(*walk.last().expect("not empty")) {
            Some(p) => walk.push(p),
            None => {
                past_first = true;
                break;
            }
        }
    }
    walk.reverse();
    let chain = walk
        .into_iter()
        .map(|k| {
            let state = original[k].clone();
            let action = match state.ext().map(|e| e.action) {
                Some(StepAction::Next(id)) => Some(id.index()),
                _ => None,
            };
            (state, action)
        })
        .collect();
    (chain, past_first)
}

/// A behaviour as `getTrace` relinked it, and the lasso `LiveCheck1` found in it.
type Relinked = (Vec<State>, Lasso1);

/// `liveCheck.checkTrace(tool, () -> getTrace(curState))`. `getTrace` relinks the states it
/// keeps, which numbers them from one; the level is the one that leaves `current` at.
fn check_trace(ev: &mut Ev<'_>, spec: &LiveSpec, current: &State) -> EvalResult<(u32, Option<Relinked>)> {
    let (mut states, last_kept) = behaviour(ev, current);
    for (i, state) in states.iter_mut().enumerate() {
        state.set_level(i as u32 + 1);
    }
    let level = if last_kept { states.len() as u32 } else { current.level() };
    let fps = states.iter().map(|s| ev.fingerprint(s).map(|fp| fp.raw())).collect::<EvalResult<Vec<u64>>>()?;
    let found = liveness::check_trace(ev, spec, &states, &fps)?;
    Ok((level, found.map(|lasso| (states, lasso))))
}

/// `getTrace(t)` as the steps of a reported behaviour, then `partial` when the last
/// successor was left incomplete.
fn trace_of(ev: &mut Ev<'_>, last: &State, partial: Option<(PartialState, ActionId)>) -> Vec<Step> {
    let (states, _) = behaviour(ev, last);
    let mut steps: Vec<Step> =
        states.iter().map(|s| Step { state: PartialState::from_state(s), action: s.ext().map(|e| e.action) }).collect();
    if let Some((state, action)) = partial {
        steps.push(Step { state, action: Some(StepAction::Next(action)) });
    }
    steps
}

enum Outcome {
    Finished,
    /// `checkForInterrupt()` threw: `TLCSet("exit", TRUE)` stopped the worker.
    Interrupted,
    /// A `SimulationWorkerError` the worker raised itself.
    Error(WorkerError),
    /// Any other exception, which ends the worker.
    Exception(WorkerError),
}

/// `SimulationWorker` as the next-state functor (`addElement`, `SimulationWorker.java:560-620`).
struct Successors<'c, 's> {
    sim: &'c Simulator<'s>,
    current: &'c State,
    /// The successors in the model, each with the `TLCDefer` it carries.
    next: Vec<(State, Option<tlars_tool::Deferred>)>,
    error: Option<WorkerError>,
}

impl tlars_tool::NextSink for Successors<'_, '_> {
    fn has_states(&self) -> bool {
        !self.next.is_empty()
    }

    fn add_next(&mut self, ev: &mut Ev<'_>, s0: &State, action: ActionId, s1: &PartialState) -> Flow {
        let sim = self.sim;
        // `if (coverage) { a.cm.incInvocations(); }`, ahead of everything else.
        ev.coverage_generated(action, 1);
        let deferred = ev.take_deferred();
        let Some(mut t) = ev.complete(s1) else {
            let unassigned = ev.unassigned(s1);
            let plural = if unassigned.len() > 1 { "s are" } else { " is" };
            let names = unassigned.join(", ");
            let params = if sim.tool.actions().len() == 1 {
                vec![plural.to_string(), names]
            } else {
                vec![ev.action_name(action), plural.to_string(), names]
            };
            let trace = trace_of(ev, s0, Some((s1.copy(), action)));
            self.error = Some(WorkerError { ec: Ec::TLC_STATE_NOT_COMPLETELY_SPECIFIED_NEXT, params, trace, exception: None, live: None });
            return Err(Halt::Stop);
        };
        t.set_ext(StepAction::Next(action), Some(s0.clone()));
        sim.counters.generated.fetch_add(1, Relaxed);
        for id in sim.tool.invariants() {
            match ev.check_invariant(id, &t) {
                Ok(true) => {}
                Ok(false) => {
                    let name = sim.tool.invariant_name(id).to_string();
                    let trace = trace_of(ev, &t, None);
                    self.error = Some(WorkerError {
                        ec: Ec::TLC_INVARIANT_VIOLATED_BEHAVIOR,
                        params: vec![name],
                        trace,
                        exception: None,
                        live: None,
                    });
                    return Err(Halt::Stop);
                }
                Err(e) if crate::bfs::is_java_error(&e) || matches!(e.kind, EvalErrorKind::Unimplemented) => return Err(Halt::Eval(e)),
                Err(e) => {
                    let name = sim.tool.invariant_name(id).to_string();
                    let trace = trace_of(ev, &t, None);
                    self.error = Some(WorkerError {
                        ec: Ec::TLC_INVARIANT_EVALUATION_FAILED,
                        params: vec![name, e.message.clone()],
                        trace,
                        exception: None,
                        live: None,
                    });
                    return Err(Halt::Stop);
                }
            }
        }
        for id in sim.tool.implied_actions() {
            match ev.check_implied_action(id, self.current, &t) {
                Ok(true) => {}
                Ok(false) => {
                    let name = sim.tool.implied_action_name(id).to_string();
                    let trace = trace_of(ev, &t, None);
                    self.error = Some(WorkerError {
                        ec: Ec::TLC_ACTION_PROPERTY_VIOLATED_BEHAVIOR,
                        params: vec![name],
                        trace,
                        exception: None,
                        live: None,
                    });
                    return Err(Halt::Stop);
                }
                Err(e) if crate::bfs::is_java_error(&e) || matches!(e.kind, EvalErrorKind::Unimplemented) => return Err(Halt::Eval(e)),
                Err(e) => {
                    let name = sim.tool.implied_action_name(id).to_string();
                    let trace = trace_of(ev, &t, None);
                    self.error = Some(WorkerError {
                        ec: Ec::TLC_ACTION_PROPERTY_EVALUATION_FAILED,
                        params: vec![name, e.message.clone()],
                        trace,
                        exception: None,
                        live: None,
                    });
                    return Err(Halt::Stop);
                }
            }
        }
        if ev.is_in_model(&t)? && ev.is_in_actions(s0, &t)? {
            ev.coverage_distinct(action);
            self.next.push((t, deferred));
        }
        Ok(())
    }
}
