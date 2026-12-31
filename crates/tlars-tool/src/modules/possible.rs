//! `tlc2.module._Possible`, the Java side of `_Possible.tla`.

use crate::error::{EvalError, EvalResult};
use crate::eval::Ev;
use crate::value::Value;

/// `_Possible.counts()` (`_Possible.java:53-83`): the `s:_possible` register of every worker,
/// merged by name. With no checker and no simulator there are no worker registers to read, so
/// the result is the empty record; `minLevel = VariableLevel` is what stops TLC folding this
/// into a constant at startup, when that is the only answer it could give.
///
/// With one worker the merge is that register itself. A register that holds anything but a
/// function over an explicit domain, which only a spec that writes it can cause, is skipped.
pub(crate) fn counts(ev: &mut Ev<'_>, _a: &[Value]) -> EvalResult<Value> {
    let (mut domain, mut values) = (Vec::new(), Vec::new());
    if ev.tool().main_checker().is_some() || ev.tool().simulator().is_some() {
        let key = ev.tool().graph().interner().intern("s:_possible");
        let register = ev.registers()?.get_named(key);
        if let Some(Value::FcnRcd(f)) = register {
            let (names, counts) = f.normalize(ev)?;
            let Some(names) = names else {
                return Err(EvalError::unimplemented("the NullPointerException of _Counts over an interval (M3 unit 5)".into()));
            };
            if !counts.iter().all(|c| matches!(c, Value::Int(_))) {
                return Err(EvalError::unimplemented(
                    "the ClassCastException of _Counts over a count that is no integer (M3 unit 5)".into(),
                ));
            }
            domain.extend_from_slice(names);
            values.extend_from_slice(counts);
        }
    }
    Ok(Value::FcnRcd(Value::fcn_rcd_arc(domain, values, false)))
}
