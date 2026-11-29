mod key_conditions;

use std::{cmp::Ordering, sync::Arc};

use super::{
    AttributeValue as Value, Bindings, Invalid, Item, Parser, Path, Result, SYNTAX, select,
};
use crate::dynamodb::keys::binary;

pub(in crate::dynamodb) struct Condition(Node);

enum Node {
    And(Vec<Self>),
    Or(Vec<Self>),
    Not(Box<Self>),
    Compare(Operand, Compare, Operand),
    Between(Operand, Operand, Operand),
    In(Operand, Vec<Operand>),
    Exists(Path, bool),
    Type(Operand, String),
    BeginsWith(Operand, Operand),
    Contains(Operand, Operand),
}

enum Operand {
    Path(Path),
    Value(Arc<Value>),
    Size(Path),
}

#[derive(Clone, Copy)]
enum Compare {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Condition {
    pub(in crate::dynamodb) fn parse(text: &str, bindings: &mut Bindings) -> Result<Self> {
        let mut parser = Parser::new(text, bindings)?;
        let condition = parser.or()?;
        parser.complete()?;
        Ok(Self(condition))
    }

    pub(in crate::dynamodb) fn matches(&self, item: &Item) -> bool {
        self.0.matches(item)
    }
}

impl Parser<'_> {
    fn or(&mut self) -> Result<Node> {
        let first = self.and()?;
        if !self.take("OR") {
            return Ok(first);
        }
        let mut nodes = vec![first];
        loop {
            self.operator();
            nodes.push(self.and()?);
            if !self.take("OR") {
                break;
            }
        }
        Ok(Node::Or(nodes))
    }

    fn and(&mut self) -> Result<Node> {
        let first = self.predicate()?;
        if !self.take("AND") {
            return Ok(first);
        }
        let mut nodes = vec![first];
        loop {
            self.operator();
            nodes.push(self.predicate()?);
            if !self.take("AND") {
                break;
            }
        }
        Ok(Node::And(nodes))
    }

    fn predicate(&mut self) -> Result<Node> {
        if self.take("NOT") {
            self.operator();
            return Ok(Node::Not(Box::new(self.nested(Self::predicate)?)));
        }
        if self.take("(") {
            let node = self.nested(Self::or)?;
            self.expect(")")?;
            return Ok(node);
        }
        if matches!(
            self.peek(),
            "attribute_exists"
                | "attribute_not_exists"
                | "attribute_type"
                | "begins_with"
                | "contains"
        ) && self.tokens.get(1) == Some(&"(")
        {
            return self.predicate_function();
        }
        let left = self.condition_operand()?;
        if self.take("BETWEEN") {
            self.operator();
            let low = self.condition_operand()?;
            self.expect("AND")?;
            let high = self.condition_operand()?;
            left.distinct(&low)?;
            left.distinct(&high)?;
            for operand in [&left, &low, &high] {
                operand.supports(is_ordered)?;
            }
            if let (Operand::Value(low), Operand::Value(high)) = (&low, &high)
                && !order(low, high).is_some_and(|order| order.is_le())
            {
                return Err(Invalid("BETWEEN requires ordered bounds of the same type"));
            }
            return Ok(Node::Between(left, low, high));
        }
        if self.take("IN") {
            self.operator();
            self.expect("(")?;
            let mut options = vec![self.condition_operand()?];
            while self.take(",") {
                if options.len() == 100 {
                    return Err(Invalid("IN supports at most 100 operands"));
                }
                options.push(self.condition_operand()?);
            }
            self.expect(")")?;
            for option in &options {
                left.distinct(option)?;
            }
            return Ok(Node::In(left, options));
        }
        let cmp = match self.next()? {
            "=" => Compare::Eq,
            "<>" => Compare::Ne,
            "<" => Compare::Lt,
            "<=" => Compare::Le,
            ">" => Compare::Gt,
            ">=" => Compare::Ge,
            _ => return Err(SYNTAX),
        };
        self.operator();
        let right = self.condition_operand()?;
        left.distinct(&right)?;
        if !matches!(cmp, Compare::Eq | Compare::Ne) {
            left.supports(is_ordered)?;
            right.supports(is_ordered)?;
        }
        Ok(Node::Compare(left, cmp, right))
    }

    fn predicate_function(&mut self) -> Result<Node> {
        let name = self.begin_call();
        let node = match name {
            "attribute_exists" | "attribute_not_exists" => {
                Node::Exists(self.path()?, name == "attribute_exists")
            }
            "attribute_type" => {
                let operand = self.condition_operand()?;
                self.expect(",")?;
                let kind = self.value()?;
                let Value::Str(kind) = kind.as_ref() else {
                    return Err(Invalid("attribute_type requires a type descriptor"));
                };
                if !matches!(
                    kind.as_str(),
                    "S" | "N" | "B" | "BOOL" | "NULL" | "L" | "M" | "SS" | "NS" | "BS"
                ) {
                    return Err(Invalid("attribute_type requires a type descriptor"));
                }
                Node::Type(operand, kind.clone())
            }
            name => {
                let left = self.condition_operand()?;
                self.expect(",")?;
                let right = self.condition_operand()?;
                left.distinct(&right)?;
                if name == "begins_with" {
                    let is_prefix_type =
                        |value: &Value| matches!(value, Value::Str(_) | Value::Binary(_));
                    left.supports(is_prefix_type)?;
                    right.supports(is_prefix_type)?;
                    Node::BeginsWith(left, right)
                } else {
                    Node::Contains(left, right)
                }
            }
        };
        self.expect(")")?;
        Ok(node)
    }

    fn condition_operand(&mut self) -> Result<Operand> {
        if self.peek().starts_with(':') {
            return self.value().map(Operand::Value);
        }
        if self.peek() == "size" && self.tokens.get(1) == Some(&"(") {
            self.begin_call();
            let path = self.path()?;
            self.expect(")")?;
            return Ok(Operand::Size(path));
        }
        self.path().map(Operand::Path)
    }
}

impl Operand {
    fn distinct(&self, other: &Self) -> Result<()> {
        if matches!((self, other), (Self::Path(left), Self::Path(right)) if left == right) {
            return Err(Invalid(
                "Condition operands must refer to distinct document paths",
            ));
        }
        Ok(())
    }

    fn supports(&self, accepts: impl FnOnce(&Value) -> bool) -> Result<()> {
        if let Self::Value(value) = self
            && !accepts(value)
        {
            return Err(Invalid("Invalid operand type for condition expression"));
        }
        Ok(())
    }

    fn get<'a>(&'a self, item: &'a Item) -> Option<std::borrow::Cow<'a, Value>> {
        use std::borrow::Cow;
        match self {
            Self::Path(path) => select(item, path).map(Cow::Borrowed),
            Self::Value(value) => Some(Cow::Borrowed(value.as_ref())),
            Self::Size(path) => {
                let length = match select(item, path)? {
                    Value::Str(value) => value.len(),
                    Value::Binary(value) => binary(value).ok()?.len(),
                    Value::Map(value) => value.len(),
                    Value::List(value) => value.len(),
                    Value::Strings(value) | Value::Numbers(value) | Value::Binaries(value) => {
                        value.len()
                    }
                    _ => return None,
                };
                let number = crate::dynamodb::keys::number(&length.to_string())
                    .expect("an item attribute size is a valid decimal")
                    .0;
                Some(Cow::Owned(Value::Number(number)))
            }
        }
    }
}

impl Node {
    fn matches(&self, item: &Item) -> bool {
        match self {
            Self::And(nodes) => nodes.iter().all(|node| node.matches(item)),
            Self::Or(nodes) => nodes.iter().any(|node| node.matches(item)),
            Self::Not(node) => !node.matches(item),
            Self::Exists(path, exists) => select(item, path).is_some() == *exists,
            Self::Type(operand, kind) => operand
                .get(item)
                .is_some_and(|value| descriptor(&value) == kind),
            Self::Compare(left, compare, right) => {
                compare.matches(left.get(item).as_deref(), right.get(item).as_deref())
            }
            Self::Between(value, low, high) => {
                let value = value.get(item);
                Compare::Ge.matches(value.as_deref(), low.get(item).as_deref())
                    && Compare::Le.matches(value.as_deref(), high.get(item).as_deref())
            }
            Self::In(value, options) => {
                let value = value.get(item);
                options.iter().any(|option| {
                    Compare::Eq.matches(value.as_deref(), option.get(item).as_deref())
                })
            }
            Self::BeginsWith(value, prefix) => {
                match (value.get(item).as_deref(), prefix.get(item).as_deref()) {
                    (Some(Value::Str(value)), Some(Value::Str(prefix))) => {
                        value.starts_with(prefix)
                    }
                    (Some(Value::Binary(value)), Some(Value::Binary(prefix))) => binary(value)
                        .ok()
                        .zip(binary(prefix).ok())
                        .is_some_and(|(value, prefix)| value.starts_with(&prefix)),
                    _ => false,
                }
            }
            Self::Contains(value, needle) => {
                match (value.get(item).as_deref(), needle.get(item).as_deref()) {
                    (Some(Value::Str(value)), Some(Value::Str(needle))) => value.contains(needle),
                    (Some(Value::Strings(set)), Some(Value::Str(needle)))
                    | (Some(Value::Numbers(set)), Some(Value::Number(needle)))
                    | (Some(Value::Binaries(set)), Some(Value::Binary(needle))) => {
                        set.contains(needle)
                    }
                    (Some(Value::Binary(value)), Some(Value::Binary(needle))) => {
                        binary(value).ok().zip(binary(needle).ok()).is_some_and(
                            |(value, needle)| memchr::memmem::find(&value, &needle).is_some(),
                        )
                    }
                    (Some(Value::List(list)), Some(needle)) => list.contains(needle),
                    _ => false,
                }
            }
        }
    }
}

impl Compare {
    fn matches(&self, left: Option<&Value>, right: Option<&Value>) -> bool {
        let pair = left.zip(right);
        match self {
            Self::Eq => pair.is_some_and(|(left, right)| left == right),
            Self::Ne => !pair.is_some_and(|(left, right)| left == right),
            Self::Lt => pair
                .and_then(|(left, right)| order(left, right))
                .is_some_and(Ordering::is_lt),
            Self::Le => pair
                .and_then(|(left, right)| order(left, right))
                .is_some_and(Ordering::is_le),
            Self::Gt => pair
                .and_then(|(left, right)| order(left, right))
                .is_some_and(Ordering::is_gt),
            Self::Ge => pair
                .and_then(|(left, right)| order(left, right))
                .is_some_and(Ordering::is_ge),
        }
    }
}

fn is_ordered(value: &Value) -> bool {
    matches!(value, Value::Number(_) | Value::Str(_) | Value::Binary(_))
}

fn order(left: &Value, right: &Value) -> Option<Ordering> {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => {
            let (left, right, _) = super::align_numbers(left, right);
            Some(left.cmp(&right))
        }
        (Value::Str(left), Value::Str(right)) => Some(left.cmp(right)),
        (Value::Binary(left), Value::Binary(right)) => {
            Some(binary(left).ok()?.cmp(&binary(right).ok()?))
        }
        _ => None,
    }
}

fn descriptor(value: &Value) -> &'static str {
    match value {
        Value::Str(_) => "S",
        Value::Number(_) => "N",
        Value::Binary(_) => "B",
        Value::Bool(_) => "BOOL",
        Value::Null(_) => "NULL",
        Value::List(_) => "L",
        Value::Map(_) => "M",
        Value::Strings(_) => "SS",
        Value::Numbers(_) => "NS",
        Value::Binaries(_) => "BS",
    }
}
