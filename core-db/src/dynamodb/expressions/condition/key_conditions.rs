use std::ops::Bound::{Excluded, Included};

use super::{Compare, Condition, Invalid, Node, Operand, Path, Result, Value};
use crate::dynamodb::{
    keys::{KeyAttribute, KeySchema},
    read_page::Bounds,
};

const KEY_CONDITION: Invalid = Invalid("Invalid Query key condition for the table schema");

#[derive(Clone, Copy)]
enum KeyTest<'a> {
    Compare(Compare, &'a Value),
    Between(&'a Value, &'a Value),
    Prefix(&'a Value),
}

impl Condition {
    pub(in crate::dynamodb) fn query_bounds(&self, schema: &KeySchema) -> Result<Bounds> {
        let nodes = match &self.0 {
            Node::And(nodes) => nodes.as_slice(),
            node => std::slice::from_ref(node),
        };
        let mut partition = None;
        let mut sort = None;
        for node in nodes {
            let (path, test) = node.key_test()?;
            if !path.tail.is_empty() {
                return Err(KEY_CONDITION);
            }
            if schema.partition.name == path.root.as_ref()
                && let KeyTest::Compare(Compare::Eq, value) = test
                && partition.is_none()
            {
                partition = Some(schema.partition_prefix(value)?);
            } else if let Some(key) = &schema.sort
                && key.name == path.root.as_ref()
                && sort.is_none()
            {
                sort = Some((key, test));
            } else {
                return Err(KEY_CONDITION);
            }
        }
        let partition = partition.ok_or(KEY_CONDITION)?;
        match sort {
            Some((key, test)) => test.bounds(key, partition),
            None => Ok((Included(partition.clone()), Excluded(prefix_end(partition)))),
        }
    }

    pub(in crate::dynamodb) fn references_key(&self, schema: &KeySchema) -> bool {
        self.0.references_key(schema)
    }
}

impl Node {
    fn key_test(&self) -> Result<(&Path, KeyTest<'_>)> {
        match self {
            Self::Compare(Operand::Path(path), compare, Operand::Value(value)) => {
                Ok((path, KeyTest::Compare(*compare, value)))
            }
            Self::Compare(Operand::Value(value), compare, Operand::Path(path)) => {
                let reverse = match compare {
                    Compare::Lt => Compare::Gt,
                    Compare::Le => Compare::Ge,
                    Compare::Gt => Compare::Lt,
                    Compare::Ge => Compare::Le,
                    Compare::Eq | Compare::Ne => *compare,
                };
                Ok((path, KeyTest::Compare(reverse, value)))
            }
            Self::Between(Operand::Path(path), Operand::Value(low), Operand::Value(high)) => {
                Ok((path, KeyTest::Between(low, high)))
            }
            Self::BeginsWith(Operand::Path(path), Operand::Value(value)) => {
                Ok((path, KeyTest::Prefix(value)))
            }
            _ => Err(KEY_CONDITION),
        }
    }

    fn references_key(&self, schema: &KeySchema) -> bool {
        let is_key = |path: &Path| schema.is_key(&path.root);
        let has_key = |operand: &Operand| match operand {
            Operand::Path(path) | Operand::Size(path) => is_key(path),
            Operand::Value(_) => false,
        };
        match self {
            Self::And(nodes) | Self::Or(nodes) => {
                nodes.iter().any(|node| node.references_key(schema))
            }
            Self::Not(node) => node.references_key(schema),
            Self::Compare(left, _, right)
            | Self::BeginsWith(left, right)
            | Self::Contains(left, right) => has_key(left) || has_key(right),
            Self::Between(value, low, high) => has_key(value) || has_key(low) || has_key(high),
            Self::In(value, options) => has_key(value) || options.iter().any(has_key),
            Self::Exists(path, _) => is_key(path),
            Self::Type(operand, _) => has_key(operand),
        }
    }
}

impl KeyTest<'_> {
    fn bounds(self, key: &KeyAttribute, partition: Vec<u8>) -> Result<Bounds> {
        let sort_key = |value| {
            key.sort_bytes(value).map(|suffix| {
                let mut bound = partition.clone();
                bound.extend(suffix);
                bound
            })
        };
        match self {
            Self::Compare(compare, value) => {
                let bound = sort_key(value)?;
                let (low, high) = match compare {
                    Compare::Eq => (Included(bound.clone()), Included(bound)),
                    Compare::Lt => (Included(partition), Excluded(bound)),
                    Compare::Le => (Included(partition), Included(bound)),
                    Compare::Gt => (Excluded(bound), Excluded(prefix_end(partition))),
                    Compare::Ge => (Included(bound), Excluded(prefix_end(partition))),
                    Compare::Ne => return Err(KEY_CONDITION),
                };
                Ok((low, high))
            }
            Self::Between(low, high) => Ok((Included(sort_key(low)?), Included(sort_key(high)?))),
            Self::Prefix(value) => {
                let suffix = key.sort_prefix(value)?;
                let mut low = partition;
                low.extend(suffix);
                Ok((Included(low.clone()), Excluded(prefix_end(low))))
            }
        }
    }
}

fn prefix_end(mut key: Vec<u8>) -> Vec<u8> {
    // A complete partition prefix starts with the high byte of a length at most 2,048.
    let last = key
        .iter()
        .rposition(|byte| *byte != u8::MAX)
        .expect("bounded partition length");
    key.truncate(last + 1);
    key[last] += 1;
    key
}
