//! `tlc2.tool.coverage`: the `CostModel` that `-coverage` counts evaluations into, and its
//! report (2201 to 2221).
//!
//! `CostModelCreator` walks each action's predicate with SANY's `walkGraph`, which follows
//! every operator application into the definition it applies, so the model is the
//! predicate's expansion: one `OpApplNodeWrapper` per application on each path, keyed by
//! the application node. Evaluation carries a handle into the model alongside the context
//! (`cm.get(expr)` steps to a child, `getAndIncrement` counts it), so each path counts on
//! its own wrapper. The model is built once before the search and is then read-only apart
//! from its counters.

use crate::cost::CmId;
use crate::ctx::{Binding, Ctx};
use crate::error::{EvalError, EvalResult};
use crate::eval::Ev;
use crate::eval::expr::{Builtin, Resolved};
use crate::state::StateRef;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use tlars_java::sync::Mutex;
use tlars_msg::{Ec, Report};
use tlars_sany::graph::{ExprId, ExprNode, ExprOrOpArg, Loc, OpDefId, SemanticGraph, SymbolRef};

/// `ActionWrapper.Relation`: which message an action's line is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Relation {
    Init,
    Next,
    Prop,
    Constraint,
}

enum Kind {
    /// `ActionWrapper`: the root of one action's model.
    Action {
        relation: Relation,
        /// `printLocation()`.
        label: String,
        /// `substs`, a map keyed by `Subst`. The operators of one INSTANCE share their
        /// `Subst`s and no two `Subst`s share an expression, so the expression is the key.
        substs: Box<[(ExprId, CmId)]>,
    },
    /// `OpApplNodeWrapper`, or `UnchangedOpApplNodeWrapper` when `unchanged`.
    Appl {
        expr: ExprId,
        /// `getRoot()`: the action this wrapper was built under.
        root: CmId,
        unchanged: bool,
        primed: bool,
        recursive: Option<CmId>,
        lets: Box<[(ExprId, CmId)]>,
    },
}

struct Node {
    kind: Kind,
    /// `children`, a `LinkedHashMap` keyed by the application node.
    children: Box<[(ExprId, CmId)]>,
    stats: AtomicU64,
    secondary: AtomicU64,
}

/// The `CostModel` of every action, invariant and constraint, and the distinct-value counts
/// of the variables.
pub(crate) struct CostModel {
    nodes: Box<[Node]>,
    /// The `Action.cm` of each initial predicate, next-state action, invariant (none for an
    /// internal one), action constraint, state constraint, implied initial predicate and
    /// implied action, in the tool's order.
    pub(crate) init: Box<[CmId]>,
    pub(crate) next: Box<[CmId]>,
    pub(crate) invariants: Box<[CmId]>,
    pub(crate) action_constraints: Box<[CmId]>,
    pub(crate) model_constraints: Box<[CmId]>,
    pub(crate) implied_inits: Box<[CmId]>,
    pub(crate) implied_actions: Box<[CmId]>,
    /// `OpDeclNode.setCountDistinct(new SyncedHyperLogLog(10))`, by variable slot.
    variables: Box<[HyperLogLog]>,
    /// `OpApplNodeWrapper.seen`: the lookups already reported as a mismatch.
    mismatches: Mutex<BTreeSet<(CmId, ExprId)>>,
}

impl CostModel {
    fn node(&self, cm: CmId) -> Option<&Node> {
        cm.index().map(|i| &self.nodes[i])
    }

    fn find(children: &[(ExprId, CmId)], e: ExprId) -> Option<CmId> {
        children.iter().find(|(k, _)| *k == e).map(|&(_, c)| c)
    }

    /// `CostModel.get(eon)`. A lookup the model has no node for reports the mismatch once per
    /// wrapper and expression (2776, unless `-nowarning`) and counts into the wrapper itself.
    pub(crate) fn get(&self, cm: CmId, eon: ExprId, graph: &SemanticGraph, out: &dyn Report, warn: bool) -> CmId {
        let Some(node) = self.node(cm) else { return cm };
        match &node.kind {
            Kind::Action { .. } => {
                let key = match graph.expr(eon) {
                    ExprNode::SubstIn { body, .. } | ExprNode::LetIn { body, .. } => *body,
                    _ => eon,
                };
                Self::find(&node.children, key).unwrap_or(cm)
            }
            Kind::Appl { expr, recursive, lets, .. } => {
                if eon == *expr || !matches!(graph.expr(eon), ExprNode::OpAppl { .. }) {
                    return cm;
                }
                if let Some(c) = Self::find(&node.children, eon) {
                    return c;
                }
                if let Some(c) = recursive.and_then(|r| self.node(r)).and_then(|r| Self::find(&r.children, eon)) {
                    return c;
                }
                if let Some(c) = Self::find(lets, eon) {
                    return c;
                }
                if warn && self.mismatches.lock().insert((cm, eon)) {
                    out.message(Ec::TLC_COVERAGE_MISMATCH, &[&graph.expr_tlc_text(eon), &graph.expr_tlc_text(*expr)]);
                }
                cm
            }
        }
    }

    /// `getRoot()`.
    pub(crate) fn root(&self, cm: CmId) -> CmId {
        match self.node(cm).map(|n| &n.kind) {
            Some(Kind::Appl { root, .. }) => *root,
            _ => cm,
        }
    }

    /// `getSubst(subst)`: the wrapper of the substituted expression, through the root.
    pub(crate) fn subst(&self, cm: CmId, expr: ExprId) -> CmId {
        let root = self.root(cm);
        match self.node(root).map(|n| &n.kind) {
            Some(Kind::Action { substs, .. }) => Self::find(substs, expr).unwrap_or(CmId::DO_NOT_RECORD),
            _ => root,
        }
    }

    /// `incInvocations(n)`.
    pub(crate) fn add(&self, cm: CmId, n: u64) {
        if let Some(node) = self.node(cm) {
            node.stats.fetch_add(n, Ordering::Relaxed);
        }
    }
    /// `incSecondary(n)`.
    pub(crate) fn add_secondary(&self, cm: CmId, n: u64) {
        if let Some(node) = self.node(cm) {
            node.secondary.fetch_add(n, Ordering::Relaxed);
        }
    }
    /// `getPrimary()` (`-1` for `DO_NOT_RECORD`).
    pub(crate) fn primary(&self, cm: CmId) -> i64 {
        self.node(cm).map_or(-1, |n| n.stats.load(Ordering::Relaxed) as i64)
    }
    /// `getSecondary()`.
    pub(crate) fn secondary(&self, cm: CmId) -> i64 {
        self.node(cm).map_or(-1, |n| n.secondary.load(Ordering::Relaxed) as i64)
    }
    /// `getChild()`: the first child, or the node itself.
    pub(crate) fn child(&self, cm: CmId) -> CmId {
        self.node(cm).and_then(|n| n.children.first()).map_or(cm, |&(_, c)| c)
    }

    /// `getCountDistinct().count()` of the variable in `slot`.
    pub(crate) fn variable_count(&self, slot: usize) -> i64 {
        self.variables[slot].count()
    }

    /// `odn.count(value)` for each variable of a new state (`Worker.addElement`).
    pub(crate) fn count_variable(&self, slot: usize, fp: u64) {
        self.variables[slot].add(fp);
    }

    /// `CostModelCreator.report(tool, startTime)`.
    pub(crate) fn report(&self, tool: &crate::tool::Tool, out: &dyn Report, overhead: bool) {
        let graph = tool.graph();
        let interner = graph.interner();
        out.message(Ec::TLC_COVERAGE_START, &[]);
        for (slot, &decl) in tool.vars().decls.iter().enumerate() {
            let d = graph.decl(decl);
            let count = self.variables[slot].count();
            out.message(Ec::TLC_COVERAGE_VAR, &[&interner.text(d.name), &d.loc.tlc_text(interner), &count.to_string()]);
        }
        for &cm in self.init.iter() {
            self.report_action(cm, graph, out);
        }
        // Next-state actions by location: a `TreeSet` on the predicate's location keeps the
        // first of the actions that share one, and each model is reported once.
        let mut sorted: Vec<(usize, Loc)> = Vec::new();
        for (i, a) in tool.actions().iter().enumerate() {
            let loc = graph.loc(a.located_at());
            if !sorted.iter().any(|(_, l)| compare_locations(l, &loc).is_eq()) {
                sorted.push((i, loc));
            }
        }
        sorted.sort_by(|(_, a), (_, b)| compare_locations(a, b));
        let mut reported = BTreeSet::new();
        for (i, _) in sorted {
            let cm = self.next[i];
            if reported.insert(cm) {
                self.report_action(cm, graph, out);
            }
        }
        for &cm in self.invariants.iter().chain(&*self.action_constraints).chain(&*self.model_constraints) {
            if cm != CmId::DO_NOT_RECORD {
                self.report_action(cm, graph, out);
            }
        }
        for &cm in self.implied_inits.iter().chain(&*self.implied_actions) {
            self.report_action(cm, graph, out);
        }
        out.message(if overhead { Ec::TLC_COVERAGE_END_OVERHEAD } else { Ec::TLC_COVERAGE_END }, &[]);
    }

    /// `ActionWrapper.report()`.
    fn report_action(&self, cm: CmId, graph: &SemanticGraph, out: &dyn Report) {
        let node = self.node(cm).expect("an action has a model");
        let Kind::Action { relation, label, .. } = &node.kind else { unreachable!("an action's model is an ActionWrapper") };
        let eval = node.stats.load(Ordering::Relaxed);
        let secondary = node.secondary.load(Ordering::Relaxed);
        match relation {
            Relation::Prop => out.message(Ec::TLC_COVERAGE_PROPERTY, &[label]),
            Relation::Init => out.message(Ec::TLC_COVERAGE_INIT, &[label, &eval.to_string(), &(eval + secondary).to_string()]),
            Relation::Constraint => {
                out.message(Ec::TLC_COVERAGE_CONSTRAINT, &[label, &secondary.to_string(), &(eval + secondary).to_string()])
            }
            Relation::Next => out.message(Ec::TLC_COVERAGE_NEXT, &[label, &secondary.to_string(), &eval.to_string()]),
        }
        let mut printer = Printer { model: self, graph, out, snapshots: BTreeMap::new() };
        for &(_, child) in node.children.iter() {
            printer.print(child, 0, true);
        }
    }
}

/// `Location.compareTo`: module name by intern token, then the four positions.
fn compare_locations(a: &Loc, b: &Loc) -> std::cmp::Ordering {
    let tok = |l: &Loc| l.module.map_or(-1, |m| m.tok());
    (tok(a), a.begin_line, a.begin_col, a.end_line, a.end_col).cmp(&(tok(b), b.begin_line, b.begin_col, b.end_line, b.end_col))
}

/// `Location.equals`/`hashCode`, which `OpApplNodeWrapper`'s equality is.
type LocKey = (i32, i32, i32, i32, i32);

fn loc_key(l: &Loc) -> LocKey {
    (l.module.map_or(-1, |m| m.tok()), l.begin_line, l.begin_col, l.end_line, l.end_col)
}

/// `OpApplNodeWrapper.Pair`.
type Pair = (u64, u64);

/// `Objects.hash(primary, secondary)`.
fn pair_hash(p: &Pair) -> i32 {
    let long = |v: u64| (v ^ (v >> 32)) as i32;
    31i32.wrapping_mul(31i32.wrapping_add(long(p.0))).wrapping_add(long(p.1))
}

/// A `HashSet<Pair>` in Java's iteration order.
type PairSet = tlars_java::JavaHashMap<Pair, ()>;

fn pair_set() -> PairSet {
    tlars_java::JavaHashMap::new()
}

fn pair_add(set: &mut PairSet, p: Pair) {
    set.put(p, pair_hash(&p), (), |a, b| a == b);
}

/// The printing half of `OpApplNodeWrapper`: `print`, `collectChildren` and the snapshots
/// (`snapshotEvalCount`, `snapshotSecondCount`, `childCounts`) a `FRESH` pass takes.
struct Printer<'a> {
    model: &'a CostModel,
    graph: &'a SemanticGraph,
    out: &'a dyn Report,
    snapshots: BTreeMap<CmId, (Pair, PairSet)>,
}

impl Printer<'_> {
    fn live(&self, cm: CmId) -> Pair {
        let n = self.model.node(cm).expect("a wrapper");
        (n.stats.load(Ordering::Relaxed), n.secondary.load(Ordering::Relaxed))
    }
    fn counts(&self, cm: CmId, fresh: bool) -> Pair {
        if fresh { self.live(cm) } else { self.snapshots.get(&cm).map_or((0, 0), |s| s.0) }
    }
    fn appl(&self, cm: CmId) -> (bool, bool) {
        match &self.model.node(cm).expect("a wrapper").kind {
            Kind::Appl { unchanged, primed, .. } => (*unchanged, *primed || *unchanged),
            Kind::Action { .. } => unreachable!("an ActionWrapper is never a child"),
        }
    }
    fn children(&self, cm: CmId) -> &[(ExprId, CmId)] {
        &self.model.node(cm).expect("a wrapper").children
    }

    /// `collectChildren(result, c)`.
    fn collect_children(&mut self, cm: CmId, result: &mut PairSet, fresh: bool) {
        let children: Vec<CmId> = self.children(cm).iter().map(|&(_, c)| c).collect();
        for child in children {
            self.collect_and_freeze(child, result, fresh);
        }
    }

    /// `collectAndFreezeEvalCounts(result, c)`.
    fn collect_and_freeze(&mut self, cm: CmId, result: &mut PairSet, fresh: bool) {
        if fresh {
            let snapshot = self.live(cm);
            let (_, primed) = self.appl(cm);
            let mut child_counts = pair_set();
            if snapshot.0 > 0 || snapshot.1 > 0 || primed {
                pair_add(&mut child_counts, snapshot);
            }
            self.collect_children(cm, &mut child_counts, fresh);
            self.snapshots.insert(cm, (snapshot, child_counts));
        }
        if let Some((_, child_counts)) = self.snapshots.get(&cm) {
            for (p, _) in child_counts.iter() {
                pair_add(result, *p);
            }
        }
    }

    /// `print(level, fresh)`, and `UnchangedOpApplNodeWrapper.print`.
    fn print(&mut self, cm: CmId, level: usize, fresh: bool) {
        let (unchanged, primed) = self.appl(cm);
        let mut collected = pair_set();
        self.collect_children(cm, &mut collected, fresh);
        if unchanged {
            collected.remove(&(0, 0), pair_hash(&(0, 0)), |a, b| a == b);
            match collected.iter().next() {
                None => self.print_self(cm, level),
                Some((p, _)) => {
                    let count = self.live(cm).0.max(p.0);
                    self.print_count(cm, level, count);
                }
            }
            return;
        }
        let mut level = level;
        if collected.is_empty() {
            if self.counts(cm, fresh).0 == 0 && !primed {
                return;
            }
            self.print_self(cm, level);
            return;
        }
        let node = self.counts(cm, fresh);
        if collected.len() == 1 {
            let consistent = *collected.iter().next().expect("one pair").0;
            // `consistentChildren.secondary < consistentChildren.secondary` is never true.
            if consistent.0 < node.0 {
                self.print_self(cm, level);
                self.print_children(cm, level + 1);
                return;
            }
            let is_zero = |p: Pair| p.0 == 0 && p.1 == 0;
            if !primed && is_zero(node) && !is_zero(consistent) {
                if consistent.1 == 0 {
                    self.print_count(cm, level, consistent.0);
                } else {
                    self.print_cost(cm, level, consistent.0, consistent.1);
                }
                return;
            }
            if is_zero(node) && is_zero(consistent) {
                if primed {
                    self.print_self(cm, level);
                    level += 1;
                }
                self.print_children(cm, level);
                return;
            }
            if node == consistent {
                self.print_self(cm, level);
                return;
            }
        }
        if node.0 > 0 || node.1 > 0 || primed {
            self.print_self(cm, level);
            level += 1;
        }
        self.print_children(cm, level);
    }

    fn print_children(&mut self, cm: CmId, level: usize) {
        let children: Vec<CmId> = self.children(cm).iter().map(|&(_, c)| c).collect();
        for child in children {
            self.print(child, level, false);
        }
    }

    fn location(&self, cm: CmId, level: usize) -> String {
        let Kind::Appl { expr, .. } = &self.model.node(cm).expect("a wrapper").kind else { unreachable!() };
        let mut s = "|".repeat(level);
        s.push_str(&self.graph.loc(*expr).tlc_text(self.graph.interner()));
        s
    }

    /// `printSelf(level)`: the live counts.
    fn print_self(&self, cm: CmId, level: usize) {
        let (eval, secondary) = self.live(cm);
        if secondary > 0 { self.print_cost(cm, level, eval, secondary) } else { self.print_count(cm, level, eval) }
    }
    fn print_count(&self, cm: CmId, level: usize, count: u64) {
        self.out.message(Ec::TLC_COVERAGE_VALUE, &[&self.location(cm, level), &count.to_string()]);
    }
    fn print_cost(&self, cm: CmId, level: usize, count: u64, cost: u64) {
        self.out.message(Ec::TLC_COVERAGE_VALUE_COST, &[&self.location(cm, level), &count.to_string(), &cost.to_string()]);
    }
}

/// `CountDistinct.SyncedHyperLogLog(10)`.
struct HyperLogLog {
    registers: Box<[AtomicU8]>,
}

const HLL_BITS: u32 = 10;

impl HyperLogLog {
    fn new() -> HyperLogLog {
        HyperLogLog { registers: (0..1usize << HLL_BITS).map(|_| AtomicU8::new(0)).collect() }
    }
    fn add(&self, x: u64) {
        let j = (x >> (64 - HLL_BITS)) as usize;
        let w = ((x << HLL_BITS) | (1u64 << (HLL_BITS - 1))).leading_zeros() + 1;
        self.registers[j].fetch_max(w as u8, Ordering::Relaxed);
    }
    /// `HyperLogLog.count()`, in Java's arithmetic.
    fn count(&self) -> i64 {
        let m = self.registers.len();
        let alpha = 0.7213 / (1.0 + 1.079 / m as f64);
        let mut z = 0.0f64;
        for r in self.registers.iter() {
            z += 1.0 / (1i32 << r.load(Ordering::Relaxed)) as f64;
        }
        let mut estimate = alpha * m as f64 * m as f64 / z;
        if estimate <= 2.5 * m as f64 {
            let v = self.registers.iter().filter(|r| r.load(Ordering::Relaxed) == 0).count();
            if v != 0 {
                estimate = m as f64 * (m as f64 / v as f64).ln();
            }
        } else if estimate > 1.0 / 30.0 * 2f64.powi(64) {
            estimate = -(2f64.powi(64)) * (1.0 - estimate / 2f64.powi(64)).ln();
        }
        // `(int) estimate`, widened back to the `long` `count()` returns.
        estimate as i32 as i64
    }
}

/// What the creator builds before the model is frozen.
struct BNode {
    kind: BKind,
    children: Vec<(ExprId, CmId)>,
}

enum BKind {
    Action {
        relation: Relation,
        label: String,
        substs: Vec<(ExprId, CmId)>,
    },
    Appl {
        expr: ExprId,
        root: CmId,
        unchanged: bool,
        primed: bool,
        recursive: Option<CmId>,
        lets: Vec<(ExprId, CmId)>,
    },
    /// `RecursiveOpApplNodeWrapper`: the stand-in root a substitution's model is built under.
    Recursive,
}

/// `CostModelCreator`.
struct Creator<'a, 't> {
    ev: &'a mut Ev<'t>,
    nodes: Vec<BNode>,
    /// The locations `Tool.getPrimedLocs()` found, which mark a wrapper primed.
    primed: BTreeSet<LocKey>,
    stack: Vec<CmId>,
    root: CmId,
    /// The expressions substituted by the `SubstInNode`s visited so far.
    substs: BTreeSet<ExprId>,
    /// `node2Wrapper`: a set of wrappers per LAMBDA body, equal by location.
    node2wrapper: BTreeMap<ExprId, Vec<CmId>>,
    /// The definitions on the walk's path, which a recursive definition is not entered again
    /// from (`CoverageHashTable`).
    op_defs: BTreeSet<OpDefId>,
    let_ins: BTreeMap<ExprId, ExprId>,
    ctx: Ctx,
}

impl Creator<'_, '_> {
    fn push_node(&mut self, kind: BKind) -> CmId {
        self.nodes.push(BNode { kind, children: Vec::new() });
        CmId::new(self.nodes.len() - 1)
    }

    fn expr_of(&self, cm: CmId) -> Option<ExprId> {
        match &self.nodes[cm.index().expect("a node")].kind {
            BKind::Appl { expr, .. } => Some(*expr),
            BKind::Action { .. } | BKind::Recursive => None,
        }
    }

    /// `addChild`: a `LinkedHashMap.put`, which replaces a child under the same key in place.
    fn add_child(&mut self, parent: CmId, child: CmId) {
        let key = self.expr_of(child).expect("a child is an application");
        let children = &mut self.nodes[parent.index().expect("a node")].children;
        match children.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = child,
            None => children.push((key, child)),
        }
    }

    fn is_standard(&self, loc: &Loc) -> bool {
        const STANDARD_MODULES: [&str; 9] =
            ["FiniteSets", "Sequences", "Bags", "Naturals", "Integers", "Reals", "RealTime", "Randomization", "TLC"];
        loc.module.is_some_and(|m| STANDARD_MODULES.contains(&&*self.ev.tool().graph().interner().text(m)))
    }

    /// `getCM(act, relation)`.
    fn action(&mut self, pred: ExprId, relation: Relation, label: String) -> EvalResult<CmId> {
        self.wrapped_action(&[], pred, relation, label)
    }

    /// The model of an action `Specs.addSubsts` wrapped in `wraps`, outermost first: TLC's
    /// action is a fresh `SubstInNode` per wrapper over the same substitutions, whose body
    /// is the next wrapper and finally `pred`.
    fn wrapped_action(&mut self, wraps: &[ExprId], pred: ExprId, relation: Relation, label: String) -> EvalResult<CmId> {
        self.substs.clear();
        self.node2wrapper.clear();
        self.op_defs.clear();
        self.let_ins.clear();
        self.stack.clear();
        self.ctx = Ctx::EMPTY;
        let root = self.push_node(BKind::Action { relation, label, substs: Vec::new() });
        self.root = root;
        self.stack.push(root);
        for &w in wraps {
            self.walk_substs(w)?;
        }
        self.walk_expr(pred)?;
        Ok(root)
    }

    /// `new CostModelCreator(body, root, tool).getModel()`: the body's model under a stand-in
    /// root, keeping the current action's root for the wrappers.
    fn substitution(&mut self, body: ExprId) -> EvalResult<CmId> {
        let saved = (
            std::mem::take(&mut self.stack),
            std::mem::take(&mut self.substs),
            std::mem::take(&mut self.node2wrapper),
            std::mem::take(&mut self.op_defs),
            std::mem::take(&mut self.let_ins),
            std::mem::replace(&mut self.ctx, Ctx::EMPTY),
        );
        let stand_in = self.push_node(BKind::Recursive);
        self.stack.push(stand_in);
        let r = self.walk_expr(body);
        (self.stack, self.substs, self.node2wrapper, self.op_defs, self.let_ins, self.ctx) = saved;
        r?;
        let children = &self.nodes[stand_in.index().expect("a node")].children;
        Ok(children.first().expect("RecursiveOpApplNodeWrapper.getRoot() has one child").1)
    }

    /// `ExprNode.walkGraph` with the creator as the visitor.
    fn walk_expr(&mut self, e: ExprId) -> EvalResult<()> {
        let graph = self.ev.tool().graph();
        match graph.expr(e) {
            ExprNode::OpAppl { op, args, bound, .. } => {
                let (op, args) = (*op, args.clone());
                let domains: Vec<ExprId> = bound.as_deref().map(|b| b.lists.iter().map(|l| l.domain).collect()).unwrap_or_default();
                let pushed = self.pre_appl(e, op, &args)?;
                self.walk_symbol(op)?;
                for &a in args.iter() {
                    self.walk_arg(a)?;
                }
                for d in domains {
                    self.walk_expr(d)?;
                }
                if pushed {
                    self.stack.pop();
                }
                Ok(())
            }
            ExprNode::LetIn { defs, context, body, .. } => {
                let (defs, body) = (defs.clone(), *body);
                let Some(context) = context.clone() else {
                    return Err(EvalError::unimplemented("-coverage of a LET whose context holds a non-definition (M5 unit 7)".into()));
                };
                for &d in defs.iter() {
                    if let Some(b) = graph.op_def(d).body {
                        self.let_ins.insert(b, body);
                    }
                }
                for &d in context.iter() {
                    self.walk_op_def(d)?;
                }
                self.walk_expr(body)
            }
            ExprNode::SubstIn { body, .. } | ExprNode::APSubstIn { body, .. } => {
                let body = *body;
                self.walk_substs(e)?;
                self.walk_expr(body)
            }
            ExprNode::Label { body, .. } => self.walk_expr(*body),
            ExprNode::At { .. } | ExprNode::Numeral { .. } | ExprNode::Decimal { .. } | ExprNode::String { .. } => Ok(()),
        }
    }

    /// `SubstInNode.walkGraph` short of the body: `preVisit` notes each substituted
    /// expression (an `APSubstInNode` is not noted), then the expressions are walked.
    fn walk_substs(&mut self, e: ExprId) -> EvalResult<()> {
        let graph = self.ev.tool().graph();
        let (ExprNode::SubstIn { substs, .. } | ExprNode::APSubstIn { substs, .. }) = graph.expr(e) else {
            unreachable!("only a substitution node has substitutions")
        };
        let exprs: Vec<ExprOrOpArg> = substs.iter().map(|s| s.expr).collect();
        if matches!(graph.expr(e), ExprNode::SubstIn { .. }) {
            self.substs.extend(exprs.iter().filter_map(|s| match s {
                ExprOrOpArg::Expr(x) => Some(*x),
                ExprOrOpArg::OpArg(_) | ExprOrOpArg::Absent => None,
            }));
        }
        for s in exprs {
            self.walk_arg(s)?;
        }
        Ok(())
    }

    fn walk_arg(&mut self, a: ExprOrOpArg) -> EvalResult<()> {
        match a {
            ExprOrOpArg::Expr(e) => self.walk_expr(e),
            ExprOrOpArg::OpArg(sym) => self.walk_symbol(sym),
            ExprOrOpArg::Absent => Ok(()),
        }
    }

    fn walk_symbol(&mut self, sym: SymbolRef) -> EvalResult<()> {
        match sym {
            SymbolRef::OpDef(d) => self.walk_op_def(d),
            SymbolRef::Thm(t) => {
                let body = self.ev.tool().graph().thm(t).body;
                self.walk_expr(body)
            }
            SymbolRef::Decl(_) | SymbolRef::Param(_) | SymbolRef::Module(_) => Ok(()),
        }
    }

    /// `OpDefNode.walkGraph`: a recursive definition already on the path is not entered.
    fn walk_op_def(&mut self, d: OpDefId) -> EvalResult<()> {
        let def = self.ev.tool().graph().op_def(d);
        if def.recursive && self.op_defs.contains(&d) {
            return Ok(());
        }
        let body = def.body;
        self.op_defs.insert(d);
        let r = match body {
            Some(b) => self.walk_expr(b),
            None => Ok(()),
        };
        self.op_defs.remove(&d);
        r
    }

    /// `CostModelCreator.preVisit` on an `OpApplNode`. Returns whether a wrapper was pushed.
    fn pre_appl(&mut self, e: ExprId, op: SymbolRef, args: &[ExprOrOpArg]) -> EvalResult<bool> {
        let tool = self.ev.tool();
        let graph = tool.graph();
        let loc = graph.loc(e);
        if self.is_standard(&loc) {
            return Ok(false);
        }
        let opcode = self.ev.opcode(op);
        let primed = self.primed.contains(&loc_key(&loc));
        let oan = self.push_node(BKind::Appl {
            expr: e,
            root: self.root,
            unchanged: opcode == Some(Builtin::Unchanged),
            primed,
            recursive: None,
            lets: Vec::new(),
        });
        // A LET definition's body: the IN part's wrappers on the stack take it as a let.
        if let Some(&in_body) = self.let_ins.get(&e) {
            let on_stack: Vec<CmId> = self.stack.iter().rev().copied().filter(|&w| self.expr_of(w) == Some(in_body)).collect();
            for w in on_stack {
                if let BKind::Appl { lets, .. } = &mut self.nodes[w.index().expect("a node")].kind {
                    match lets.iter_mut().find(|(k, _)| *k == e) {
                        Some(slot) => slot.1 = oan,
                        None => lets.push((e, oan)),
                    }
                }
            }
        }
        // CONSTANT operators and definition overrides.
        if let Resolved::UserOp(d) = self.ev.lookup(op, &Ctx::EMPTY, StateRef::Empty, false)
            && SymbolRef::OpDef(d) != op
            && let Some(body) = graph.op_def(d).body
            && matches!(graph.expr(body), ExprNode::OpAppl { .. })
        {
            let model = self.substitution(body)?;
            self.add_child(oan, model);
        }
        // RECURSIVE: the nearest wrapper on the stack that applies the same definition.
        if let SymbolRef::OpDef(d) = op
            && graph.op_def(d).recursive
        {
            let found = self
                .stack
                .iter()
                .rev()
                .copied()
                .find(|&w| self.expr_of(w).is_some_and(|x| matches!(graph.expr(x), ExprNode::OpAppl { op: o, .. } if *o == op)));
            if let Some(w) = found
                && let BKind::Appl { recursive, .. } = &mut self.nodes[oan.index().expect("a node")].kind
            {
                *recursive = Some(w);
            }
        }
        // Operators as arguments (LAMBDA): one context for the whole walk, extended only at
        // an application with an operator argument.
        if let SymbolRef::OpDef(d) = op
            && opcode.is_none()
            && args.iter().any(|a| matches!(a, ExprOrOpArg::OpArg(_)))
            && !self.is_standard(&graph.op_def(d).loc)
        {
            let ctx = std::mem::replace(&mut self.ctx, Ctx::EMPTY);
            self.ctx = self.ev.op_context(d, args, &ctx, false, CmId::DO_NOT_RECORD);
        }
        if let Some(Binding::OpDef(d)) = self.ctx.lookup(op)
            && let Some(body) = graph.op_def(*d).body
            && matches!(graph.expr(body), ExprNode::OpAppl { .. })
        {
            let key = loc_key(&loc);
            let set = self.node2wrapper.entry(body).or_default();
            let known: Vec<LocKey> = set.iter().map(|&w| loc_key(&graph.loc(self_expr(&self.nodes, w)))).collect();
            if !known.contains(&key) {
                set.push(oan);
            }
        }
        if let Some(waiting) = self.node2wrapper.get(&e).cloned() {
            for w in waiting {
                self.add_child(w, oan);
            }
        }
        if self.substs.contains(&e)
            && let BKind::Action { substs, .. } = &mut self.nodes[self.root.index().expect("a node")].kind
        {
            match substs.iter_mut().find(|(k, _)| *k == e) {
                Some(slot) => slot.1 = oan,
                None => substs.push((e, oan)),
            }
        }
        let parent = *self.stack.last().expect("the walk starts at a root");
        self.add_child(parent, oan);
        self.stack.push(oan);
        Ok(true)
    }
}

fn self_expr(nodes: &[BNode], w: CmId) -> ExprId {
    match &nodes[w.index().expect("a node")].kind {
        BKind::Appl { expr, .. } => *expr,
        _ => unreachable!("node2Wrapper holds wrappers"),
    }
}

/// `printLocation()` of an action: `<Name declaration>`, with the predicate's position when
/// it is not the definition's body, or `<Action location>` for an undeclared one.
fn label(graph: &SemanticGraph, op_def: Option<OpDefId>, name: Option<tlars_sany::Atom>, pred: ExprId) -> String {
    let interner = graph.interner();
    let actual = graph.loc(pred);
    let declared = op_def.and_then(|d| graph.op_def(d).declaration.as_ref().map(|decl| (d, decl)));
    match declared {
        None => format!("<Action {}>", graph.expr_tlc_text(pred)),
        Some((d, declaration)) => {
            let name = interner.text(name.unwrap_or(graph.op_def(d).name));
            let definition = graph.op_def(d).body.map(|b| graph.loc(b));
            if definition.as_ref() == Some(&actual) {
                format!("<{name} {}>", declaration.tlc_text(interner))
            } else {
                format!(
                    "<{name} {} ({} {} {} {})>",
                    declaration.tlc_text(interner),
                    actual.begin_line,
                    actual.begin_col,
                    actual.end_line,
                    actual.end_col
                )
            }
        }
    }
}

/// `CostModelCreator.create(tool)`: the model of every action, invariant, constraint and
/// implied action, in that order.
pub(crate) fn create(ev: &mut Ev<'_>) -> EvalResult<CostModel> {
    let tool = ev.tool();
    let graph = tool.graph();
    // `processConfigPossible` wires `_Possible!_Track` in as constraints, which then have
    // models of their own in the generated module.
    if !tool.possible.is_empty() {
        return Err(EvalError::unimplemented("-coverage with _POSSIBLE (M5 unit 7)".into()));
    }
    let primed = primed_locations(ev)?.iter().map(loc_key).collect();
    let mut c = Creator {
        ev,
        nodes: Vec::new(),
        primed,
        stack: Vec::new(),
        root: CmId::DO_NOT_RECORD,
        substs: BTreeSet::new(),
        node2wrapper: BTreeMap::new(),
        op_defs: BTreeSet::new(),
        let_ins: BTreeMap::new(),
        ctx: Ctx::EMPTY,
    };
    let mut init = Vec::new();
    for a in tool.init_actions() {
        let pred = a.located_at();
        init.push(c.wrapped_action(&a.wraps, a.pred, Relation::Init, label(graph, a.op_def, a.name, pred))?);
    }
    // Actions that share a predicate share its model.
    let mut next: Vec<CmId> = Vec::new();
    let mut by_pred: Vec<(ExprId, CmId)> = Vec::new();
    for a in tool.actions() {
        let pred = a.located_at();
        let cm = match by_pred.iter().find(|(p, _)| *p == pred) {
            Some(&(_, cm)) => cm,
            None => {
                let cm = c.wrapped_action(&a.wraps, a.pred, Relation::Next, label(graph, a.op_def, a.name, pred))?;
                by_pred.push((pred, cm));
                cm
            }
        };
        next.push(cm);
    }
    let mut invariants = Vec::new();
    for check in tool.invariants.iter() {
        invariants.push(if check.internal {
            CmId::DO_NOT_RECORD
        } else {
            c.action(check.expr, Relation::Prop, label(graph, check.op_def, Some(check.name), check.expr))?
        });
    }
    let constraints = |checks: &[crate::tool::NamedCheck], c: &mut Creator<'_, '_>| -> EvalResult<Box<[CmId]>> {
        checks.iter().map(|k| c.action(k.expr, Relation::Constraint, label(graph, k.op_def, Some(k.name), k.expr))).collect()
    };
    let action_constraints = constraints(&tool.action_constraints, &mut c)?;
    let model_constraints = constraints(&tool.model_constraints, &mut c)?;
    let implied = |checks: &[crate::tool::NamedCheck], c: &mut Creator<'_, '_>| -> EvalResult<Box<[CmId]>> {
        checks.iter().map(|k| c.action(k.expr, Relation::Prop, label(graph, k.op_def, Some(k.name), k.expr))).collect()
    };
    let implied_inits = implied(&tool.implied_inits, &mut c)?;
    let implied_actions = implied(&tool.implied_actions, &mut c)?;
    let nodes = c
        .nodes
        .into_iter()
        .map(|n| Node {
            kind: match n.kind {
                BKind::Action { relation, label, substs } => Kind::Action { relation, label, substs: substs.into() },
                BKind::Appl { expr, root, unchanged, primed, recursive, lets } => {
                    Kind::Appl { expr, root, unchanged, primed, recursive, lets: lets.into() }
                }
                // A stand-in root is never reached once its one child has been taken.
                BKind::Recursive => Kind::Appl {
                    expr: ExprId::from_index(u32::MAX),
                    root: CmId::DO_NOT_RECORD,
                    unchanged: false,
                    primed: false,
                    recursive: None,
                    lets: Box::new([]),
                },
            },
            children: n.children.into(),
            stats: AtomicU64::new(0),
            secondary: AtomicU64::new(0),
        })
        .collect();
    Ok(CostModel {
        nodes,
        init: init.into(),
        next: next.into(),
        invariants: invariants.into(),
        action_constraints,
        model_constraints,
        implied_inits,
        implied_actions,
        variables: (0..tool.vars().decls.len()).map(|_| HyperLogLog::new()).collect(),
        mismatches: Mutex::new(BTreeSet::new()),
    })
}

/// `Spec.getPrimedLocs()`: the `x' = e` and `x' \in S` of the next-state relation, the
/// variables under its UNCHANGED, and the subscript of `[A]_e`.
fn primed_locations(ev: &mut Ev<'_>) -> EvalResult<Vec<Loc>> {
    let mut out = Vec::new();
    if let Some((pred, ctx)) = ev.tool().next_state_spec.clone() {
        collect_primed(ev, pred, &ctx, &mut out)?;
    }
    Ok(out)
}

/// `Spec.collectPrimedLocs`.
fn collect_primed(ev: &mut Ev<'_>, pred: ExprId, c: &Ctx, out: &mut Vec<Loc>) -> EvalResult<()> {
    let graph = ev.tool().graph();
    match graph.expr(pred) {
        ExprNode::OpAppl { op, args, .. } => {
            let (op, args) = (*op, args.clone());
            match ev.opcode(op) {
                Some(Builtin::FcnApply) => collect_primed_arg(ev, args[0], c, out),
                Some(Builtin::IfThenElse) => {
                    collect_primed_arg(ev, args[1], c, out)?;
                    collect_primed_arg(ev, args[2], c, out)
                }
                Some(Builtin::Case) => {
                    for a in args.iter() {
                        let pair = a.expect_expr();
                        let ExprNode::OpAppl { args: pair_args, .. } = graph.expr(pair) else { unreachable!("CASE arms are $Pair") };
                        collect_primed_arg(ev, pair_args[1], c, out)?;
                    }
                    Ok(())
                }
                Some(Builtin::Eq | Builtin::In) => {
                    if ev.get_primed_var_slot(args[0].expect_expr(), c, false).is_some() {
                        out.push(graph.loc(pred));
                    }
                    Ok(())
                }
                Some(
                    Builtin::ConjList
                    | Builtin::DisjList
                    | Builtin::BoundedExists
                    | Builtin::BoundedForall
                    | Builtin::Land
                    | Builtin::Lor
                    | Builtin::Implies
                    | Builtin::Nop,
                ) => {
                    for &a in args.iter() {
                        collect_primed_arg(ev, a, c, out)?;
                    }
                    Ok(())
                }
                Some(Builtin::Unchanged) => collect_unchanged(ev, args[0], c, out),
                Some(Builtin::AngleAct) => collect_primed_arg(ev, args[0], c, out),
                Some(Builtin::SquareAct) => {
                    collect_primed_arg(ev, args[0], c, out)?;
                    if let ExprOrOpArg::Expr(e) = args[1] {
                        out.push(graph.loc(e));
                    }
                    Ok(())
                }
                Some(_) => Ok(()),
                None => match ev.lookup(op, c, StateRef::Empty, false) {
                    Resolved::UserOp(d) | Resolved::Binding(Binding::OpDef(d)) => {
                        let def = graph.op_def(d);
                        if def.recursive {
                            return Ok(());
                        }
                        let Some(body) = def.body else { return Ok(()) };
                        let c1 = ev.op_context(d, &args, c, true, CmId::DO_NOT_RECORD);
                        collect_primed(ev, body, &c1, out)
                    }
                    Resolved::Binding(Binding::Thunk(t)) => {
                        let (e, tc) = (t.expr, t.ctx.clone());
                        collect_primed(ev, e, &tc, out)
                    }
                    _ => Ok(()),
                },
            }
        }
        ExprNode::LetIn { body, .. } | ExprNode::Label { body, .. } => collect_primed(ev, *body, c, out),
        // The substitutions are bound into a context that is then not used: the body is
        // walked in `c`.
        ExprNode::SubstIn { body, .. } | ExprNode::APSubstIn { body, .. } => collect_primed(ev, *body, c, out),
        _ => Ok(()),
    }
}

fn collect_primed_arg(ev: &mut Ev<'_>, a: ExprOrOpArg, c: &Ctx, out: &mut Vec<Loc>) -> EvalResult<()> {
    match a {
        ExprOrOpArg::Expr(e) => collect_primed(ev, e, c, out),
        ExprOrOpArg::OpArg(_) | ExprOrOpArg::Absent => Ok(()),
    }
}

/// `Spec.collectUnchangedLocs`.
fn collect_unchanged(ev: &mut Ev<'_>, a: ExprOrOpArg, c: &Ctx, out: &mut Vec<Loc>) -> EvalResult<()> {
    let ExprOrOpArg::Expr(expr) = a else { return Ok(()) };
    let graph = ev.tool().graph();
    let ExprNode::OpAppl { op, args, .. } = graph.expr(expr) else { return Ok(()) };
    let (op, args) = (*op, args.clone());
    if let SymbolRef::Decl(d) = op
        && ev.tool().vars().slot_of(graph.decl(d).name).is_some()
    {
        out.push(graph.loc(expr));
        return Ok(());
    }
    if ev.opcode(op) == Some(Builtin::Tuple) {
        for &a in args.iter() {
            collect_unchanged(ev, a, c, out)?;
        }
        return Ok(());
    }
    if ev.opcode(op).is_none()
        && args.is_empty()
        && let Resolved::UserOp(d) | Resolved::Binding(Binding::OpDef(d)) = ev.lookup(op, c, StateRef::Empty, false)
        && let Some(body) = graph.op_def(d).body
    {
        return collect_unchanged(ev, ExprOrOpArg::Expr(body), c, out);
    }
    Ok(())
}
