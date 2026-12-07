//! The randomized enumerators of `tlc2.value.impl` and the one entry point
//! `Randomization!RandomSubset` reaches them through.
//!
//! `EnumerableValue.SubsetEnumerator` draws `k` indices in `0..n` from a linear
//! congruential generator whose modulus and multiplier are chosen so the period is exactly
//! `m` (`computeOptimalMandA`), seeded with `nextInt(n)` and incremented by a prime drawn
//! from `tlc2.util.RandomGenerator.primes`. So one `RandomSubset(k, S)` costs exactly two
//! draws from the RNG whatever `k` is, and the indices after them are deterministic.
//!
//! Which enumerator a set uses is decided by its class, not by its size:
//! `IntervalValue` and `SetEnumValue` override `getRandomSubset`, the three
//! `SetOfFcnsOrRcdsValue` kinds walk their constituents in mixed radix, and every other
//! `EnumerableValue` converts itself to a `SetEnumValue` first
//! (`EnumerableValue.java:63-67`). That is why `RandomSubset(2, SUBSET (1..3))` enumerates
//! the 8 subsets and indexes them, rather than using `SubsetValue`'s own `elements(int)`.

use super::Value;
use crate::error::{EvalError, EvalResult};
use crate::eval::Ev;
use crate::value::SetEnumValue;
use std::sync::Arc;
use tlars_sany::Atom;

/// `TLCPrimes.primeFactors(n)`, as plain trial division. TLC divides by a table of small
/// primes and then runs one bounded wheel over the rest, which yields the same multiset for
/// every `n` here: below `PRIMES_LAST^2` the table settles it, and above that an `n` of at
/// most `2^31` has at most two factors the table misses, which the wheel and the closing
/// `factors.add(n)` recover.
fn prime_factors(mut n: i64) -> Vec<i64> {
    let mut factors = Vec::new();
    let mut f = 2;
    while f * f <= n {
        while n % f == 0 {
            factors.push(f);
            n /= f;
        }
        f += 1;
    }
    if n > 1 {
        factors.push(n);
    }
    factors
}

/// `EnumerableValue.computeOptimalMandA(size)` (`EnumerableValue.java:196-222`): the LCG has
/// period `m` for every seed when `m` and `c` are coprime and `a - 1` is divisible by every
/// prime factor of `m`, and by 4 if `m` is. So `m` is the smallest number at least
/// `max(size, 9)` that is neither divisible by 4 nor square-free, and `a` is one more than
/// the product of its distinct primes.
fn optimal_m_and_a(size: i32) -> (i64, i64) {
    let mut n = i64::from(size.max(9));
    let mut factors = prime_factors(n);
    while n % 4 == 0 || distinct(&factors).len() == factors.len() {
        n += 1;
        factors = prime_factors(n);
    }
    let a = distinct(&factors).iter().product::<i64>() + 1;
    (n, a)
}

fn distinct(factors: &[i64]) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::with_capacity(factors.len());
    for &f in factors {
        if !out.contains(&f) {
            out.push(f);
        }
    }
    out
}

/// `EnumerableValue.SubsetEnumerator` (`EnumerableValue.java:124-192`): up to `k` indices in
/// `0..n`, from an LCG seeded with one `nextInt(n)` and incremented by one drawn prime.
pub(crate) struct SubsetEnumerator {
    n: i64,
    k: i32,
    i: i32,
    index: i64,
    a: i64,
    m: i64,
    c: i64,
}

impl SubsetEnumerator {
    /// `new SubsetEnumerator(k, n)`. For `n <= 0` the constructor returns before touching
    /// the RNG and leaves `k` at 0, so an empty set costs no draw and yields no element.
    pub(crate) fn new(ev: &mut Ev<'_>, k: i32, n: i32) -> SubsetEnumerator {
        if n <= 0 {
            return SubsetEnumerator { n: 0, k: 0, i: 0, index: 0, a: 0, m: 0, c: 0 };
        }
        let (m, a) = optimal_m_and_a(n);
        let rng = ev.rng();
        let index = i64::from(rng.next_int_bounded(n));
        let c = tlars_java::next_prime(rng);
        SubsetEnumerator { n: i64::from(n), k, i: 0, index, a, m, c }
    }

    pub(crate) fn has_next(&self) -> bool {
        self.i < self.k
    }

    /// `nextIndex()`: the LCG rejects any value at or above `n`. It terminates because the
    /// period is exactly `m >= n`, so every residue below `n` is reached.
    pub(crate) fn next_index(&mut self) -> i32 {
        if self.n <= 0 {
            self.i += 1;
            return 0;
        }
        loop {
            self.index = self.a.wrapping_mul(self.index).wrapping_add(self.c) % self.m;
            if self.index < self.n {
                break;
            }
        }
        self.i += 1;
        self.index as i32
    }
}

/// `new ValueVec(k)`: `getRandomSubset` allocates the result before it enumerates, so a
/// negative `k` fails with the JVM's `NegativeArraySizeException` and draws nothing.
fn value_vec(k: i32) -> EvalResult<Vec<Value>> {
    if k < 0 {
        return Err(EvalError::negative_array_size(k));
    }
    Ok(Vec::new())
}

/// `Enumerable.getRandomSubset(k)`, dispatched on the class as TLC dispatches it. The
/// result is an unnormalised `SetEnumValue`, so a `k` above the set's cardinality leaves
/// repeats in it until something normalises them away.
pub(crate) fn get_random_subset(ev: &mut Ev<'_>, set: &Value, k: i32) -> EvalResult<Value> {
    match set {
        // `IntervalValue.getRandomSubset` (`IntervalValue.java:320-331`): the index is
        // added to `low`, so the interval is never enumerated.
        Value::Interval(iv) => {
            let mut out = value_vec(k)?;
            let (lo, n) = (iv.lo, iv.size(ev)?);
            let mut e = SubsetEnumerator::new(ev, k, n);
            while e.has_next() {
                out.push(Value::Int(lo + e.next_index()));
            }
            Ok(Value::set_enum_of(out, false))
        }
        Value::SetEnum(s) => random_subset_of_set_enum(ev, s, k),
        Value::SetOfFcns(_) | Value::SetOfRcds(_) | Value::SetOfTuples(_) => random_subset_of_product(ev, set, k),
        // `EnumerableValue.getRandomSubset`: every other kind converts itself to a
        // `SetEnumValue` first, so `SUBSET S` and `{x \in S : P}` are enumerated and then
        // indexed, and their own `elements(int)` overrides never run.
        _ => match set.to_set_enum(ev)? {
            Some(s) => random_subset_of_set_enum(ev, &s, k),
            None => Err(EvalError::unimplemented("TLC's NullPointerException from an Enumerable that does not convert to a set".into())),
        },
    }
}

/// `SetEnumValue.getRandomSubset` with `SetEnumValue.elements(k)`
/// (`SetEnumValue.java:496-530`): normalise, then index the sorted elements.
fn random_subset_of_set_enum(ev: &mut Ev<'_>, s: &Arc<SetEnumValue>, k: i32) -> EvalResult<Value> {
    let mut out = value_vec(k)?;
    let n = super::order::normalized(ev, s)?.len() as i32;
    let mut e = SubsetEnumerator::new(ev, k, n);
    while e.has_next() {
        let index = e.next_index() as usize;
        let elems = super::order::normalized(ev, s)?;
        out.push(elems[index].clone());
    }
    Ok(Value::set_enum_of(out, false))
}

/// `SetOfFcnsOrRcdsValue.getRandomSubset` with `elements(k)`
/// (`SetOfFcnsOrRcdsValue.java:79-112`): one index read in the mixed radix of the
/// constituents' cardinalities picks an element without enumerating the product.
fn random_subset_of_product(ev: &mut Ev<'_>, set: &Value, k: i32) -> EvalResult<Value> {
    let mut out = value_vec(k)?;
    // `elements(int)` yields nothing for an empty product, whose constituents need not be
    // enumerable at all: `[Nat -> {}]`, `[n: Nat, m: {}]` and `Nat \X {}` are all `{}`.
    if set.is_empty(ev)? {
        return Ok(Value::set_enum_of(out, false));
    }
    let big = need_big_integer(ev, set)?;
    let product = Product::of(ev, set)?;
    if big {
        // `BigIntegerSubsetEnumerator`: its `rescaleBy` is built from `SetEnumValue.size()`,
        // which normalises the constituent, where the int enumerator reads `elems.size()`
        // without normalising.
        let mut weights = vec![0i128; product.sets.len()];
        let mut total: i128 = 1;
        for i in (0..product.sets.len()).rev() {
            weights[i] = total;
            let size = i128::from(super::order::normalized(ev, &product.sets[i])?.len() as i64);
            total = total
                .checked_mul(size)
                .ok_or_else(|| EvalError::unimplemented("a set of functions, records or tuples with more than 2^127 elements".into()))?;
        }
        let mut e = BigEnumerator::new(ev, k, total);
        while e.has_next() {
            let index = e.next_index();
            out.push(product.element_at_big(index, &weights));
        }
        return Ok(Value::set_enum_of(out, false));
    }
    let weights = product.int_weights();
    let n = set.size(ev)?;
    let mut e = SubsetEnumerator::new(ev, k, n);
    while e.has_next() {
        let index = e.next_index();
        out.push(product.element_at(index, &weights));
    }
    Ok(Value::set_enum_of(out, false))
}

/// `SetOfFcnsOrRcdsValue.BigIntegerSubsetEnumerator` (`SetOfFcnsOrRcdsValue.java:156-230`):
/// the same walk with a modulus that no longer fits an `int`. Its LCG has a fixed
/// multiplier, no rejection loop and one random term, so it costs a single `nextLong`
/// whatever `k` is, and consecutive indices are a fixed stride apart.
struct BigEnumerator {
    k: i32,
    i: i32,
    a: i128,
    sz: i128,
}

impl BigEnumerator {
    fn new(ev: &mut Ev<'_>, k: i32, sz: i128) -> BigEnumerator {
        // `Math.abs(nextLong())`, which leaves `Long.MIN_VALUE` negative.
        let a = i128::from(ev.rng().next_long().wrapping_abs());
        BigEnumerator { k, i: 0, a, sz }
    }

    fn has_next(&self) -> bool {
        self.i < self.k
    }

    /// `((x * i) + a) mod sz` with `x = 2^63 - 25`. `BigInteger.mod` is never negative,
    /// which matters for the one `a` that `Math.abs` leaves negative.
    fn next_index(&mut self) -> i128 {
        const X: i128 = i64::MAX as i128 - 24;
        let index = X * i128::from(self.i) + self.a;
        self.i += 1;
        index.rem_euclid(self.sz)
    }
}

/// `needBigInteger()`: whether the product of the constituents' cardinalities leaves the
/// `int` range. `SetOfFcnsValue` answers the empty and singleton co-domain cases first
/// (`SetOfFcnsValue.java:271-289`), the other two only the empty one.
fn need_big_integer(ev: &mut Ev<'_>, set: &Value) -> EvalResult<bool> {
    let radixes: Vec<i64> = match set {
        Value::SetOfFcns(s) => {
            let (domain, range) = (s.domain.clone(), s.range.clone());
            if domain.is_empty(ev)? || range.is_empty(ev)? {
                return Ok(false);
            }
            let rsz = range.size(ev)?;
            if rsz == 1 {
                return Ok(false);
            }
            let dsz = domain.size(ev)?;
            vec![i64::from(rsz); dsz as usize]
        }
        Value::SetOfRcds(_) | Value::SetOfTuples(_) => {
            if set.is_empty(ev)? {
                return Ok(false);
            }
            let sets = match set {
                Value::SetOfRcds(s) => s.sets.to_vec(),
                Value::SetOfTuples(s) => s.sets.to_vec(),
                _ => unreachable!("matched above"),
            };
            let mut radixes = Vec::with_capacity(sets.len());
            for component in &sets {
                radixes.push(i64::from(component.size(ev)?));
            }
            radixes
        }
        _ => unreachable!("only the three product kinds reach needBigInteger"),
    };
    let mut sz: i64 = 1;
    for radix in radixes {
        sz *= radix;
        if sz < i64::from(i32::MIN) || sz > i64::from(i32::MAX) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `SetOfFcnsOrRcdsValue.Product`: the constituent sets from the most to the least
/// significant digit of the index, and how one value per constituent makes an element.
struct Product {
    /// `constituents()`. `[S -> T]` repeats the co-domain once per element of the domain,
    /// so every digit of a function set has the same radix however large `S` is.
    sets: Vec<Arc<SetEnumValue>>,
    shape: Shape,
}

/// What the digits are assembled into (`elementOf`), one variant per subclass's `Product`.
enum Shape {
    /// `FcnProduct`: the normalised domain the result function is built over.
    Fcn(Arc<SetEnumValue>),
    /// `RcdProduct`: the field names, already sorted.
    Rcd(Box<[Atom]>),
    /// `TupleProduct`.
    Tuple,
}

impl Product {
    fn of(ev: &mut Ev<'_>, set: &Value) -> EvalResult<Product> {
        match set {
            // `FcnProduct` normalises the domain, whose elements become the result
            // function's domain, and leaves the co-domain as it found it.
            Value::SetOfFcns(s) => {
                let (domain, range) = (s.domain.clone(), s.range.clone());
                let domain = as_set_enum(ev, &domain)?;
                super::order::normalized(ev, &domain)?;
                let range = as_set_enum(ev, &range)?;
                let sets = vec![range; domain.snapshot().len()];
                Ok(Product { sets, shape: Shape::Fcn(domain) })
            }
            Value::SetOfRcds(s) => {
                let names = s.names.clone();
                let sets = constituents(ev, &s.sets)?;
                Ok(Product { sets, shape: Shape::Rcd(names) })
            }
            Value::SetOfTuples(s) => {
                let sets = constituents(ev, &s.sets)?;
                Ok(Product { sets, shape: Shape::Tuple })
            }
            _ => unreachable!("only the three product kinds have a Product"),
        }
    }

    /// `SubsetEnumerator.elementAt(idx)` (`SetOfFcnsOrRcdsValue.java:145-155`): the digits
    /// of `idx` in mixed radix, read off each constituent's *current* elements, which are
    /// the sorted ones only where the constituent happens to be normalised.
    fn element_at(&self, index: i32, weights: &[i64]) -> Value {
        let values = self
            .sets
            .iter()
            .zip(weights)
            .map(|(set, &weight)| {
                let elems = set.snapshot();
                elems[((i64::from(index) / weight) % elems.len() as i64) as usize].clone()
            })
            .collect();
        self.element_of(values)
    }

    /// `BigIntegerSubsetEnumerator.elementAt(idx)` (`SetOfFcnsOrRcdsValue.java:222-230`):
    /// the weights come from `size()` but the radix of each digit is still `elems.size()`.
    fn element_at_big(&self, index: i128, weights: &[i128]) -> Value {
        let values = self
            .sets
            .iter()
            .zip(weights)
            .map(|(set, &weight)| {
                let elems = set.snapshot();
                elems[((index / weight) % elems.len() as i128) as usize].clone()
            })
            .collect();
        self.element_of(values)
    }

    /// `rescaleBy` of the `int` enumerator: each digit's weight, accumulated from the least
    /// significant end with `elems.size()` (the constituent's current elements, duplicates
    /// included) as its radix.
    fn int_weights(&self) -> Vec<i64> {
        let mut weights = vec![1i64; self.sets.len()];
        let mut n = 1i64;
        for i in (0..self.sets.len()).rev() {
            weights[i] = n;
            n = n.wrapping_mul(self.sets[i].snapshot().len() as i64);
        }
        weights
    }

    fn element_of(&self, values: Vec<Value>) -> Value {
        match &self.shape {
            Shape::Fcn(domain) => Value::FcnRcd(Value::fcn_rcd_arc(domain.snapshot().to_vec(), values, true)),
            // `new RecordValue(names, fields, false)`: the names are sorted already, so the
            // flag only decides whether the record reports itself normalised.
            Shape::Rcd(names) => Value::Record(Value::record_arc(names.to_vec(), values, false)),
            Shape::Tuple => Value::tuple(values),
        }
    }
}

/// `(SetEnumValue) v.toSetEnum()`, which the `Product` constructors cast unchecked.
fn as_set_enum(ev: &mut Ev<'_>, v: &Value) -> EvalResult<Arc<SetEnumValue>> {
    match v.to_set_enum(ev)? {
        Some(s) => Ok(s),
        None => Err(EvalError::class_cast(v.java_class(), "SetEnumValue")),
    }
}

fn constituents(ev: &mut Ev<'_>, sets: &[Value]) -> EvalResult<Vec<Arc<SetEnumValue>>> {
    let mut out = Vec::with_capacity(sets.len());
    for set in sets {
        out.push(as_set_enum(ev, set)?);
    }
    Ok(out)
}

/// `SubsetValue.getRandomSetOfSubsets(numOfPicks, probability)`
/// (`SubsetValue.java:491-505`) over the `CoinTossingSubsetEnumerator`
/// (`SubsetValue.java:864-911`): each pick tosses one coin per element of `S`, so the cost
/// is `numOfPicks * Cardinality(S)` draws and the result holds at most `numOfPicks`
/// *distinct* subsets.
///
/// Java collects the picks in a `HashSet<Value>` and then copies it into the result's
/// element array, so the order the duplicates are removed in is the hash order of
/// `Value.hashCode()`, which is the value's fingerprint folded to 32 bits. The map here is
/// keyed by the whole 64-bit fingerprint, so two picks are the same entry exactly when
/// their fingerprints agree; two values whose fingerprints collide would be one entry here
/// and two in Java, which is the same bound TLC's own `FPSet` runs under.
pub(crate) fn get_random_set_of_subsets(ev: &mut Ev<'_>, set: &Value, picks: i32, probability: f64) -> EvalResult<Value> {
    let elems = as_set_enum(ev, set)?;
    super::order::normalized(ev, &elems)?;
    // `new HashSet<>(estimated)`, which is `new HashMap<>(estimated)`: the initial capacity
    // decides the first table size and so the iteration order of what fits in it.
    let estimated = (f64::from(picks) * probability) as usize;
    let mut sets: tlars_java::JavaHashMap<crate::fp64::Fp, Value> = tlars_java::JavaHashMap::with_capacity(estimated);
    for _ in 0..picks {
        let mut vals = Vec::new();
        let count = elems.snapshot().len();
        for i in 0..count {
            // `nextDouble() < probability`, so a probability of 0 (and NaN) never adds and
            // one of 1 always does.
            if ev.rng().next_double() < probability {
                vals.push(elems.snapshot()[i].clone());
            }
        }
        let pick = Value::set_enum_of(vals, false);
        let fp = pick.fingerprint(ev, ev.tool().fp64.new_fp())?;
        sets.put(fp, hash_code(fp), pick, |a, b| a == b);
    }
    Ok(Value::set_enum_of(sets.iter().map(|(_, v)| v.clone()).collect(), false))
}

/// `Value.hashCode()` (`Value.java:296-307`): the fingerprint's two halves xored.
fn hash_code(fp: crate::fp64::Fp) -> i32 {
    let raw = fp.raw() as i64;
    ((raw >> 32) as i32) ^ (raw as i32)
}
