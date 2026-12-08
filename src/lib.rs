#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-service-dependency: systemd unit dependency graph.
//!
//! Parses [Unit] dependency directives (Before=/After=/Wants=/
//! Requires=/Conflicts=/PartOf=) from unit files and builds a directed
//! dependency graph with cycle detection and topological ordering.
//!
//! Env: none.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Dependency kinds from systemd.unit(5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DepKind {
    /// This unit must start before the target.
    Before,
    /// This unit must start after the target.
    After,
    /// Wants dependency (weak).
    Wants,
    /// Requires dependency (strong).
    Requires,
    /// Conflicts (mutually exclusive).
    Conflicts,
    /// Bound to target lifecycle.
    PartOf,
    /// Upholds (newer systemd).
    Upholds,
}

impl DepKind {
    /// Parse a directive name to a kind.
    pub fn from_directive(name: &str) -> Option<Self> {
        match name {
            "Before" => Some(Self::Before),
            "After" => Some(Self::After),
            "Wants" => Some(Self::Wants),
            "Requires" => Some(Self::Requires),
            "Conflicts" => Some(Self::Conflicts),
            "PartOf" => Some(Self::PartOf),
            "Upholds" => Some(Self::Upholds),
            _ => None,
        }
    }
    /// Inverse ordering kind.
    pub fn inverse(self) -> Self {
        match self {
            Self::Before => Self::After,
            Self::After => Self::Before,
            other => other,
        }
    }
}

/// Parsed [Unit] section deps of a unit file.
#[derive(Debug, Clone, Default)]
pub struct UnitDeps {
    /// unit name (file stem, e.g. "foo.service").
    pub unit: String,
    /// Directives collected: kind → targets.
    pub deps: BTreeMap<DepKind, BTreeSet<String>>,
}

impl UnitDeps {
    /// All dep targets regardless of kind.
    pub fn all_targets(&self) -> BTreeSet<String> {
        self.deps.values().flatten().cloned().collect()
    }
    /// Ordering edges (Before/After) only.
    pub fn ordering_edges(&self) -> Vec<(DepKind, String)> {
        let mut v = Vec::new();
        for kind in [DepKind::Before, DepKind::After] {
            if let Some(set) = self.deps.get(&kind) {
                for t in set {
                    v.push((kind, t.clone()));
                }
            }
        }
        v
    }
}

/// Parse a unit file's [Unit] dependency directives.
pub fn parse_unit_deps(unit_name: &str, text: &str) -> UnitDeps {
    let mut ud = UnitDeps {
        unit: unit_name.to_string(),
        deps: BTreeMap::new(),
    };
    let mut in_unit = false;
    let mut pending_key: Option<(DepKind, String)> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_unit = line == "[Unit]";
            continue;
        }
        if !in_unit || line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        // Handle continuation of previous key.
        if let Some((kind, ref mut acc)) = pending_key {
            let cont = line.trim_end_matches('\\').trim();
            if !cont.is_empty() {
                acc.push(' ');
                acc.push_str(cont);
            }
            if !line.ends_with('\\') {
                for t in acc.split_whitespace() {
                    ud.deps.entry(kind).or_default().insert(t.to_string());
                }
                pending_key = None;
            }
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let Some(kind) = DepKind::from_directive(key) else {
            continue;
        };
        let val = val.trim();
        if val.ends_with('\\') {
            pending_key = Some((kind, val.trim_end_matches('\\').trim().to_string()));
        } else {
            for t in val.split_whitespace() {
                ud.deps.entry(kind).or_default().insert(t.to_string());
            }
        }
    }
    // Flush pending.
    if let Some((kind, acc)) = pending_key {
        for t in acc.split_whitespace() {
            ud.deps.entry(kind).or_default().insert(t.to_string());
        }
    }
    ud
}

/// Dependency graph over unit names.
#[derive(Debug, Default)]
pub struct DepGraph {
    /// unit → deps it depends on (all kinds).
    pub edges: BTreeMap<String, BTreeSet<String>>,
    /// unit → units that depend on it (reverse).
    pub reverse: BTreeMap<String, BTreeSet<String>>,
    /// unit → kinds of its outgoing edges.
    pub kinds: BTreeMap<(String, String), BTreeSet<DepKind>>,
}

impl DepGraph {
    /// Insert a unit's parsed deps.
    pub fn add_unit(&mut self, ud: &UnitDeps) {
        for (kind, targets) in &ud.deps {
            for t in targets {
                self.edges
                    .entry(ud.unit.clone())
                    .or_default()
                    .insert(t.clone());
                self.reverse
                    .entry(t.clone())
                    .or_default()
                    .insert(ud.unit.clone());
                self.kinds
                    .entry((ud.unit.clone(), t.clone()))
                    .or_default()
                    .insert(*kind);
            }
        }
        self.edges.entry(ud.unit.clone()).or_default();
    }

    /// Direct dependencies of a unit.
    pub fn deps_of(&self, unit: &str) -> BTreeSet<String> {
        self.edges.get(unit).cloned().unwrap_or_default()
    }

    /// Reverse dependencies (who depends on this unit).
    pub fn required_by(&self, unit: &str) -> BTreeSet<String> {
        self.reverse.get(unit).cloned().unwrap_or_default()
    }

    /// Kinds on edge a→b.
    pub fn edge_kinds(&self, a: &str, b: &str) -> BTreeSet<DepKind> {
        self.kinds
            .get(&(a.to_string(), b.to_string()))
            .cloned()
            .unwrap_or_default()
    }

    /// Detect cycles via DFS; returns first cycle found.
    pub fn find_cycle(&self) -> Option<Vec<String>> {
        #[derive(PartialEq)]
        enum Mark {
            Temp,
            Perm,
        }
        let mut state: BTreeMap<String, Mark> = BTreeMap::new();
        let mut stack: Vec<String> = Vec::new();
        fn dfs(
            g: &DepGraph,
            node: &str,
            state: &mut BTreeMap<String, Mark>,
            stack: &mut Vec<String>,
        ) -> Option<Vec<String>> {
            state.insert(node.to_string(), Mark::Temp);
            stack.push(node.to_string());
            for next in g.deps_of(node) {
                match state.get(&next) {
                    Some(Mark::Temp) => {
                        let pos = stack.iter().position(|n| n == &next).unwrap_or(0);
                        let mut cyc = stack[pos..].to_vec();
                        cyc.push(next);
                        return Some(cyc);
                    }
                    Some(Mark::Perm) => continue,
                    None => {
                        if let Some(c) = dfs(g, &next, state, stack) {
                            return Some(c);
                        }
                    }
                }
            }
            stack.pop();
            state.insert(node.to_string(), Mark::Perm);
            None
        }
        for unit in self.edges.keys() {
            if !state.contains_key(unit) {
                if let Some(c) = dfs(self, unit, &mut state, &mut stack) {
                    return Some(c);
                }
            }
        }
        None
    }

    /// Topological order (Kahn): dependencies before dependents.
    /// Returns Err(cycle) if cyclic.
    pub fn topo_order(&self) -> Result<Vec<String>, Vec<String>> {
        // edges: unit → its deps. For ordering we need dep → dependents.
        let mut indeg: BTreeMap<String, usize> = BTreeMap::new();
        let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for u in self.edges.keys() {
            indeg.entry(u.clone()).or_insert(0);
        }
        for targets in self.edges.values() {
            for t in targets {
                indeg.entry(t.clone()).or_insert(0);
            }
        }
        for (from, targets) in &self.edges {
            for t in targets {
                // dep t must come before dependent `from`.
                adj.entry(t.clone()).or_default().push(from.clone());
                *indeg.get_mut(from).unwrap() += 1;
            }
        }
        let mut ready: BTreeSet<String> = indeg
            .iter()
            .filter(|(_, &d)| d == 0)
            .map(|(u, _)| u.clone())
            .collect();
        let mut order = Vec::new();
        while let Some(u) = ready.iter().next().cloned() {
            ready.remove(&u);
            order.push(u.clone());
            if let Some(dependents) = adj.get(&u) {
                for d in dependents {
                    let deg = indeg.get_mut(d).unwrap();
                    *deg -= 1;
                    if *deg == 0 {
                        ready.insert(d.clone());
                    }
                }
            }
        }
        if order.len() == indeg.len() {
            Ok(order)
        } else {
            Err(self.find_cycle().unwrap_or_default())
        }
    }
}

/// Scan a directory of unit files (*.service/*.timer/etc.) building a graph.
pub fn scan_unit_dir(dir: &Path) -> std::io::Result<DepGraph> {
    let mut g = DepGraph::default();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path: PathBuf = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !(name.ends_with(".service")
            || name.ends_with(".timer")
            || name.ends_with(".socket")
            || name.ends_with(".target")
            || name.ends_with(".mount")
            || name.ends_with(".automount")
            || name.ends_with(".path")
            || name.ends_with(".slice")
            || name.ends_with(".scope"))
        {
            continue;
        }
        if let Ok(text) = fs::read_to_string(&path) {
            let ud = parse_unit_deps(name, &text);
            g.add_unit(&ud);
        }
    }
    Ok(g)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNIT_A: &str =
        "[Unit]\nDescription=A\nAfter=network.target\nRequires=dbus.service\nWants=foo.service\n";
    const UNIT_B: &str = "[Unit]\nBefore=a.service\nAfter=zzz.target\n";

    #[test]
    fn parse_basic_deps() {
        let ud = parse_unit_deps("a.service", UNIT_A);
        assert_eq!(
            ud.deps[&DepKind::After],
            ["network.target".to_string()].into()
        );
        assert!(ud.deps[&DepKind::Requires].contains("dbus.service"));
        assert!(ud.deps[&DepKind::Wants].contains("foo.service"));
    }

    #[test]
    fn parse_continuation() {
        let text = "[Unit]\nAfter=a.service \\\n    b.service \\\n    c.service\n";
        let ud = parse_unit_deps("x.service", text);
        let after = &ud.deps[&DepKind::After];
        assert!(after.contains("a.service"));
        assert!(after.contains("b.service"));
        assert!(after.contains("c.service"));
    }

    #[test]
    fn ignores_non_unit_section() {
        let text = "[Service]\nAfter=should-not-parse.service\n[Unit]\nAfter=real.service\n";
        let ud = parse_unit_deps("x.service", text);
        assert!(ud.deps[&DepKind::After].contains("real.service"));
        assert!(!ud.deps[&DepKind::After].contains("should-not-parse.service"));
    }

    #[test]
    fn graph_reverse_deps() {
        let mut g = DepGraph::default();
        g.add_unit(&parse_unit_deps("a.service", UNIT_A));
        g.add_unit(&parse_unit_deps("b.service", UNIT_B));
        assert!(g.deps_of("a.service").contains("dbus.service"));
        assert!(g.required_by("dbus.service").contains("a.service"));
        assert!(g
            .edge_kinds("a.service", "dbus.service")
            .contains(&DepKind::Requires));
    }

    #[test]
    fn topo_orders_deps_first() {
        let mut g = DepGraph::default();
        g.add_unit(&parse_unit_deps(
            "app.service",
            "[Unit]\nAfter=dbus.service network.target\n",
        ));
        g.add_unit(&parse_unit_deps("dbus.service", "[Unit]\n"));
        g.add_unit(&parse_unit_deps("network.target", "[Unit]\n"));
        let order = g.topo_order().unwrap();
        let pos = |u: &str| order.iter().position(|x| x == u).unwrap();
        assert!(pos("dbus.service") < pos("app.service"));
        assert!(pos("network.target") < pos("app.service"));
    }

    #[test]
    fn detects_cycle() {
        let mut g = DepGraph::default();
        g.add_unit(&parse_unit_deps("a.service", "[Unit]\nAfter=b.service\n"));
        g.add_unit(&parse_unit_deps("b.service", "[Unit]\nAfter=a.service\n"));
        let cyc = g.find_cycle().expect("cycle expected");
        assert!(cyc.len() >= 2);
        assert!(g.topo_order().is_err());
    }

    #[test]
    fn scan_dir_real() {
        let dir = std::env::temp_dir().join(format!("dep-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("x.service"), UNIT_A).unwrap();
        fs::write(dir.join("y.service"), UNIT_B).unwrap();
        fs::write(dir.join("ignore.txt"), "not a unit").unwrap();
        let g = scan_unit_dir(&dir).unwrap();
        assert_eq!(g.edges.len(), 2);
        fs::remove_dir_all(&dir).ok();
    }
}
