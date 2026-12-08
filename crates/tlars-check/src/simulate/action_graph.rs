//! The simulator's action flow graph (`-simulate stats=basic|full`): how often a state the
//! behaviour reached through one action was followed by a state reached through another,
//! written as GraphViz to `<root>_actions.dot` (`Simulator.writeActionFlowGraph*`,
//! `DotActionWriter`). Nothing of it reaches the printed output.

use crate::cli::SimStats;
use std::io::Write;
use tlars_java::{JavaHashMap, JavaIntHashSet};
use tlars_tool::SpecAction;

/// `writeActionFlowGraph()`: the graph over `actions` (`getSpecActions()`) and `counts`, the
/// row-major matrix of `actionStats` summed over the workers.
pub(crate) fn render(stats: SimStats, actions: &[SpecAction], counts: &[u64]) -> String {
    let len = actions.len();
    let mut dot = DotActionWriter::new();
    match stats {
        SimStats::Full => {
            // `HashMap<String, Set<Integer>>` keyed by `con.toString()`, so the clusters
            // come in Java's iteration order.
            let mut clusters: JavaHashMap<String, JavaIntHashSet> = JavaHashMap::new();
            for (i, a) in actions.iter().enumerate() {
                let hash = tlars_java::string_hash_code(&a.context);
                let mut ids = clusters.get(&a.context, hash, |x, y| x == y).map_or_else(JavaIntHashSet::new, JavaIntHashSet::copy_of);
                ids.add(i as i32);
                clusters.put(a.context.clone(), hash, ids, |x, y| x == y);
            }
            for (con, ids) in clusters.iter() {
                // `Math.abs(hashCode())`, which leaves `Integer.MIN_VALUE` negative.
                let key = tlars_java::string_hash_code(con).wrapping_abs();
                dot.sub_graph_start(&key.to_string(), con);
                for id in ids.iter() {
                    dot.vertex(&actions[id as usize], id as usize);
                }
                dot.sub_graph_end();
            }
            dot.edges(actions, counts, len);
        }
        SimStats::Basic => {
            // Reduce the contexts of one definition to the first action that has it.
            let mut reduced: Vec<&SpecAction> = Vec::new();
            let mut to_reduced = vec![0; len];
            for (i, a) in actions.iter().enumerate() {
                let id = match reduced.iter().position(|r| r.definition == a.definition) {
                    Some(id) => id,
                    None => {
                        reduced.push(a);
                        reduced.len() - 1
                    }
                };
                to_reduced[i] = id;
            }
            let n = reduced.len();
            let mut reduced_counts = vec![0u64; n * n];
            for i in 0..len {
                for j in 0..len {
                    reduced_counts[to_reduced[i] * n + to_reduced[j]] += counts[i * len + j];
                }
            }
            for (i, a) in reduced.iter().enumerate() {
                dot.vertex(a, i);
            }
            let reduced: Vec<SpecAction> = reduced.into_iter().map(clone_action).collect();
            dot.edges(&reduced, &reduced_counts, n);
        }
    }
    dot.close()
}

fn clone_action(a: &SpecAction) -> SpecAction {
    SpecAction { label: a.label.clone(), is_init: a.is_init, definition: a.definition.clone(), context: a.context.clone() }
}

/// Writes `text` to `path`, as `new FileOutputStream(new File(name))` truncates it.
pub(crate) fn write(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let mut file = std::fs::File::create(path)?;
    file.write_all(text.as_bytes())
}

/// `tlc2.util.DotActionWriter`.
struct DotActionWriter {
    out: String,
}

impl DotActionWriter {
    fn new() -> Self {
        let mut out = String::from("digraph ActionGraph {\n");
        out.push_str("nodesep=0.35;\n");
        out.push_str("subgraph cluster_legend {\n");
        out.push_str("label = \"Coverage\";\n");
        out.push_str("node [shape=point] {\n");
        out.push_str("d0 [style = invis];\n");
        out.push_str("d1 [style = invis];\n");
        out.push_str("p0 [style = invis];\n");
        out.push_str("p0 [style = invis];\n");
        out.push_str("}\n");
        out.push_str("d0 -> d1 [label=unseen, color=\"green\", style=dotted]\n");
        out.push_str("p0 -> p1 [label=seen]\n");
        out.push_str("}\n");
        DotActionWriter { out }
    }

    fn vertex(&mut self, action: &SpecAction, id: usize) {
        self.out.push_str(&format!("{id} [shape=box,label=\"{}", action.label));
        if action.is_init {
            self.out.push_str("\",style = filled]");
        } else {
            self.out.push_str("\"]");
        }
        self.out.push('\n');
    }

    /// The edges of both kinds of graph: a seen pair with its weight, an unseen one dotted
    /// unless its sink is an initial predicate.
    fn edges(&mut self, actions: &[SpecAction], counts: &[u64], len: usize) {
        for i in 0..len {
            for j in 0..len {
                let l = counts[i * len + j];
                if l > 0 {
                    self.edge(i, j, loglog_weight(l));
                } else if !actions[j].is_init {
                    self.edge(i, j, 0.0);
                }
            }
        }
    }

    fn edge(&mut self, from: usize, to: usize, weight: f64) {
        self.out.push_str(&format!("{from} -> {to}"));
        if weight == 0.0 {
            self.out.push_str("[color=\"green\",style=dotted]");
        } else {
            self.out.push_str(&format!("[penwidth={}]", tlars_java::double_to_string(weight)));
        }
        self.out.push_str(";\n");
    }

    fn sub_graph_start(&mut self, key: &str, label: &str) {
        self.out.push_str(&format!("subgraph cluster_{key} {{\ncolor=\"white\"\nlabel=\"{label}\"\n"));
    }

    fn sub_graph_end(&mut self) {
        self.out.push_str("}\n");
    }

    fn close(mut self) -> String {
        self.out.push('}');
        self.out
    }
}

/// `BigDecimal.valueOf(log10(log10(l + 1) + 1)).setScale(2, HALF_UP).doubleValue()`.
fn loglog_weight(l: u64) -> f64 {
    let w = ((l as f64 + 1.0).log10() + 1.0).log10();
    round_half_up_2(&tlars_java::double_to_string(w))
}

/// `new BigDecimal(s).setScale(2, RoundingMode.HALF_UP).doubleValue()` for the text of a
/// non-negative finite `double` (`Double.toString`, plain or with an `E` exponent).
fn round_half_up_2(s: &str) -> f64 {
    let (mantissa, exponent) = match s.split_once('E') {
        Some((m, e)) => (m, e.parse::<i32>().expect("Double.toString exponent")),
        None => (s, 0),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    // The unscaled digits and the number of them after the point.
    let digits: Vec<u8> = int.bytes().chain(frac.bytes()).map(|b| b - b'0').collect();
    let scale = frac.len() as i32 - exponent;
    // Keep `digits.len() - (scale - 2)` digits, rounding on the first one dropped.
    let mut kept: Vec<u8> = if scale <= 2 {
        let mut d = digits.clone();
        d.extend(std::iter::repeat_n(0, (2 - scale) as usize));
        d
    } else {
        let drop = (scale - 2) as usize;
        let keep = digits.len().saturating_sub(drop);
        let first_dropped = if drop <= digits.len() { digits[keep] } else { 0 };
        let mut d = digits[..keep].to_vec();
        if first_dropped >= 5 {
            let mut i = d.len();
            loop {
                if i == 0 {
                    d.insert(0, 1);
                    break;
                }
                i -= 1;
                if d[i] == 9 {
                    d[i] = 0;
                } else {
                    d[i] += 1;
                    break;
                }
            }
        }
        d
    };
    while kept.len() < 3 {
        kept.insert(0, 0);
    }
    let split = kept.len() - 2;
    let shown = |d: &[u8]| d.iter().map(|&x| char::from(b'0' + x)).collect::<String>();
    format!("{}.{}", shown(&kept[..split]), shown(&kept[split..])).parse().expect("a decimal")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_half_up_at_two_places() {
        assert_eq!(round_half_up_2("0.11394335230683679"), 0.11);
        assert_eq!(round_half_up_2("0.125"), 0.13);
        assert_eq!(round_half_up_2("0.995"), 1.0);
        assert_eq!(round_half_up_2("1.0"), 1.0);
        assert_eq!(round_half_up_2("1.0E-4"), 0.0);
        assert_eq!(round_half_up_2("5.0E-3"), 0.01);
        assert_eq!(round_half_up_2("1.2345E7"), 12345000.0);
    }

    #[test]
    fn weight_of_one_transition() {
        // log10(log10(2) + 1) = 0.1139...
        assert_eq!(tlars_java::double_to_string(loglog_weight(1)), "0.11");
    }
}
