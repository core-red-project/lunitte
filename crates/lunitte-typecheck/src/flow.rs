//! Generic code is compiled once per set of types, so no chain of calls or
//! values may come back to where it started with a larger one.

use crate::types::Type;
use std::collections::{BTreeMap, BTreeSet};

/// A type parameter: the function, method or type that declares it, and its name.
pub type Node = (String, String);

#[derive(Default)]
pub struct Flows {
    /// What each parameter is handed on to.
    edges: BTreeMap<Node, BTreeSet<Node>>,
    /// The edges that hand on a larger type, with the item that writes each.
    grows: Vec<(Node, Node, usize)>,
}

impl Flows {
    /// Inside `from`, whose parameters are `open`, `to` is given `arg`.
    pub fn record<'n>(
        &mut self,
        from: &str,
        open: impl Iterator<Item = &'n String>,
        to: &Node,
        arg: &Type,
        item: usize,
    ) {
        let arg = arg.peeled();
        for name in open {
            let gone = BTreeMap::from([(name.clone(), Type::Void)]);
            if arg.substitute(&gone) == *arg {
                continue;
            }
            let from = (from.to_owned(), name.clone());
            let same = matches!(arg, Type::Param(p) if p == name);
            if !same {
                self.grows.push((from.clone(), to.clone(), item));
            }
            self.edges.entry(from).or_default().insert(to.clone());
        }
    }

    /// `to` is `from` under another name.
    pub fn alias(&mut self, from: Node, to: Node) {
        self.edges.entry(from).or_default().insert(to);
    }

    /// Each item that starts a chain of ever larger types, with its name.
    pub fn endless(&self) -> BTreeMap<usize, &str> {
        self.grows
            .iter()
            .filter(|(from, to, _)| self.reaches(to, from))
            .map(|(from, _, item)| (*item, from.0.as_str()))
            .collect()
    }

    fn reaches(&self, start: &Node, goal: &Node) -> bool {
        let mut seen = BTreeSet::new();
        let mut next = vec![start];
        while let Some(node) = next.pop() {
            if node == goal {
                return true;
            }
            if seen.insert(node) {
                next.extend(self.edges.get(node).into_iter().flatten());
            }
        }
        false
    }
}
