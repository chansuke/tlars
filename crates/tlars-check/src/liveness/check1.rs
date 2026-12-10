//! `LiveCheck1`: the liveness checker the simulator runs over each behaviour it generates.
//! Every solution gets a behaviour graph of that behaviour alone (crossed with the
//! solution's tableau when it has one), and Tarjan's search looks for a strongly connected
//! component that is fulfilling and satisfies one of the PEMs, as the MP book describes.
//!
//! The search runs in the worker. What `printErrorTrace` prints, and the counterexample it
//! makes, are left to the thread that reports the worker's results: [`Lasso1`] says which
//! states of the behaviour it prints. With one worker, TLC's main thread prints nothing
//! while the worker prints, so the output is the same.

use super::Printable;
use std::collections::BTreeMap;
use tlars_msg::Ec;
use tlars_tool::{Ev, EvalError, EvalResult, LiveSpec, PartialState, Solution, State, StateRef, StepAction, TableauNode};

/// `firstNum` ranges from 1 to `MAX_FIRST`.
const MAX_FIRST: i64 = 0x2000_0000_0000_0000;
/// `secondNum` ranges from `MAX_FIRST + 1` to `MAX_SECOND`, `thirdNum` above it.
const MAX_SECOND: i64 = 0x5000_0000_0000_0000;

/// `BEGraphNode`, or `BTGraphNode` with the index of its tableau node.
struct Node {
    fp: u64,
    tidx: Option<u32>,
    /// `nnodes`: the outgoing links, by index into the graph.
    next: Vec<usize>,
    /// `checks`: the state checks, then `alen` action checks per link.
    checks: Vec<bool>,
    number: i64,
}

impl Node {
    fn new(fp: u64, tidx: Option<u32>) -> Node {
        Node { fp, tidx, next: Vec::new(), checks: Vec::new(), number: 0 }
    }
    fn set(&mut self, i: usize) {
        if i >= self.checks.len() {
            self.checks.resize(i + 1, false);
        }
        self.checks[i] = true;
    }
    fn get(&self, i: usize) -> bool {
        self.checks.get(i).copied().unwrap_or(false)
    }
    fn set_check_state(&mut self, vals: &[bool]) {
        for (i, &v) in vals.iter().enumerate() {
            if v {
                self.set(i);
            }
        }
    }
    fn add_transition(&mut self, target: usize, slen: usize, alen: usize, acts: &[bool]) {
        let pos = slen + alen * self.next.len();
        for (i, &a) in acts.iter().enumerate() {
            if a {
                self.set(pos + i);
            }
        }
        self.next.push(target);
    }
    /// `transExists`: nodes are unique per key, so equal nodes are the same node.
    fn trans_exists(&self, target: usize) -> bool {
        self.next.contains(&target)
    }
    fn check_action(&self, slen: usize, alen: usize, link: usize, i: u32) -> bool {
        self.get(slen + alen * link + i as usize)
    }
    /// `getCheckAction(slen, alen, nodeIdx, int[] is)`: all of them.
    fn check_actions(&self, slen: usize, alen: usize, link: usize, is: &[u32]) -> bool {
        is.iter().all(|&i| self.check_action(slen, alen, link, i))
    }
}

/// The behaviour graph of one solution: its nodes and the initial ones among them.
struct Graph {
    nodes: Vec<Node>,
    inits: Vec<usize>,
}

impl Graph {
    fn add(&mut self, node: Node) -> usize {
        self.nodes.push(node);
        self.nodes.len() - 1
    }
    fn link(&mut self, from: usize, to: usize, slen: usize, alen: usize, acts: &[bool]) {
        self.nodes[from].add_transition(to, slen, alen, acts);
    }
}

/// What `printErrorTrace` prints of a behaviour: its first `total` states, the first
/// `cycle_pos` of them being the prefix. `StateTraceResolver` takes the states by their
/// number, not by the fingerprints of the lasso it found, and the state numbered `total + 1`
/// names the action of the step that closes the lasso.
pub(crate) struct Lasso1 {
    cycle_pos: usize,
    total: usize,
    /// `node.stateFP`, the node the bad component was found at.
    node_fp: u64,
}

/// `checkTrace`: the first bad component of the behaviour `trace`, solution by solution.
/// `fps` are the fingerprints of its states.
pub(crate) fn check_trace(ev: &mut Ev<'_>, spec: &LiveSpec, trace: &[State], fps: &[u64]) -> EvalResult<Option<Lasso1>> {
    for sol in spec.solutions.iter() {
        let graph = construct(ev, sol, trace, fps)?;
        let mut search = Search::new(graph, sol);
        let inits = search.g.inits.clone();
        for init in inits {
            search.init_node = init;
            if search.g.nodes[init].number == 0 {
                match search.check_sccs(init) {
                    Ok(_) => {}
                    Err(found) => return Ok(Some(found)),
                }
            }
        }
    }
    Ok(None)
}

/// `constructBEGraph`.
fn construct(ev: &mut Ev<'_>, sol: &Solution, trace: &[State], fps: &[u64]) -> EvalResult<Graph> {
    let slen = sol.check_state_len();
    let alen = sol.check_action_len();
    let mut g = Graph { nodes: Vec::new(), inits: Vec::new() };
    let mut src_state = &trace[0];
    let src_fp = fps[0];
    let check_state_res = ev.live_state_bits(sol, src_state)?;
    let check_action_res = ev.live_action_bits(sol, src_state, src_state)?;
    match &sol.tableau {
        None => {
            let mut all: BTreeMap<u64, usize> = BTreeMap::new();
            let mut node = Node::new(src_fp, None);
            node.set_check_state(&check_state_res);
            let mut src = g.add(node);
            g.link(src, src, slen, alen, &check_action_res);
            all.insert(src_fp, src);
            g.inits.push(src);
            for i in 1..trace.len() {
                let dest_state = &trace[i];
                let dest_fp = fps[i];
                let dest = match all.get(&dest_fp) {
                    None => {
                        let mut node = Node::new(dest_fp, None);
                        node.set_check_state(&ev.live_state_bits(sol, dest_state)?);
                        let dest = g.add(node);
                        let stutter = ev.live_action_bits(sol, dest_state, dest_state)?;
                        g.link(dest, dest, slen, alen, &stutter);
                        let step = ev.live_action_bits(sol, src_state, dest_state)?;
                        g.link(src, dest, slen, alen, &step);
                        all.insert(dest_fp, dest);
                        dest
                    }
                    Some(&dest) => {
                        if !g.nodes[src].trans_exists(dest) {
                            let step = ev.live_action_bits(sol, src_state, dest_state)?;
                            g.link(src, dest, slen, alen, &step);
                        }
                        dest
                    }
                };
                src = dest;
                src_state = dest_state;
            }
        }
        Some(tableau) => {
            // `FP64.Extend(fp, index)` keys TLC's table; the pair is the same key.
            let mut b = TableauBuilder { g, all: BTreeMap::new(), slen, alen };
            let mut srcs: Vec<usize> = Vec::new();
            for i in 0..tableau.init_count() as u32 {
                if ev.tableau_consistent(tableau.node(i), src_state)? {
                    let mut node = Node::new(src_fp, Some(i));
                    node.set_check_state(&check_state_res);
                    let at = b.g.add(node);
                    b.g.inits.push(at);
                    srcs.push(at);
                    b.all.insert((src_fp, i), at);
                }
            }
            for &src in srcs.iter() {
                let t = b.g.nodes[src].tidx.expect("a tableau node");
                for &t1 in tableau.node(t).successors() {
                    if let Some(&dest) = b.all.get(&(src_fp, t1)) {
                        b.g.link(src, dest, slen, alen, &check_action_res);
                    }
                }
            }
            for i in 1..trace.len() {
                let mut dests: Vec<usize> = Vec::new();
                let dest_state = &trace[i];
                let check_state = ev.live_state_bits(sol, dest_state)?;
                let step = ev.live_action_bits(sol, src_state, dest_state)?;
                let target = Target { state: dest_state, fp: fps[i], check_state: &check_state, check_action: &step };
                for &src in srcs.iter() {
                    let t = b.g.nodes[src].tidx.expect("a tableau node");
                    for &t1 in tableau.node(t).successors() {
                        b.link(ev, &mut dests, src, tableau.node(t1), t1, &target)?;
                    }
                }
                let stutter = ev.live_action_bits(sol, dest_state, dest_state)?;
                let target = Target { check_action: &stutter, ..target };
                let mut j = 0;
                while j < dests.len() {
                    let src = dests[j];
                    let t = b.g.nodes[src].tidx.expect("a tableau node");
                    for &t1 in tableau.node(t).successors() {
                        b.link(ev, &mut dests, src, tableau.node(t1), t1, &target)?;
                    }
                    j += 1;
                }
                srcs = dests;
                src_state = dest_state;
            }
            g = b.g;
        }
    }
    Ok(g)
}

/// The state a step of the behaviour goes to, with the checks of its links.
#[derive(Clone, Copy)]
struct Target<'a> {
    state: &'a State,
    fp: u64,
    check_state: &'a [bool],
    check_action: &'a [bool],
}

/// The graph of the tableau branch of `constructBEGraph` while it is built.
struct TableauBuilder {
    g: Graph,
    all: BTreeMap<(u64, u32), usize>,
    slen: usize,
    alen: usize,
}

impl TableauBuilder {
    /// One link from `src` to the node `(target.fp, t1)`, which is made when the state is
    /// consistent with tableau node `t1`.
    fn link(
        &mut self,
        ev: &mut Ev<'_>,
        dests: &mut Vec<usize>,
        src: usize,
        tnode1: &TableauNode,
        t1: u32,
        target: &Target<'_>,
    ) -> EvalResult<()> {
        match self.all.get(&(target.fp, t1)) {
            None => {
                if ev.tableau_consistent(tnode1, target.state)? {
                    let mut node = Node::new(target.fp, Some(t1));
                    node.set_check_state(target.check_state);
                    let dest = self.g.add(node);
                    self.g.link(src, dest, self.slen, self.alen, target.check_action);
                    dests.push(dest);
                    self.all.insert((target.fp, t1), dest);
                }
            }
            Some(&dest) => {
                if !self.g.nodes[src].trans_exists(dest) {
                    self.g.link(src, dest, self.slen, self.alen, target.check_action);
                }
            }
        }
        Ok(())
    }
}

/// The SCC search of `LiveCheck1` over one solution's graph, with its numbering.
struct Search<'s> {
    g: Graph,
    sol: &'s Solution,
    slen: usize,
    alen: usize,
    /// `currentPEM`, by index into the solution's PEMs.
    pem: usize,
    com_stack: Vec<usize>,
    first_num: i64,
    second_num: i64,
    start_second_num: i64,
    third_num: i64,
    start_third_num: i64,
    num_first_com: i64,
    num_second_com: i64,
    /// `initNode`: the initial node the search started from.
    init_node: usize,
}

impl<'s> Search<'s> {
    /// `initSccParams`.
    fn new(g: Graph, sol: &'s Solution) -> Search<'s> {
        Search {
            g,
            sol,
            slen: sol.check_state_len(),
            alen: sol.check_action_len(),
            pem: 0,
            com_stack: Vec::new(),
            first_num: 1,
            second_num: MAX_FIRST + 1,
            start_second_num: MAX_FIRST + 1,
            third_num: MAX_SECOND + 1,
            start_third_num: MAX_SECOND + 1,
            num_first_com: MAX_FIRST + 1,
            num_second_com: MAX_SECOND + 1,
            init_node: 0,
        }
    }

    fn number(&self, n: usize) -> i64 {
        self.g.nodes[n].number
    }
    fn set_number(&mut self, n: usize, num: i64) {
        self.g.nodes[n].number = num;
    }

    /// `checkSccs`: Tarjan's search for the components of the graph.
    fn check_sccs(&mut self, node: usize) -> Result<i64, Lasso1> {
        let mut lowlink = self.first_num;
        self.first_num += 1;
        self.set_number(node, lowlink);
        self.com_stack.push(node);
        for i in 0..self.g.nodes[node].next.len() {
            let dest = self.g.nodes[node].next[i];
            let mut dest_num = self.number(dest);
            if dest_num == 0 {
                dest_num = self.check_sccs(dest)?;
            }
            lowlink = lowlink.min(dest_num);
        }
        if lowlink == self.number(node) {
            self.check_component(node)?;
        }
        Ok(lowlink)
    }

    /// `checkComponent`: each PEM over a nontrivial component.
    fn check_component(&mut self, node: usize) -> Result<(), Lasso1> {
        let Some(nodes) = self.extract_component(node) else { return Ok(()) };
        for pem in 0..self.sol.pems.len() {
            self.pem = pem;
            self.start_second_num = self.second_num;
            self.start_third_num = self.third_num;
            for &node1 in nodes.iter().rev() {
                if self.number(node1) < self.start_third_num {
                    self.check_sccs1(node1)?;
                }
            }
        }
        Ok(())
    }

    /// `extractComponent`: the nodes of a nontrivial component, numbered anew; `None` for a
    /// trivial one.
    fn extract_component(&mut self, node: usize) -> Option<Vec<usize>> {
        let mut node1 = self.com_stack.pop().expect("the component's root is on the stack");
        if node == node1 && !self.g.nodes[node].trans_exists(node) {
            self.set_number(node, MAX_FIRST);
            return None;
        }
        self.num_first_com = self.second_num;
        self.second_num += 1;
        self.num_second_com = self.third_num;
        self.set_number(node1, self.num_first_com);
        let mut nodes = vec![node1];
        while node != node1 {
            node1 = self.com_stack.pop().expect("the component's root is on the stack");
            self.set_number(node1, self.num_first_com);
            nodes.push(node1);
        }
        Some(nodes)
    }

    /// `checkSccs1`: the components left after pruning the links that break the PEM's
    /// `<>[]A`.
    fn check_sccs1(&mut self, node: usize) -> Result<i64, Lasso1> {
        let mut lowlink = self.second_num;
        self.second_num += 1;
        self.set_number(node, lowlink);
        self.com_stack.push(node);
        let (slen, alen) = (self.slen, self.alen);
        for i in 0..self.g.nodes[node].next.len() {
            let dest = self.g.nodes[node].next[i];
            let mut dest_num = self.number(dest);
            let ea_action = &self.sol.pems[self.pem].ea_action;
            if self.num_first_com <= dest_num && self.g.nodes[node].check_actions(slen, alen, i, ea_action) {
                if dest_num < self.start_second_num || (self.num_second_com <= dest_num && dest_num < self.start_third_num) {
                    dest_num = self.check_sccs1(dest)?;
                }
                lowlink = lowlink.min(dest_num);
            }
        }
        if lowlink == self.number(node) && self.extract_component1(node) {
            self.check_subcomponent(node)?;
        }
        Ok(lowlink)
    }

    fn extract_component1(&mut self, node: usize) -> bool {
        let mut node1 = self.com_stack.pop().expect("the component's root is on the stack");
        if node == node1 && !self.can_stutter(node) {
            self.set_number(node, self.third_num);
            self.third_num += 1;
            return false;
        }
        self.set_number(node1, self.third_num);
        while node != node1 {
            node1 = self.com_stack.pop().expect("the component's root is on the stack");
            self.set_number(node1, self.third_num);
        }
        true
    }

    fn can_stutter(&self, node: usize) -> bool {
        let n = &self.g.nodes[node];
        match n.next.iter().position(|&next| next == node) {
            Some(i) => self.num_first_com <= n.number && n.check_actions(self.slen, self.alen, i, &self.sol.pems[self.pem].ea_action),
            None => false,
        }
    }

    /// `checkSubcomponent`: whether the subcomponent satisfies the PEM's `[]<>` checks and
    /// is fulfilling. `errorFound` is left out: a worker stops at its first violation.
    fn check_subcomponent(&mut self, node: usize) -> Result<(), Lasso1> {
        let (slen, alen) = (self.slen, self.alen);
        let sol = self.sol;
        let pem = &sol.pems[self.pem];
        let mut ae_state = vec![false; pem.ae_state.len()];
        let mut ae_action = vec![false; pem.ae_action.len()];
        let mut promises = vec![false; sol.promise_count()];
        let mut stack = Vec::new();
        self.g.nodes[node].number += 1;
        stack.push(node);
        while let Some(cur) = stack.pop() {
            for (i, &idx) in pem.ae_state.iter().enumerate() {
                if !ae_state[i] {
                    ae_state[i] = self.g.nodes[cur].get(idx as usize);
                }
            }
            for i in 0..self.g.nodes[cur].next.len() {
                let node1 = self.g.nodes[cur].next[i];
                let num = self.number(node1);
                if num >= self.third_num {
                    for (j, &idx) in pem.ae_action.iter().enumerate() {
                        if !ae_action[j] {
                            ae_action[j] = self.g.nodes[cur].check_action(slen, alen, i, idx);
                        }
                    }
                }
                if num == self.third_num {
                    self.g.nodes[node1].number += 1;
                    stack.push(node1);
                }
            }
            for (i, kept) in promises.iter_mut().enumerate() {
                if sol.is_fulfilling(self.g.nodes[cur].tidx.expect("promises come from a tableau"), i) {
                    *kept = true;
                }
            }
        }
        self.third_num += 2;
        if ae_state.contains(&false) || ae_action.contains(&false) || promises.contains(&false) {
            return Ok(());
        }
        Err(self.error_trace(node))
    }

    /// The search half of `printErrorTrace`: a bad cycle through `node`, then the path to it
    /// from the initial node, reduced to the numbers of states they print.
    fn error_trace(&mut self, node: usize) -> Lasso1 {
        let (slen, alen) = (self.slen, self.alen);
        let sol = self.sol;
        let pem = &sol.pems[self.pem];
        let mut cycle_stack: Vec<usize> = Vec::new();
        let low_num = self.third_num - 1;
        let mut ae_state = vec![false; pem.ae_state.len()];
        let mut ae_action = vec![false; pem.ae_action.len()];
        let mut promises = vec![false; sol.promise_count()];
        let mut cnt = ae_state.len() + ae_action.len() + promises.len();
        let mut cur = node;
        while cnt > 0 {
            self.set_number(cur, self.third_num);
            let cnt0 = cnt;
            loop {
                for (i, &idx) in pem.ae_state.iter().enumerate() {
                    if !ae_state[i] && self.g.nodes[cur].get(idx as usize) {
                        ae_state[i] = true;
                        cnt -= 1;
                    }
                }
                for (i, kept) in promises.iter_mut().enumerate() {
                    if !*kept && sol.is_fulfilling(self.g.nodes[cur].tidx.expect("promises come from a tableau"), i) {
                        *kept = true;
                        cnt -= 1;
                    }
                }
                if cnt == 0 {
                    break;
                }
                let mut next1 = None;
                let mut next2 = None;
                let cnt1 = cnt;
                let mut moved = false;
                for i in 0..self.g.nodes[cur].next.len() {
                    let node1 = self.g.nodes[cur].next[i];
                    let num = self.number(node1);
                    if low_num <= num && num <= self.third_num {
                        next1 = Some(node1);
                        for (j, &idx) in pem.ae_action.iter().enumerate() {
                            if !ae_action[j] && self.g.nodes[cur].check_action(slen, alen, i, idx) {
                                ae_action[j] = true;
                                cnt -= 1;
                            }
                        }
                    }
                    if cnt < cnt1 {
                        cycle_stack.push(cur);
                        cur = node1;
                        self.third_num += 1;
                        moved = true;
                        break;
                    }
                    if low_num <= num && num < self.third_num {
                        next2 = Some(node1);
                    }
                }
                if moved {
                    break;
                }
                if cnt < cnt0 {
                    cycle_stack.push(cur);
                    cur = next1.expect("a component node has a link inside it");
                    self.third_num += 1;
                    break;
                }
                // Backtrack if needed.
                while next2.is_none() {
                    cur = cycle_stack.pop().expect("a node to backtrack to");
                    for i in 0..self.g.nodes[cur].next.len() {
                        let node1 = self.g.nodes[cur].next[i];
                        let num = self.number(node1);
                        if low_num <= num && num < self.third_num {
                            cycle_stack.push(cur);
                            next2 = Some(node1);
                            break;
                        }
                    }
                }
                cycle_stack.push(cur);
                cur = next2.expect("set by the loop above");
                self.set_number(cur, self.third_num);
            }
        }
        // Close the path to form a cycle; `cur` is not on the stack yet.
        self.third_num += 1;
        self.set_number(cur, self.third_num);
        'done: while cur != node {
            let mut found = false;
            for i in 0..self.g.nodes[cur].next.len() {
                let next = self.g.nodes[cur].next[i];
                let num = self.number(next);
                if low_num <= num && num < self.third_num {
                    cycle_stack.push(cur);
                    if next == node {
                        break 'done;
                    }
                    found = true;
                    cur = next;
                    self.set_number(cur, self.third_num);
                    break;
                }
            }
            if !found {
                cur = cycle_stack.pop().expect("a node to backtrack to");
            }
        }
        if cycle_stack.is_empty() {
            cycle_stack.push(cur);
        }
        let prefix = self.path(self.init_node, node);
        let mut cycle_pos = 1;
        for w in prefix.windows(2) {
            if self.g.nodes[w[1]].fp != self.g.nodes[w[0]].fp {
                cycle_pos += 1;
            }
        }
        let mut total = cycle_pos;
        for w in cycle_stack.windows(2) {
            if self.g.nodes[w[1]].fp != self.g.nodes[w[0]].fp {
                total += 1;
            }
        }
        Lasso1 { cycle_pos, total, node_fp: self.g.nodes[node].fp }
    }

    /// `BEGraph.getPath`: a shortest path from `start` to `end`, breadth first.
    fn path(&self, start: usize, end: usize) -> Vec<usize> {
        let mut parent: Vec<Option<usize>> = vec![None; self.g.nodes.len()];
        if start != end {
            let mut seen = vec![false; self.g.nodes.len()];
            let mut queue = std::collections::VecDeque::from([start]);
            seen[start] = true;
            'search: while let Some(cur) = queue.pop_front() {
                for &next in self.g.nodes[cur].next.iter() {
                    if !seen[next] {
                        if next == end {
                            parent[end] = Some(cur);
                            break 'search;
                        }
                        seen[next] = true;
                        parent[next] = Some(cur);
                        queue.push_back(next);
                    }
                }
            }
        }
        let mut path = vec![end];
        let mut at = end;
        while let Some(p) = parent[at] {
            path.push(p);
            at = p;
        }
        path.reverse();
        path
    }
}

/// The printing half of `printErrorTrace` over `trace`, the behaviour the lasso was found in:
/// 2116, 2264, the states, and the stuttering or back-to-state line. The result is the
/// counterexample `LiveCounterExampleException` carries to the postconditions, when there
/// are any.
pub(crate) fn print_lasso(ev: &mut Ev<'_>, trace: &[State], lasso: &Lasso1) -> EvalResult<Option<tlars_tool::Value>> {
    if lasso.total > trace.len() {
        return Err(EvalError::unimplemented("a LiveCheck1 counterexample with more states than its behaviour".to_string()));
    }
    let mut printables: Vec<Printable> = Vec::with_capacity(lasso.total);
    let mut prev: Option<&State> = None;
    for (i, state) in trace[..lasso.cycle_pos].iter().enumerate() {
        let successor = prev.map_or(StateRef::Null, StateRef::Full);
        let aliased = ev.eval_alias(&PartialState::from_state(state), successor, None)?;
        printables.push(printable(ev, state, aliased, i));
        prev = Some(state);
    }
    // `lastState` is the last state of the prefix, then each state of the cycle as aliased.
    let mut last_state = PartialState::from_state(&trace[lasso.cycle_pos - 1]);
    for (i, state) in trace.iter().enumerate().take(lasso.total).skip(lasso.cycle_pos) {
        let aliased = ev.eval_alias(&PartialState::from_state(state), StateRef::Partial(&last_state), None)?;
        last_state = aliased.shown_state().copy_out();
        printables.push(printable(ev, state, aliased, i));
    }
    let violated = ev.violated_properties(&trace[..lasso.total], lasso.cycle_pos - 1)?;
    super::print_counterexample(ev, &violated, &printables)?;
    let last_fp = match lasso.total == lasso.cycle_pos {
        true => Some(ev.fingerprint(&trace[lasso.cycle_pos - 1])?),
        false => ev.aliased_fingerprint(&printables[lasso.total - 1].aliased)?,
    };
    let back = if last_fp.map(|fp| fp.raw()) == Some(lasso.node_fp) {
        ev.record_trace_stuttering();
        ev.out().state(Ec::TLC_STATE_PRINT3, &[&(lasso.total + 1).to_string()]);
        (None, lasso.total)
    } else {
        let Some(back) = trace.get(lasso.total) else {
            return Err(EvalError::unimplemented("a LiveCheck1 counterexample that closes past the end of its behaviour".to_string()));
        };
        let action = back.ext().map(|e| e.action).expect("a simulated state knows its action");
        let label = ev.step_label(action, back.is_initial());
        ev.record_trace_back_to_state(lasso.cycle_pos as i32);
        ev.out().state(Ec::TLC_BACK_TO_STATE, &[&lasso.cycle_pos.to_string(), &label]);
        (next_action(action), lasso.cycle_pos)
    };
    if !ev.tool().has_postconditions() {
        return Ok(None);
    }
    let mut steps = Vec::with_capacity(printables.len());
    for (p, state) in printables.iter().zip(trace) {
        let record = ev.aliased_record(&p.aliased)?;
        let action = state.ext().and_then(|e| next_action(e.action));
        steps.push(tlars_tool::CounterExampleStep { number: state.level() as i32, record, action });
    }
    tlars_tool::counter_example_lasso(ev, &steps, Some(back), true).map(Some)
}

fn next_action(action: StepAction) -> Option<tlars_tool::ActionId> {
    match action {
        StepAction::Next(id) => Some(id),
        StepAction::Init(_) => None,
    }
}

/// One 2217 line: `new TLCStateInfo(s)` numbered by its place in the counterexample. Its
/// fingerprint is computed from the state as printed.
fn printable(ev: &mut Ev<'_>, state: &State, aliased: tlars_tool::Aliased, i: usize) -> Printable {
    let action = state.ext().map(|e| e.action).expect("a simulated state knows its action");
    Printable { label: ev.step_label(action, state.is_initial()), fp: None, aliased, number: i + 1 }
}
