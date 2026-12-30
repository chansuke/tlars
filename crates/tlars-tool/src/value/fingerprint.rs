//! FP64 per-kind encoding (`fingerPrint(long)` of every value class): the only place that
//! decides which bytes a value contributes.
//!
//! - Bool: `BOOL, 't'|'f'`; Int: `INT, int32`; String: `STRING, len, low byte per char`;
//!   ModelValue: `MODEL, tok`.
//! - SetEnum: `SETENUM, size, elems` in normalised order; Interval hashes as a SetEnum.
//! - FcnRcd: `FCNRCD, n, (dom, val)*` (interval domain writes `INT, i`); Tuple as FCNRCD with
//!   keys `1..n`; Record as FCNRCD with STRING keys in token order.
//! - Lazy sets / FcnLambda: converted first.
//!
//! So equal values fingerprint equally whatever their representation, and `<<>>` differs
//! from `{}`.

use super::{Value, ValueKind};
use crate::error::{EvalError, EvalResult};
use crate::eval::Ev;
use crate::fp64::Fp;
use tlars_sany::Atom;

impl Value {
    pub(crate) fn fingerprint(&self, ev: &mut Ev<'_>, fp: Fp) -> EvalResult<Fp> {
        let r = self.fingerprint_inner(ev, fp);
        self.fp(r)
    }

    fn fingerprint_inner(&self, ev: &mut Ev<'_>, fp: Fp) -> EvalResult<Fp> {
        let f = &ev.tool().fp64;
        match self {
            Value::Bool(b) => {
                let fp = f.extend_byte(fp, ValueKind::Bool as u8);
                Ok(f.extend_byte(fp, if *b { b't' } else { b'f' }))
            }
            Value::Int(n) => {
                let fp = f.extend_byte(fp, ValueKind::Int as u8);
                Ok(f.extend_i32(fp, *n))
            }
            Value::Str(a) => Ok(string_fp(ev, fp, *a)),
            Value::Model(mv) => {
                // `UniqueString.fingerPrint`: the intern token, not the characters.
                let fp = f.extend_byte(fp, ValueKind::Model as u8);
                Ok(f.extend_i32(fp, mv.name.tok()))
            }
            Value::Interval(iv) => {
                let size = iv.size(ev)?;
                let f = &ev.tool().fp64;
                let mut fp = f.extend_byte(fp, ValueKind::SetEnum as u8);
                fp = f.extend_i32(fp, size);
                for i in 0..size {
                    fp = f.extend_byte(fp, ValueKind::Int as u8);
                    fp = f.extend_i32(fp, iv.lo + i);
                }
                Ok(fp)
            }
            // The normalised elements are borrowed from the value, not from `ev`, so they are
            // read in place.
            Value::SetEnum(set) => {
                let elems = super::order::normalized(ev, set)?;
                let f = &ev.tool().fp64;
                let mut fp = f.extend_byte(fp, ValueKind::SetEnum as u8);
                fp = f.extend_i32(fp, elems.len() as i32);
                for e in elems.iter() {
                    fp = e.fingerprint(ev, fp)?;
                }
                Ok(fp)
            }
            // A tuple is a function with the keys `1..n`.
            Value::Tuple(t) => {
                let elems = &t.elems;
                let f = &ev.tool().fp64;
                let mut fp = f.extend_byte(fp, ValueKind::FcnRcd as u8);
                fp = f.extend_i32(fp, elems.len() as i32);
                for (i, e) in elems.iter().enumerate() {
                    let f = &ev.tool().fp64;
                    fp = f.extend_byte(fp, ValueKind::Int as u8);
                    fp = f.extend_i32(fp, i as i32 + 1);
                    fp = e.fingerprint(ev, fp)?;
                }
                Ok(fp)
            }
            // A record is a function with STRING keys, in token order.
            Value::Record(r) => {
                let (names, values) = super::order::record_normalized(ev, r)?;
                let f = &ev.tool().fp64;
                let mut fp = f.extend_byte(fp, ValueKind::FcnRcd as u8);
                fp = f.extend_i32(fp, names.len() as i32);
                for (name, value) in names.iter().zip(values) {
                    fp = string_fp(ev, fp, *name);
                    fp = value.fingerprint(ev, fp)?;
                }
                Ok(fp)
            }
            Value::FcnRcd(fcn) => {
                let (domain, values) = fcn.normalize(ev)?;
                let interval = fcn.interval();
                let f = &ev.tool().fp64;
                let mut fp = f.extend_byte(fp, ValueKind::FcnRcd as u8);
                fp = f.extend_i32(fp, values.len() as i32);
                for (i, value) in values.iter().enumerate() {
                    match (&domain, interval) {
                        (Some(domain), _) => fp = domain[i].fingerprint(ev, fp)?,
                        (None, Some(iv)) => {
                            let f = &ev.tool().fp64;
                            fp = f.extend_byte(fp, ValueKind::Int as u8);
                            fp = f.extend_i32(fp, iv.lo + i as i32);
                        }
                        (None, None) => unreachable!("a function record has an explicit or an interval domain"),
                    }
                    fp = value.fingerprint(ev, fp)?;
                }
                Ok(fp)
            }
            Value::FcnLambda(l) => {
                let fcn = l.to_fcn_rcd(ev)?;
                Value::FcnRcd(fcn).fingerprint(ev, fp)
            }
            Value::Subset(_)
            | Value::KSubset(_)
            | Value::SetOfFcns(_)
            | Value::SetOfRcds(_)
            | Value::SetOfTuples(_)
            | Value::Union(_)
            | Value::SetCup(_)
            | Value::SetCap(_)
            | Value::SetDiff(_)
            | Value::SetPred(_) => {
                let set = self.convert_and_cache(ev)?;
                Value::SetEnum(set).fingerprint(ev, fp)
            }
            // `Value.fingerPrint` (`Value.java:265-280`): the classes that do not override it
            // are the ones a variable may not hold.
            Value::User(_) | Value::Undef => {
                let shown = self.ppr(ev)?;
                Err(EvalError::detailed(format!("TLC has found a state in which the value of a variable contains {shown}"), None))
            }
        }
    }
}

/// `StringValue.fingerPrint`, which record field names reuse: the UTF-16 length, then the low
/// byte of each unit.
fn string_fp(ev: &Ev<'_>, fp: Fp, a: Atom) -> Fp {
    let tool = ev.tool();
    let interner = tool.graph().interner();
    let table = tool.string_extensions.get_or_init(|| {
        (1..=interner.len())
            .map(|tok| {
                let a = interner.uid_to_atom(tok as i32).expect("a token below the interner's length");
                string_extension(&tool.fp64, &interner.text(a))
            })
            .collect()
    });
    let e = match usize::try_from(a.tok() - 1).ok().and_then(|i| table.get(i)) {
        Some(e) => *e,
        None => string_extension(&tool.fp64, &interner.text(a)),
    };
    tool.fp64.extend_with(fp, e)
}

/// The bytes `StringValue.fingerPrint` extends with: the kind, the UTF-16 length, and the
/// low byte of each unit.
fn string_extension(f: &crate::fp64::Fp64, text: &str) -> crate::fp64::Extension {
    let len = text.encode_utf16().count() as i32;
    let bytes = std::iter::once(ValueKind::String as u8).chain(len.to_le_bytes()).chain(text.encode_utf16().map(|unit| unit as u8));
    f.extension(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::golden::Fixture;
    use crate::value::{IntervalValue, ModelValue};
    use std::sync::Arc;

    /// Replays `tests/golden/fingerprint.txt`, produced by TLC's own value classes through
    /// `tools/golden/FingerprintGolden.java`. The golden carries each value's printed form,
    /// so a list that drifted out of step with the Java one fails on the label instead of
    /// comparing fingerprints of two different values.
    #[test]
    fn matches_tlc_fingerprint() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/fingerprint.txt");
        let text = std::fs::read_to_string(path).expect("golden file");
        let mut lines = text.lines().peekable();
        let mut toks: Vec<(i32, String)> = Vec::new();
        while let Some(line) = lines.peek().and_then(|l| l.strip_prefix("tok\t")) {
            let (tok, name) = line.split_once('\t').expect("tok <n> <name>");
            toks.push((tok.parse().expect("tok"), name.to_string()));
            lines.next();
        }
        let mut poly = usize::MAX;
        let mut fixture = None;
        let mut index = 0;
        let mut checked = 0;
        for line in lines {
            let mut f = line.splitn(3, '\t');
            let (p, want, label) = (f.next().expect("poly"), f.next().expect("fp"), f.next().expect("label"));
            let p: usize = p.parse().expect("poly index");
            if p != poly {
                poly = p;
                fixture = Some(Fixture::new(p, &toks, &[]));
                index = 0;
            }
            let (shown, fp) = at(fixture.as_ref().expect("a poly line precedes its values"), index);
            assert_eq!(shown, label, "value {index} of poly {p}");
            assert_eq!(format!("{:x}", fp.raw()), want, "value {index} of poly {p} ({label})");
            index += 1;
            checked += 1;
        }
        assert!(checked > 0, "the golden file has values");
    }

    /// The printed form and fingerprint of value `index`. The list is rebuilt per call so each
    /// value is fingerprinted from its constructed state, as the Java golden does with a fresh
    /// object.
    fn at(fixture: &Fixture, index: usize) -> (String, Fp) {
        fixture.with_ev(|ev| {
            let values = golden_values(ev, &fixture.model_values);
            let v = values[index].clone();
            let shown = v.to_tlc_string(ev).expect("printable");
            let start = ev.tool().fp64.new_fp();
            let fp = v.fingerprint(ev, start).expect("fingerprintable");
            (shown, fp)
        })
    }

    /// The same list as `FingerprintGolden.values`, in the same order.
    fn golden_values(ev: &mut Ev<'_>, mv: &[ModelValue]) -> Vec<Value> {
        let int = Value::Int;
        let set = Value::set_enum;
        let tuple = Value::tuple;
        let s = |t: &str| Value::Str(atom(ev, t));
        let record = |names: &[&str], values: Vec<Value>| {
            Value::Record(Value::record_arc(names.iter().map(|n| atom(ev, n)).collect(), values, false))
        };
        let interval = |lo, hi| Value::Interval(IntervalValue::new(lo, hi));
        let fcn = |domain, values, is_norm| Value::FcnRcd(Value::fcn_rcd_arc(domain, values, is_norm));
        let fcn_interval = |lo, hi, values| Value::FcnRcd(Value::fcn_rcd_interval_arc(IntervalValue::new(lo, hi), values));
        let mut values = vec![
            Value::Bool(true),
            Value::Bool(false),
            int(0),
            int(1),
            int(-1),
            int(255),
            int(256),
            int(i32::MAX),
            int(i32::MIN),
            s(""),
            s("a"),
            s("abc"),
            s("aa"),
            s("\u{100}A"),
            s("\u{0}A"),
            Value::Model(mv[0]),
            Value::Model(mv[2]),
            Value::Model(mv[3]),
            tuple(vec![]),
            tuple(vec![int(1)]),
            tuple(vec![int(1), s("a"), Value::Bool(true)]),
            tuple(vec![tuple(vec![int(1)]), set(vec![])]),
            record(&["bb", "a"], vec![int(1), int(2)]),
            record(&["a", "bb"], vec![int(2), int(1)]),
            record(&["zz", "a", "bb"], vec![set(vec![int(3), int(1)]), Value::Model(mv[1]), s("x")]),
            set(vec![]),
            set(vec![int(1)]),
            set(vec![int(3), int(1), int(2), int(1)]),
            Value::set_enum_normalized(vec![int(1), int(2), int(3)]),
            set(vec![s("b"), s("a")]),
            set(vec![Value::Model(mv[1]), Value::Model(mv[0])]),
            set(vec![Value::Bool(true), Value::Bool(false)]),
            set(vec![set(vec![int(2), int(1)]), set(vec![])]),
            interval(1, 3),
            interval(0, 0),
            interval(5, 4),
            interval(-2, 2),
            set(vec![int(2), int(1), int(3)]),
            fcn(vec![s("bb"), s("a")], vec![int(1), int(2)], false),
            fcn(vec![int(2), int(1)], vec![s("b"), s("a")], false),
            fcn_interval(1, 3, vec![int(7), int(8), int(9)]),
            fcn_interval(-1, 1, vec![int(7), int(8), int(9)]),
            fcn(vec![int(1), int(2), int(3)], vec![int(7), int(8), int(9)], true),
            crate::value::subset(set(vec![int(1), int(2)])),
            crate::value::lazy_cup(set(vec![int(1)]), set(vec![int(2), int(1)])),
            crate::value::lazy_cap(set(vec![int(1), int(2)]), set(vec![int(2), int(3)])),
            crate::value::lazy_diff(set(vec![int(1), int(2)]), set(vec![int(2)])),
            Value::Union(Arc::new(crate::value::UnionValue {
                set: set(vec![set(vec![int(1)]), set(vec![int(2), int(1)])]),
                converted: Default::default(),
                source: crate::value::Source::none(),
                cm: crate::cost::CmCell::none(),
            })),
            crate::value::set_of_fcns(set(vec![int(1), int(2)]), set(vec![Value::Bool(false), Value::Bool(true)])),
            crate::value::set_of_tuples(vec![set(vec![int(1), int(2)]), set(vec![s("a")])]),
        ];
        let names = vec![atom(ev, "a"), atom(ev, "bb")];
        let sets = vec![set(vec![int(1)]), set(vec![int(2), int(3)])];
        values.push(crate::value::set_of_rcds(ev, names, sets).expect("a set of records"));
        values
    }

    fn atom(ev: &Ev<'_>, s: &str) -> Atom {
        ev.tool().graph().interner().intern(s)
    }
}
