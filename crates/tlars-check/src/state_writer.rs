//! `-dump`: `tlc2.util.StateWriter`, which lists every distinct state, and
//! `DotStateWriter` (`-dump dot,...`), which writes the state graph in GraphViz.
//!
//! Both sit on a `PrintWriter` over the file, so nothing reaches the file before `close()`
//! unless the dot writer flushes (its header, and each snapshot), and a failed write is
//! swallowed as `PrintWriter` swallows it.

use crate::cli::DumpArgs;
use std::io::Write;
use std::path::Path;
use tlars_java::JavaHashMap;
use tlars_java::sync::Mutex;
use tlars_tool::{ActionId, Aliased, Ev, EvalError, EvalResult, Fp, State};

/// `IStateWriter.IsUnseen`, `IsSeen` and `IsNotInModel`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flags {
    Unseen,
    Seen,
    NotInModel,
}

/// One end of an edge: the state, its fingerprint and its level (`TLCState.getLevel()`).
#[derive(Clone, Copy)]
pub(crate) struct Node<'s> {
    pub(crate) state: &'s State,
    pub(crate) fp: Fp,
    pub(crate) level: u32,
}

pub(crate) struct StateWriter {
    /// `StateWriter.fname`, resolved against the directory the run started in.
    path: std::path::PathBuf,
    /// Where `snapshot()` copies the file: `fname.replace(".dot", "_snapshot.dot")`.
    snapshot_path: std::path::PathBuf,
    inner: Mutex<Inner>,
}

struct Inner {
    out: std::io::BufWriter<std::fs::File>,
    /// `StateWriter.stateNum`.
    state_num: u64,
    dot: Option<Dot>,
}

struct Dot {
    colorize: bool,
    action_labels: bool,
    snapshot: bool,
    constrained: bool,
    stuttering: bool,
    /// `strict`: the `cfp ^ sfp` of each edge already written.
    strict: Option<std::collections::BTreeSet<u64>>,
    /// `rankToNodes`, a `HashMap<Integer, Set<Long>>`.
    rank_to_nodes: JavaHashMap<i32, JavaHashMap<i64, ()>>,
    /// `actionToColors`, a `HashMap<String, Integer>`.
    action_to_colors: JavaHashMap<String, i32>,
    color_gen: i32,
}

/// `DotStateWriter.dotColorScheme`.
const DOT_COLOR_SCHEME: &str = "paired12";

/// `Long.hashCode`.
fn long_hash(v: i64) -> i32 {
    (v ^ ((v as u64) >> 32) as i64) as i32
}

/// `String.trim()`: every char up to `' '` goes at both ends.
fn java_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= ' ')
}

/// `DotStateWriter.states2dot`: quotes and backslashes escaped, trimmed, and the newlines left
/// inside written as `\n`.
fn states2dot(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    java_trim(&escaped).replace('\n', "\\n")
}

impl StateWriter {
    /// `new StateWriter(dumpFile)` or `new DotStateWriter(dumpFile, ...)`, with `${metadir}`
    /// in the name replaced first (`TLC.java:1285-1302`). `Err` is the file name TLC
    /// reports, after `FileUtil.newBFOS` printed that it cannot write to it.
    pub(crate) fn open(dump: &DumpArgs, metadir: &str, cwd: &Path) -> Result<StateWriter, String> {
        let (file, dot) = match dump {
            DumpArgs::Plain { file } => (file, None),
            DumpArgs::Dot { file, colorize, action_labels, snapshot, constrained, stuttering, strict } => (
                file,
                Some(Dot {
                    colorize: *colorize,
                    action_labels: *action_labels,
                    snapshot: *snapshot,
                    constrained: *constrained,
                    stuttering: *stuttering,
                    strict: strict.then(std::collections::BTreeSet::new),
                    rank_to_nodes: JavaHashMap::new(),
                    action_to_colors: JavaHashMap::new(),
                    color_gen: 1,
                }),
            ),
        };
        let file_name = if file.starts_with("${metadir}") { file.replace("${metadir}", metadir) } else { file.clone() };
        let path = cwd.join(&file_name);
        let snapshot_path = cwd.join(file_name.replace(".dot", "_snapshot.dot"));
        let out = std::fs::File::create(&path).map_err(|_| file_name.clone())?;
        let mut out = std::io::BufWriter::new(out);
        if let Some(dot) = &dot {
            // `prefix + "digraph DiskGraph {\n"`, where the constructor `TLC` calls passes
            // `"strict "` whatever the `strict` flag says.
            let _ = out.write_all(b"strict digraph DiskGraph {\n"); // strict removes redundant edges
            let _ = out.write_all(b"node [shape=box,style=rounded]\n");
            if dot.colorize {
                let _ = writeln!(out, "edge [colorscheme=\"{DOT_COLOR_SCHEME}\"]");
            }
            let _ = out.write_all(b"nodesep=0.35;\n");
            let _ = out.write_all(b"subgraph cluster_graph {\n");
            let _ = out.write_all(b"color=\"white\";\n");
            let _ = out.flush();
        }
        Ok(StateWriter { path, snapshot_path, inner: Mutex::new(Inner { out, state_num: 1, dot }) })
    }

    /// `isConstrained()`: only a dot writer asked for it records the states the
    /// constraints exclude.
    pub(crate) fn is_constrained(&self) -> bool {
        self.inner.lock().dot.as_ref().is_some_and(|d| d.constrained)
    }

    /// `writeState(state)`: an initial state.
    pub(crate) fn write_state(&self, ev: &mut Ev<'_>, node: Node<'_>) -> EvalResult<()> {
        let mut inner = self.inner.lock();
        if inner.dot.is_none() {
            return Self::write_plain(&mut inner, ev, node.state);
        }
        let _ = write!(inner.out, "{} [label=\"", node.fp.raw() as i64);
        let label = states2dot(&Self::alias_text(ev, node.state)?);
        let _ = writeln!(inner.out, "{label}\",style = filled]");
        Self::maintain_ranks(&mut inner, node);
        self.snapshot_if_asked(&mut inner)
    }

    /// `StateWriter.writeState(TLCState)`.
    fn write_plain(inner: &mut Inner, ev: &mut Ev<'_>, state: &State) -> EvalResult<()> {
        let text = ev.print_state(state, None)?;
        let _ = write!(inner.out, "State {}:\n{text}\n", inner.state_num);
        inner.state_num += 1;
        Ok(())
    }

    /// `writeState(state, successor, flags, action[, pred])`: a step of the next-state
    /// relation. `action` is `None` for DFID, which passes none; `pred` is the location of
    /// the conjunct or constraint that excluded the successor.
    pub(crate) fn write_successor(
        &self,
        ev: &mut Ev<'_>,
        state: Node<'_>,
        successor: Node<'_>,
        flags: Flags,
        action: Option<ActionId>,
        pred: Option<&str>,
    ) -> EvalResult<()> {
        let mut inner = self.inner.lock();
        if inner.dot.is_none() {
            return if flags == Flags::Seen { Ok(()) } else { Self::write_plain(&mut inner, ev, successor.state) };
        }
        let dot = inner.dot.as_mut().expect("a dot writer");
        let (cfp, sfp) = (state.fp.raw(), successor.fp.raw());
        if let Some(strict) = dot.strict.as_mut()
            && !strict.insert(cfp ^ sfp)
        {
            return Ok(());
        }
        let mut text = format!("{} -> {}", cfp as i64, sfp as i64);
        if let Some(action) = action {
            text.push_str(&Self::transition_label(dot, ev, action, pred));
        }
        text.push_str(";\n");
        if flags != Flags::Seen {
            text.push_str(&format!("{} [label=\"", sfp as i64));
        }
        // Written before the label is evaluated, so that it stays in the file if that fails.
        let _ = inner.out.write_all(text.as_bytes());
        if flags != Flags::Seen {
            let label = if ev.tool().globals().difftrace {
                Self::alias_diff(ev, state.state, successor.state)?
            } else {
                Self::alias_text(ev, successor.state)?
            };
            let _ = write!(inner.out, "{}\",tooltip=\"", states2dot(&label));
            let tooltip = states2dot(&ev.print_state(successor.state, None)?);
            let style = if flags == Flags::NotInModel { ",style = filled, fillcolor=lightyellow" } else { "" };
            let _ = writeln!(inner.out, "{tooltip}\"{style}];");
        }
        Self::maintain_ranks(&mut inner, state);
        self.snapshot_if_asked(&mut inner)
    }

    /// `writeState(state, state, IsUnseen, Visualization.STUTTERING)`, which liveness
    /// checking adds for every expanded state. The plain writer lists the state again.
    pub(crate) fn write_stuttering(&self, ev: &mut Ev<'_>, state: Node<'_>) -> EvalResult<()> {
        let mut inner = self.inner.lock();
        if inner.dot.is_none() {
            return Self::write_plain(&mut inner, ev, state.state);
        }
        if !inner.dot.as_ref().is_some_and(|d| d.stuttering) {
            return Ok(());
        }
        let cfp = state.fp.raw();
        if let Some(strict) = inner.dot.as_mut().and_then(|d| d.strict.as_mut())
            && !strict.insert(0)
        {
            // `strict.add(cfp ^ sfp)` with `sfp == cfp`.
            return Ok(());
        }
        let _ = writeln!(inner.out, "{} -> {} [style=\"dashed\",color=\"lightgray\"];", cfp as i64, cfp as i64);
        Self::maintain_ranks(&mut inner, state);
        self.snapshot_if_asked(&mut inner)
    }

    /// `close()`: the dot writer appends its ranks, the end of the graph and, for more than
    /// one colour, the legend.
    pub(crate) fn close(&self) {
        let mut inner = self.inner.lock();
        if let Some(dot) = inner.dot.as_ref() {
            let tail = Self::dot_tail(dot);
            let _ = inner.out.write_all(tail.as_bytes());
        }
        let _ = inner.out.flush();
    }

    /// `state.evalStateLevelAlias().toString()`.
    fn alias_text(ev: &mut Ev<'_>, state: &State) -> EvalResult<String> {
        if !ev.tool().has_alias() {
            return ev.print_state(state, None);
        }
        let aliased = ev.eval_state_level_alias(state)?;
        ev.print_aliased(&aliased, None)
    }

    /// The label `-difftrace` gives a successor: what differs from the predecessor, each of
    /// them as its ALIAS shows it. TLC evaluates the successor's ALIAS first, and the
    /// predecessor's only if the successor's is a record.
    fn alias_diff(ev: &mut Ev<'_>, state: &State, successor: &State) -> EvalResult<String> {
        if !ev.tool().has_alias() {
            return ev.print_state(successor, Some(state));
        }
        let aliased = ev.eval_state_level_alias(successor)?;
        let prev = if aliased.is_record() { ev.eval_state_level_alias(state)? } else { Aliased::of_state(state) };
        ev.print_aliased(&aliased, Some(&prev))
    }

    /// `maintainRanks(state)`.
    fn maintain_ranks(inner: &mut Inner, node: Node<'_>) {
        let Some(dot) = inner.dot.as_mut() else { return };
        let level = node.level as i32;
        let fp = node.fp.raw() as i64;
        // `computeIfAbsent(level, k -> new HashSet<Long>()).add(fp)`.
        if dot.rank_to_nodes.get(&level, level, |a, b| a == b).is_none() {
            dot.rank_to_nodes.put(level, level, JavaHashMap::new(), |a, b| a == b);
        }
        let set = dot.rank_to_nodes.get_mut(&level, level, |a, b| a == b).expect("just inserted");
        if set.get(&fp, long_hash(fp), |a, b| a == b).is_none() {
            set.put(fp, long_hash(fp), (), |a, b| a == b);
        }
    }

    /// `dotTransitionLabel(state, successor, action, pred)`.
    fn transition_label(dot: &mut Dot, ev: &mut Ev<'_>, action: ActionId, pred: Option<&str>) -> String {
        let color = if dot.colorize { Self::action_color(dot, ev.action_name(action)).to_string() } else { "black".to_string() };
        let name = if dot.action_labels {
            let signature = ev.action_signature(action).replace('\\', "\\\\").replace('"', "\\\"");
            java_trim(&signature).to_string()
        } else {
            String::new()
        };
        let pred = pred.map(|p| format!("\n{p}")).unwrap_or_default();
        format!(" [label=\"{name}{pred}\",color=\"{color}\",fontcolor=\"{color}\"]")
    }

    /// `getActionColor(action)`: a new colour per action name, the first being 2.
    fn action_color(dot: &mut Dot, name: String) -> i32 {
        let hash = tlars_java::string_hash_code(&name);
        if let Some(&c) = dot.action_to_colors.get(&name, hash, |a, b| a == b) {
            return c;
        }
        dot.color_gen += 1;
        dot.action_to_colors.put(name, hash, dot.color_gen, |a, b| a == b);
        dot.color_gen
    }

    /// The ranks, the end of the main subgraph, the legend and the end of the graph, as
    /// `close()` and `snapshot()` both write them.
    fn dot_tail(dot: &Dot) -> String {
        let mut text = String::new();
        for (_, nodes) in dot.rank_to_nodes.iter() {
            text.push_str("{rank = same; ");
            for (fp, _) in nodes.iter() {
                text.push_str(&format!("{fp};"));
            }
            text.push_str("}\n");
        }
        text.push_str("}\n");
        if dot.colorize && dot.action_to_colors.len() > 1 {
            text.push_str(&Self::dot_legend(dot));
        }
        text.push('}');
        text
    }

    /// `dotLegend("DotLegend", actionToColors.keySet())`.
    fn dot_legend(dot: &Dot) -> String {
        let mut text = String::from("subgraph cluster_legend {graph[style=bold];label = \"Next State Actions\" style=\"solid\"\n");
        text.push_str(&format!("node [ labeljust=\"l\",colorscheme=\"{DOT_COLOR_SCHEME}\",style=filled,shape=record ]\n"));
        for (action, color) in dot.action_to_colors.iter() {
            text.push_str(&format!("{} [label=\"{action}\",fillcolor={color}]\n", action.replace('!', ":")));
        }
        text.push('}');
        text
    }

    /// `snapshot()` when `-dump dot,snapshot`: the file so far, copied next to it with the
    /// graph closed.
    fn snapshot_if_asked(&self, inner: &mut Inner) -> EvalResult<()> {
        let Some(dot) = inner.dot.as_ref() else { return Ok(()) };
        if !dot.snapshot {
            return Ok(());
        }
        let tail = Self::dot_tail(dot);
        let _ = inner.out.flush();
        let copied = std::fs::copy(&self.path, &self.snapshot_path).and_then(|_| {
            let mut f = std::fs::OpenOptions::new().append(true).open(&self.snapshot_path)?;
            f.write_all(tail.as_bytes())
        });
        // `e.printStackTrace(); throw new RuntimeException(e)`.
        copied.map_err(|_| EvalError::unimplemented("a -dump dot snapshot that fails to write (M5)".into()))
    }
}
