// SPDX-License-Identifier: GPL-3.0-only

//! The order modules run in. A cycle breaks at its lowest module id: the
//! cables into it from modules not yet run become back edges, which read the
//! previous frame.

use std::collections::{BTreeSet, HashMap};

use crate::patch::{ModuleId, Patch};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub order: Vec<ModuleId>,
    /// Indices into `patch.cables`.
    pub back_edges: Vec<usize>,
}

/// Whether `start` can reach itself through cables between `remaining` modules.
fn on_cycle(patch: &Patch, remaining: &BTreeSet<ModuleId>, start: ModuleId) -> bool {
    let mut seen = BTreeSet::new();
    let mut stack = vec![start];
    while let Some(id) = stack.pop() {
        for c in patch.cables.iter().filter(|c| c.from.0 == id && remaining.contains(&c.to.0)) {
            if c.to.0 == start { return true; }
            if seen.insert(c.to.0) { stack.push(c.to.0); }
        }
    }
    false
}

pub fn plan(patch: &Patch) -> Plan {
    let mut indegree: HashMap<ModuleId, usize> = patch.modules.iter().map(|m| (m.id, 0)).collect();
    for c in &patch.cables {
        if indegree.contains_key(&c.from.0) {
            if let Some(d) = indegree.get_mut(&c.to.0) { *d += 1; }
        }
    }
    let mut remaining: BTreeSet<ModuleId> = indegree.keys().copied().collect();
    let mut ready: BTreeSet<ModuleId> = indegree.iter().filter(|(_, d)| **d == 0).map(|(id, _)| *id).collect();
    let mut plan = Plan::default();
    while !remaining.is_empty() {
        let next = match ready.pop_first() {
            Some(id) => id,
            None => {
                // Every remaining module waits on another remaining one, so some of them lie on a cycle.
                let first = remaining.iter().copied().find(|&id| on_cycle(patch, &remaining, id)).expect("a stuck plan has a cycle");
                for (k, c) in patch.cables.iter().enumerate() {
                    if c.to.0 == first && remaining.contains(&c.from.0) { plan.back_edges.push(k); }
                }
                first
            }
        };
        remaining.remove(&next);
        plan.order.push(next);
        for c in patch.cables.iter().filter(|c| c.from.0 == next && remaining.contains(&c.to.0)) {
            let d = indegree.get_mut(&c.to.0).expect("module of the patch");
            *d = d.saturating_sub(1);
            if *d == 0 { ready.insert(c.to.0); }
        }
    }
    plan.back_edges.sort_unstable();
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patch::{tests::shader, Edit};

    fn patch(n: u32, cables: &[(u32, u32)]) -> Patch {
        let def = shader("fx", &["in"], &[], &["out"]);
        let mut patch = Patch::default();
        for _ in 0..n { patch.apply(Edit::Add { kind: def.clone(), position: None }).unwrap(); }
        for &(a, b) in cables {
            patch.cables.push(crate::patch::Cable { from: (ModuleId(a), 0), to: (ModuleId(b), 0) });
        }
        patch
    }

    #[test]
    fn chain_runs_in_order() {
        let p = plan(&patch(3, &[(2, 3), (1, 2)]));
        assert_eq!(p.order, [ModuleId(1), ModuleId(2), ModuleId(3)]);
        assert!(p.back_edges.is_empty());
        let p = plan(&patch(3, &[(3, 2), (2, 1)]));
        assert_eq!(p.order, [ModuleId(3), ModuleId(2), ModuleId(1)]);
    }

    #[test]
    fn loop_has_one_back_edge() {
        let p = plan(&patch(2, &[(1, 2), (2, 1)]));
        assert_eq!(p.order, [ModuleId(1), ModuleId(2)]);
        assert_eq!(p.back_edges, [1]);
        let p = plan(&patch(1, &[(1, 1)]));
        assert_eq!(p.back_edges, [0]);
    }

    #[test]
    fn a_cycle_breaks_at_the_lowest_module_on_it_not_the_lowest_downstream() {
        // 1 only hangs off the loop 2 <-> 3: it must run after both.
        let p = plan(&patch(3, &[(2, 3), (3, 2), (3, 1)]));
        assert_eq!(p.order, [ModuleId(2), ModuleId(3), ModuleId(1)]);
        assert_eq!(p.back_edges, [1]);
    }

    #[test]
    fn independent_loops_each_get_one_back_edge() {
        let p = plan(&patch(4, &[(1, 2), (2, 1), (3, 4), (4, 3)]));
        assert_eq!(p.order, [ModuleId(1), ModuleId(2), ModuleId(3), ModuleId(4)]);
        assert_eq!(p.back_edges, [1, 3]);
    }

    #[test]
    fn a_cable_from_a_missing_module_does_not_hold_its_target_back() {
        let p = plan(&patch(2, &[(9, 1), (1, 2)]));
        assert_eq!(p.order, [ModuleId(1), ModuleId(2)]);
        assert!(p.back_edges.is_empty());
    }
}
