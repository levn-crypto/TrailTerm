//! Tarjan Strongly Connected Components (SCC) cycle detector (`DEV-15` / `S2-4`).
//! Strictly excludes self-loops (`source == target`) and outputs deterministic sorted rings.

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CycleGroup {
    pub members: Vec<String>,
    pub edge_pairs: Vec<(String, String)>,
}

impl CycleGroup {
    pub fn to_json(&self) -> Value {
        json!({
            "members": self.members,
            "edges": self.edge_pairs.iter().map(|(s, t)| json!({ "source": s, "target": t })).collect::<Vec<_>>(),
        })
    }
}

pub fn find_tarjan_cycles(edges: &[(String, String)]) -> Vec<CycleGroup> {
    let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (u, v) in edges {
        if u == v {
            continue; // exclude self-loops
        }
        adj.entry(u.clone()).or_default().insert(v.clone());
        adj.entry(v.clone()).or_default();
    }

    let nodes: Vec<String> = adj.keys().cloned().collect();
    let mut index_counter = 0usize;
    let mut indices: HashMap<String, usize> = HashMap::new();
    let mut lowlink: HashMap<String, usize> = HashMap::new();
    let mut on_stack: HashMap<String, bool> = HashMap::new();
    let mut stack: Vec<String> = Vec::new();
    let mut sccs: Vec<Vec<String>> = Vec::new();

    #[allow(clippy::too_many_arguments)]
    fn strongconnect(
        v: &str,
        adj: &BTreeMap<String, BTreeSet<String>>,
        index_counter: &mut usize,
        indices: &mut HashMap<String, usize>,
        lowlink: &mut HashMap<String, usize>,
        on_stack: &mut HashMap<String, bool>,
        stack: &mut Vec<String>,
        sccs: &mut Vec<Vec<String>>,
    ) {
        let idx = *index_counter;
        *index_counter += 1;
        indices.insert(v.to_string(), idx);
        lowlink.insert(v.to_string(), idx);
        stack.push(v.to_string());
        on_stack.insert(v.to_string(), true);

        if let Some(neighbors) = adj.get(v) {
            for w in neighbors {
                if !indices.contains_key(w) {
                    strongconnect(w, adj, index_counter, indices, lowlink, on_stack, stack, sccs);
                    let lw = lowlink[w];
                    let lv = lowlink[v];
                    lowlink.insert(v.to_string(), lv.min(lw));
                } else if *on_stack.get(w).unwrap_or(&false) {
                    let iw = indices[w];
                    let lv = lowlink[v];
                    lowlink.insert(v.to_string(), lv.min(iw));
                }
            }
        }

        if lowlink[v] == indices[v] {
            let mut comp = Vec::new();
            while let Some(w) = stack.pop() {
                on_stack.insert(w.clone(), false);
                let done = w == v;
                comp.push(w);
                if done {
                    break;
                }
            }
            if comp.len() >= 2 {
                comp.sort();
                sccs.push(comp);
            }
        }
    }

    for n in &nodes {
        if !indices.contains_key(n) {
            strongconnect(
                n,
                &adj,
                &mut index_counter,
                &mut indices,
                &mut lowlink,
                &mut on_stack,
                &mut stack,
                &mut sccs,
            );
        }
    }

    sccs.sort();
    sccs.into_iter()
        .map(|members| {
            let set: BTreeSet<&str> = members.iter().map(String::as_str).collect();
            let mut edge_pairs = Vec::new();
            for m in &members {
                if let Some(nbrs) = adj.get(m) {
                    for nb in nbrs {
                        if set.contains(nb.as_str()) {
                            edge_pairs.push((m.clone(), nb.clone()));
                        }
                    }
                }
            }
            CycleGroup { members, edge_pairs }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_scc_cycles_and_ignores_self_loops() {
        let edges = vec![
            ("a.py".into(), "b.py".into()),
            ("b.py".into(), "c.py".into()),
            ("c.py".into(), "a.py".into()),
            ("d.py".into(), "d.py".into()), // self-loop ignored
            ("a.py".into(), "e.py".into()),
        ];
        let cycles = find_tarjan_cycles(&edges);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].members, vec!["a.py", "b.py", "c.py"]);
        assert_eq!(cycles[0].edge_pairs.len(), 3);
    }
}
