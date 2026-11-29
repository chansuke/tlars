//! `MVPerm` / `MVPerms`: SYMMETRY as a closed permutation group over model-value indices.

use crate::error::EvalResult;
use crate::eval::Ev;
use crate::value::{ModelValue, Value};
use tlars_sany::Atom;

/// `MVPerm` (`MVPerm.java`): one slot per model value in creation order, holding the model
/// value it maps to. A slot stays empty where the permutation fixes the value, so `size()`
/// counts the moved ones and a permutation of size 0 is dropped.
pub(crate) struct MvPerm {
    elems: Box<[Option<ModelValue>]>,
    count: usize,
}

/// `ModelValue.equals`, which `MVPerm`'s `put` and `equals` compare with: two
/// differently-typed model values are an error, not an answer.
fn same(ev: &mut Ev<'_>, a: ModelValue, b: ModelValue) -> EvalResult<bool> {
    Value::Model(a).tlc_equals(ev, &Value::Model(b))
}

impl MvPerm {
    fn empty(model_values: usize) -> MvPerm {
        MvPerm { elems: vec![None; model_values].into_boxed_slice(), count: 0 }
    }

    /// `MVPerm.get(k)`: the image of `k`, or `None` where the permutation fixes it (TLC's
    /// `null`, which `ModelValue.permute` turns back into the value itself).
    ///
    /// `Err` is the `ArrayIndexOutOfBoundsException` of a model value created after the
    /// permutations were sized, which is what `TLCExt!TLCModelValue` does outside constant
    /// processing. `ModelValue.add`'s own comment calls that bogus behaviour.
    pub(crate) fn get(&self, k: ModelValue) -> EvalResult<Option<ModelValue>> {
        match self.elems.get(k.index as usize) {
            Some(slot) => Ok(*slot),
            None => Err(crate::error::EvalError::index_out_of_bounds(k.index as usize, self.elems.len())),
        }
    }

    pub(crate) fn size(&self) -> usize {
        self.count
    }

    /// The model values that existed when the group was sized, which `get` accepts.
    pub(crate) fn slots(&self) -> usize {
        self.elems.len()
    }

    /// `MVPerm.put(k, elem)`: the first mapping for a slot wins, and a value mapped to
    /// itself is not recorded.
    fn put(&mut self, ev: &mut Ev<'_>, k: ModelValue, elem: ModelValue) -> EvalResult<()> {
        if !same(ev, k, elem)? && self.elems[k.index as usize].is_none() {
            self.elems[k.index as usize] = Some(elem);
            self.count += 1;
        }
        Ok(())
    }

    /// The private `put(int, ModelValue)` `compose` uses.
    fn put_at(&mut self, i: usize, elem: Option<ModelValue>) {
        if self.elems[i].is_none()
            && let Some(elem) = elem
        {
            self.elems[i] = Some(elem);
            self.count += 1;
        }
    }

    /// `MVPerm.compose(perm)` (`MVPerm.java:78-96`).
    fn compose(&self, ev: &mut Ev<'_>, other: &MvPerm, model_values: &[ModelValue]) -> EvalResult<MvPerm> {
        let mut res = MvPerm::empty(self.elems.len());
        for (i, slot) in self.elems.iter().enumerate() {
            match *slot {
                None => res.put_at(i, other.elems[i]),
                Some(mv) => match other.elems[mv.index as usize] {
                    None => res.put_at(i, Some(mv)),
                    Some(mv1) if !same(ev, model_values[i], mv1)? => res.put_at(i, Some(mv1)),
                    Some(_) => {}
                },
            }
        }
        Ok(res)
    }

    /// `MVPerm.equals`, which the `util.Set` of the group de-duplicates with.
    fn same_as(&self, ev: &mut Ev<'_>, other: &MvPerm) -> EvalResult<bool> {
        for (a, b) in self.elems.iter().zip(other.elems.iter()) {
            let equal = match (a, b) {
                (None, None) => true,
                (Some(x), Some(y)) => same(ev, *x, *y)?,
                _ => false,
            };
            if !equal {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// `MVPerm.getAllModelValues()`: the images this permutation holds, in slot order.
    pub(crate) fn images(&self) -> impl Iterator<Item = ModelValue> + use<'_> {
        self.elems.iter().filter_map(|v| *v)
    }
}

/// One generator of the group: the `(domain, range)` pairs of a symmetry function, in the
/// order `MVPerms.permutationSubgroup` reads them off the function record.
pub(crate) struct Generator {
    pub(crate) pairs: Vec<(ModelValue, ModelValue)>,
}

/// `MVPerms.permutationSubgroup` (`MVPerms.java:19-70`): the generators, de-duplicated and
/// with the identity dropped, then closed under composition. The result is in `permVec`
/// order, which is the generators as they were met followed by the compositions as they
/// were found.
pub(crate) fn permutation_group(ev: &mut Ev<'_>, generators: &[Generator], model_values: &[ModelValue]) -> EvalResult<Vec<MvPerm>> {
    let mut perms: Vec<MvPerm> = Vec::new();
    for g in generators {
        let mut perm = MvPerm::empty(model_values.len());
        for &(dval, rval) in &g.pairs {
            perm.put(ev, dval, rval)?;
        }
        if perm.size() > 0 && !contains(ev, &perms, &perm)? {
            perms.push(perm);
        }
    }
    // Close the group: compose every generator with everything found since the last round.
    let gsz = perms.len();
    let mut sz0 = 0;
    loop {
        let sz1 = perms.len();
        for i in 0..gsz {
            for j in sz0..sz1 {
                let perm = perms[i].compose(ev, &perms[j], model_values)?;
                if perm.size() > 0 && !contains(ev, &perms, &perm)? {
                    perms.push(perm);
                }
            }
        }
        if sz1 == perms.len() {
            break;
        }
        sz0 = sz1;
    }
    Ok(perms)
}

fn contains(ev: &mut Ev<'_>, perms: &[MvPerm], perm: &MvPerm) -> EvalResult<bool> {
    for p in perms {
        if p.same_as(ev, perm)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether every model value the group moves, and every image it moves one to, is untyped.
/// Then a permutation keeps each value's [`Shape`], which [`SetOrbit`] relies on.
pub(crate) fn moves_only_untyped(perms: &[MvPerm], model_values: &[ModelValue]) -> bool {
    perms.iter().all(|p| {
        p.elems.iter().zip(model_values).all(|(slot, mv)| match slot {
            Some(img) => mv.ty.is_none() && img.ty.is_none(),
            None => true,
        })
    })
}

/// What `compareTo` can meet in a value whose comparisons are known not to fail: the class
/// of each scalar, the type of each model value, and the normalised field names of each
/// record. A permutation of a group that moves only untyped model values keeps it.
#[derive(PartialEq, Eq)]
enum Shape {
    Bool,
    Int,
    Str,
    Model(Option<u8>),
    Record(Box<[Atom]>, Box<[Shape]>),
    Tuple(Box<[Shape]>),
}

impl Shape {
    /// The shape of `v`, met in the order `permute` meets it: a record is normalised
    /// before its fields, as `RecordValue.permute` does. `None` where `permute` could fail
    /// or for a class the shortcut does not cover; the caller then takes TLC's path, which
    /// runs into any such failure itself.
    fn of(ev: &mut Ev<'_>, v: &Value, slots: usize) -> Option<Shape> {
        Some(match v {
            Value::Bool(_) => Shape::Bool,
            Value::Int(_) => Shape::Int,
            Value::Str(_) => Shape::Str,
            // `MVPerm.get` fails for a model value created after the group was sized.
            Value::Model(mv) if (mv.index as usize) < slots => Shape::Model(mv.ty),
            Value::Record(r) => {
                let (names, values) = crate::value::order::record_normalized(ev, r).ok()?;
                let fields = values.iter().map(|v| Shape::of(ev, v, slots)).collect::<Option<Box<[Shape]>>>()?;
                Shape::Record(names.into(), fields)
            }
            Value::Tuple(t) => Shape::Tuple(t.elems.iter().map(|v| Shape::of(ev, v, slots)).collect::<Option<_>>()?),
            _ => return None,
        })
    }

    /// Whether `compareTo` between a value of shape `a` and one of shape `b` cannot fail.
    /// Records and tuples are compared position by position only when their names or
    /// lengths agree, and then every position must be safe, wherever the first difference
    /// falls.
    fn comparable(a: &Shape, b: &Shape) -> bool {
        use Shape::*;
        let all = |x: &[Shape], y: &[Shape]| x.iter().zip(y).all(|(x, y)| Shape::comparable(x, y));
        match (a, b) {
            (Bool, Bool) | (Int, Int) | (Str, Str) => true,
            // `ModelValue.compareTo`: an untyped model value compares with any model value
            // and sorts below every scalar; a typed one only meets its own type.
            (Model(None), Model(_)) | (Model(_), Model(None)) => true,
            (Model(Some(x)), Model(Some(y))) => x == y,
            (Model(None), Bool | Int | Str) | (Bool | Int | Str, Model(None)) => true,
            (Record(na, va), Record(nb, vb)) => na != nb || all(va, vb),
            (Tuple(xa), Tuple(xb)) => xa.len() != xb.len() || all(xa, xb),
            _ => false,
        }
    }
}

/// A set-valued variable whose permutations can be compared with the smallest state found
/// so far without building them. Every element has a [`Shape`] and every two shapes are
/// [`Shape::comparable`], so neither `permute` nor `compareTo` can fail on any image of the
/// set, and TLC's `normalize()` of the permuted set followed by `compareTo` has one
/// possible outcome: the lexicographic order of the two sorted element lists. That order is
/// found by taking the permuted elements smallest first, which stops at the first element
/// that differs instead of sorting them all.
pub(crate) struct SetOrbit {
    set: std::sync::Arc<crate::value::SetEnumValue>,
    heap: Vec<u32>,
}

impl SetOrbit {
    /// `Some` when `own` qualifies. The elements are visited as `permute` visits them, so
    /// the records they hold are normalised as TLC's first permutation would; `own` itself
    /// is normalised only once no comparison can fail.
    pub(crate) fn new(ev: &mut Ev<'_>, own: &Value, slots: usize) -> EvalResult<Option<SetOrbit>> {
        let Value::SetEnum(set) = own else { return Ok(None) };
        let mut shapes: Vec<Shape> = Vec::new();
        for e in set.snapshot() {
            let Some(shape) = Shape::of(ev, e, slots) else { return Ok(None) };
            if !shapes.contains(&shape) {
                if !shapes.iter().chain(std::iter::once(&shape)).all(|s| Shape::comparable(s, &shape)) {
                    return Ok(None);
                }
                shapes.push(shape);
            }
        }
        crate::value::order::normalized(ev, set)?;
        Ok(Some(SetOrbit { set: set.clone(), heap: Vec::new() }))
    }

    /// `perm(own).compareTo(other)` for a normalised `other` from the same orbit.
    pub(crate) fn compare(&mut self, perm: &MvPerm, other: &[Value]) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        let src = self.set.snapshot();
        if src.len() != other.len() {
            return src.len().cmp(&other.len());
        }
        let heap = &mut self.heap;
        heap.clear();
        heap.extend(0..src.len() as u32);
        for i in (0..heap.len() / 2).rev() {
            sift_down(perm, src, heap, i);
        }
        for expected in other {
            let c = shaped_compare(&src[heap[0] as usize], Some(perm), expected, None);
            if c != Ordering::Equal {
                return c;
            }
            let last = heap.len() - 1;
            heap.swap(0, last);
            heap.pop();
            sift_down(perm, src, heap, 0);
        }
        Ordering::Equal
    }
}

/// Restore the min-heap of permuted elements below `i`.
fn sift_down(perm: &MvPerm, src: &[Value], heap: &mut [u32], mut i: usize) {
    loop {
        let (l, r) = (2 * i + 1, 2 * i + 2);
        let mut least = i;
        for c in [l, r] {
            if c < heap.len() && shaped_compare(&src[heap[c] as usize], Some(perm), &src[heap[least] as usize], Some(perm)).is_lt() {
                least = c;
            }
        }
        if least == i {
            return;
        }
        heap.swap(i, least);
        i = least;
    }
}

/// `compareTo` of `px(x)` and `py(y)` for values of comparable [`Shape`]s, applying the
/// permutations on the fly: the same answers `tlc_compare` gives on the permuted values.
/// Every record in the orbit is normalised: [`Shape::of`] normalised the set's own, and
/// `permute` builds its images normalised.
fn shaped_compare(x: &Value, px: Option<&MvPerm>, y: &Value, py: Option<&MvPerm>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let image = |mv: ModelValue, p: Option<&MvPerm>| p.and_then(|p| p.elems[mv.index as usize]).unwrap_or(mv);
    match (x, y) {
        (Value::Model(a), Value::Model(b)) => image(*a, px).name.tok().cmp(&image(*b, py).name.tok()),
        (Value::Model(_), _) => Ordering::Less,
        (_, Value::Model(_)) => Ordering::Greater,
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        (Value::Int(a), Value::Int(b)) => a.cmp(b),
        (Value::Str(a), Value::Str(b)) => a.tok().cmp(&b.tok()),
        (Value::Record(a), Value::Record(b)) => {
            debug_assert!(a.norm.get().is_some() && b.norm.get().is_some(), "an orbit record is normalised");
            let (an, av) = a.snapshot();
            let (bn, bv) = b.snapshot();
            if an.len() != bn.len() {
                return an.len().cmp(&bn.len());
            }
            for (x, y) in an.iter().zip(bn.iter()) {
                let c = x.tok().cmp(&y.tok());
                if c != Ordering::Equal {
                    return c;
                }
            }
            for (x, y) in av.iter().zip(bv.iter()) {
                let c = shaped_compare(x, px, y, py);
                if c != Ordering::Equal {
                    return c;
                }
            }
            Ordering::Equal
        }
        (Value::Tuple(a), Value::Tuple(b)) => {
            if a.elems.len() != b.elems.len() {
                return a.elems.len().cmp(&b.elems.len());
            }
            for (x, y) in a.elems.iter().zip(b.elems.iter()) {
                let c = shaped_compare(x, px, y, py);
                if c != Ordering::Equal {
                    return c;
                }
            }
            Ordering::Equal
        }
        _ => unreachable!("SetOrbit admits only comparable shapes"),
    }
}
