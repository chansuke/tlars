//! `tlc2.output.ErrorTraceMessagePrinterRecorder`, and the `tlc2.model.MCError` and
//! `MCState` it builds: the error trace as it was printed, which the trace-exploration spec
//! is written from.
//!
//! TLC hangs the recorder on `MP`, so every 2217 (`TLC_STATE_PRINT2`) adds a state whether or
//! not the message is suppressed, a 2218 (`TLC_STATE_PRINT3`) closes the trace with a
//! stuttering step, and a 2122 (`TLC_BACK_TO_STATE`) with a lasso. States printed after the
//! trace is closed are ignored; a safety trace is never closed, so a second one printed in
//! the same run is appended to the first.

use crate::error::EvalResult;
use crate::eval::Ev;
use crate::state::PartialState;
use crate::value::Value;
use tlars_java::JavaHashMap;
use tlars_java::sync::Mutex;

/// `MCVariable`: a variable and `value.toString()`, or the empty string for a variable the
/// state does not assign.
#[derive(Clone, Debug)]
pub struct McVariable {
    pub name: String,
    pub value: String,
}

/// `MCState`.
#[derive(Clone)]
pub struct McState {
    /// `stateNumber`: the number the state was printed with.
    pub number: i32,
    /// In the order of `TLCState.getVals()`, a `HashMap` keyed by the variable names.
    pub variables: Vec<McVariable>,
    /// `getRecord()`: the values in `vars[]` order, which only `isLassoWithDuplicates`
    /// compares.
    values: Vec<Option<Value>>,
    pub stuttering: bool,
    pub back_to_state: bool,
}

/// `MCError`: the recorded states.
#[derive(Clone, Default)]
pub struct McError {
    pub states: Vec<McState>,
}

impl McError {
    /// `isLasso()`.
    pub fn is_lasso(&self) -> bool {
        self.states.last().is_some_and(|s| s.back_to_state)
    }

    /// `isLassoWithDuplicates()`: whether the records of a lasso's states, the closing copy
    /// left out, are fewer than the lasso's states.
    pub fn is_lasso_with_duplicates(&self, ev: &mut Ev<'_>) -> EvalResult<bool> {
        if !self.is_lasso() {
            return Ok(false);
        }
        let states = &self.states[..self.states.len() - 1];
        let mut distinct: Vec<&[Option<Value>]> = Vec::new();
        for s in states {
            let mut seen = false;
            for d in &distinct {
                if records_equal(ev, d, &s.values)? {
                    seen = true;
                    break;
                }
            }
            if !seen {
                distinct.push(&s.values);
            }
        }
        // `this.states.size() != set.size()`: the size counts the closing copy the set left
        // out, so every lasso compares unequal.
        Ok(distinct.len() != self.states.len())
    }
}

/// `RecordValue.equals` over two states' records.
fn records_equal(ev: &mut Ev<'_>, a: &[Option<Value>], b: &[Option<Value>]) -> EvalResult<bool> {
    for (x, y) in a.iter().zip(b) {
        match (x, y) {
            (Some(x), Some(y)) => {
                if !x.tlc_equals(ev, y)? {
                    return Ok(false);
                }
            }
            (None, None) => {}
            _ => return Ok(false),
        }
    }
    Ok(true)
}

#[derive(Default)]
pub(crate) struct ErrorTraceRecorder {
    inner: Mutex<RecorderState>,
}

#[derive(Default)]
struct RecorderState {
    trace: Option<McError>,
    /// `traceFinished`.
    finished: bool,
}

impl ErrorTraceRecorder {
    pub(crate) fn take(&self) -> Option<McError> {
        self.inner.lock().trace.clone()
    }
}

impl Ev<'_> {
    /// `record(TLC_STATE_PRINT2, stateInfo, num)`: `new MCState(stateInfo)` over the state
    /// before any ALIAS.
    pub fn record_trace_state(&mut self, state: &PartialState, number: i32) -> EvalResult<()> {
        if self.tool().error_trace.inner.lock().finished {
            return Ok(());
        }
        let tool = self.tool();
        let interner = tool.graph().interner().clone();
        let count = tool.var_count();
        // `getVals()` puts the variables into a `HashMap<UniqueString, IValue>`, whose
        // order follows the names' `String.hashCode`.
        let mut by_name: JavaHashMap<String, usize> = JavaHashMap::new();
        let mut values = Vec::with_capacity(count);
        for i in 0..count {
            let name = interner.text(tool.vars.names[i]).to_string();
            let hash = tlars_java::string_hash_code(&name);
            by_name.put(name, hash, i, |a, b| a == b);
            values.push(state.lookup(tool.vars.slot(i)).cloned());
        }
        let mut variables = Vec::with_capacity(count);
        let order: Vec<(String, usize)> = by_name.iter().map(|(n, &i)| (n.clone(), i)).collect();
        for (name, i) in order {
            let value = match &values[i] {
                Some(v) => v.to_tlc_string(self)?,
                None => String::new(),
            };
            variables.push(McVariable { name, value });
        }
        let mc = McState { number, variables, values, stuttering: false, back_to_state: false };
        self.tool().error_trace.inner.lock().trace.get_or_insert_with(McError::default).states.push(mc);
        Ok(())
    }

    /// `record(TLC_STATE_PRINT3)`: the trace ends in stuttering, a copy of its last state.
    pub fn record_trace_stuttering(&self) {
        let mut inner = self.tool().error_trace.inner.lock();
        if inner.finished {
            return;
        }
        inner.finished = true;
        if let Some(trace) = inner.trace.as_mut()
            && let Some(last) = trace.states.last().cloned()
        {
            trace.states.push(McState { stuttering: true, back_to_state: false, ..last });
        }
    }

    /// `record(TLC_BACK_TO_STATE, .., ordinal)`: the trace loops back to its `ordinal`th
    /// state, a copy of which closes it.
    pub fn record_trace_back_to_state(&self, ordinal: i32) {
        let mut inner = self.tool().error_trace.inner.lock();
        if inner.finished {
            return;
        }
        inner.finished = true;
        if let Some(trace) = inner.trace.as_mut()
            && ordinal > 0
            && ordinal as usize <= trace.states.len()
        {
            let target = trace.states[ordinal as usize - 1].clone();
            trace.states.push(McState { stuttering: false, back_to_state: true, ..target });
        }
    }
}

impl Ev<'_> {
    /// `ModelValue.mvs` with each one's name and `hashCode()`, the fingerprint of the value
    /// from `FP64.New()` folded to an `int`.
    pub fn model_values_with_hash(&mut self) -> EvalResult<Vec<(String, i32)>> {
        let all = self.tool().all_model_values();
        let mut out = Vec::with_capacity(all.len());
        for mv in all {
            let name = self.tool().graph().interner().text(mv.name).to_string();
            let fp = Value::Model(mv).fingerprint(self, self.tool().fp64.new_fp())?.raw() as i64;
            out.push((name, ((fp >> 32) as i32) ^ (fp as i32)));
        }
        Ok(out)
    }
}
