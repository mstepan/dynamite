use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::{
    AttributeValue as Value, Bindings, Invalid, Item, Parser, Part, Path, Projection, Result,
    SYNTAX, align_numbers, select,
};
use crate::dynamodb::keys::{MAX_ITEM_SIZE, number};

const INVALID_PATH: Invalid =
    Invalid("The document path provided in the update expression is invalid for update");
const INVALID_OPERAND: Invalid = Invalid("Invalid operand for update expression");

#[derive(Default)]
pub(in crate::dynamodb) struct Update {
    actions: Vec<(Path, Action)>,
    selection: Projection,
}

#[derive(Clone, Copy, Ord, PartialOrd, PartialEq, Eq)]
enum Clause {
    Set,
    Remove,
    Add,
    Delete,
}

enum Action {
    Set(Operand, Option<(bool, Operand)>),
    Remove,
    Add(Arc<Value>),
    Delete(Arc<Value>),
}

enum Operand {
    Path(Path),
    Value(Arc<Value>),
    IfMissing(Path, Box<Self>),
    Append(Box<Self>, Box<Self>),
}

impl Update {
    pub(in crate::dynamodb) fn parse(text: &str, bindings: &mut Bindings) -> Result<Self> {
        let mut parser = Parser::new(text, bindings)?;
        let mut actions = Vec::new();
        let mut selection = Projection::default();
        let mut clauses = BTreeSet::new();
        loop {
            let clause = if parser.take("SET") {
                Clause::Set
            } else if parser.take("REMOVE") {
                Clause::Remove
            } else if parser.take("ADD") {
                Clause::Add
            } else if parser.take("DELETE") {
                Clause::Delete
            } else {
                return Err(SYNTAX);
            };
            if !clauses.insert(clause) {
                return Err(Invalid("An update clause can occur only once"));
            }
            loop {
                let path = parser.path()?;
                selection.insert(&path)?;
                if !path.tail.is_empty() && matches!(clause, Clause::Add | Clause::Delete) {
                    return Err(Invalid("ADD and DELETE require top-level attributes"));
                }
                let action = match clause {
                    Clause::Set => {
                        parser.expect("=")?;
                        let left = parser.update_operand()?;
                        let operation = if parser.take("+") {
                            parser.operator();
                            Some((false, parser.update_operand()?))
                        } else if parser.take("-") {
                            parser.operator();
                            Some((true, parser.update_operand()?))
                        } else {
                            None
                        };
                        Action::Set(left, operation)
                    }
                    Clause::Remove => Action::Remove,
                    Clause::Add => Action::Add(parser.value()?),
                    Clause::Delete => Action::Delete(parser.value()?),
                };
                actions.push((path, action));
                if !parser.take(",") {
                    break;
                }
            }
            if parser.peek().is_empty() {
                break;
            }
        }
        parser.complete()?;
        Ok(Self { actions, selection })
    }

    pub(in crate::dynamodb) fn validate_key(&self, key: &Item) -> Result<()> {
        for (path, _) in &self.actions {
            if key.contains_key(path.root.as_ref()) {
                return Err(Invalid("Cannot update a primary key attribute"));
            }
        }
        Ok(())
    }

    pub(in crate::dynamodb) fn has_actions(&self) -> bool {
        !self.actions.is_empty()
    }

    pub(in crate::dynamodb) fn project_changed(&self, item: &Item) -> Item {
        self.selection.apply(item)
    }

    pub(in crate::dynamodb) fn apply(&self, item: &mut Item, exists: bool) -> Result<()> {
        let mut edits = BTreeMap::<_, Edits>::new();
        let mut size = 0;
        for (path, action) in &self.actions {
            if !exists && matches!(action, Action::Remove) {
                continue;
            }
            let mut value = action.evaluate(item, path)?;
            if let Some(value) = &mut value {
                size += value.normalize(path.tail.len())?;
                if size > MAX_ITEM_SIZE {
                    return Err(Invalid("Item exceeds 400 KiB"));
                }
            }
            edits
                .entry(path.root.clone())
                .or_default()
                .insert(&path.tail, value);
        }
        for (name, edit) in edits {
            apply_field(item, name, edit)?;
        }
        Ok(())
    }
}

impl Parser<'_> {
    fn update_operand(&mut self) -> Result<Operand> {
        if self.peek().starts_with(':') {
            return self.value().map(Operand::Value);
        }
        if self.tokens.get(1) == Some(&"(") {
            let function = self.begin_call();
            let operand = match function {
                "if_not_exists" => {
                    let path = self.path()?;
                    self.expect(",")?;
                    Operand::IfMissing(path, Box::new(self.nested(Self::update_operand)?))
                }
                "list_append" => {
                    let left = self.nested(Self::update_operand)?;
                    self.expect(",")?;
                    let right = self.nested(Self::update_operand)?;
                    if matches!(left, Operand::Append(..)) || matches!(right, Operand::Append(..)) {
                        return Err(Invalid(
                            "list_append cannot directly contain another list_append",
                        ));
                    }
                    Operand::Append(Box::new(left), Box::new(right))
                }
                _ => return Err(SYNTAX),
            };
            self.expect(")")?;
            return Ok(operand);
        }
        self.path().map(Operand::Path)
    }
}

impl Operand {
    fn evaluate(&self, item: &Item) -> Result<Value> {
        match self {
            Self::Path(path) => select(item, path).cloned().ok_or(INVALID_OPERAND),
            Self::Value(value) => Ok(value.as_ref().clone()),
            Self::IfMissing(path, fallback) => match select(item, path) {
                Some(value) => Ok(value.clone()),
                None => fallback.evaluate(item),
            },
            Self::Append(left, right) => {
                let (Value::List(mut left), Value::List(right)) =
                    (left.evaluate(item)?, right.evaluate(item)?)
                else {
                    return Err(INVALID_OPERAND);
                };
                left.extend(right);
                let mut combined = Value::List(left);
                if combined.normalize(0)? > MAX_ITEM_SIZE {
                    return Err(Invalid("Item exceeds 400 KiB"));
                }
                Ok(combined)
            }
        }
    }
}

impl Action {
    fn evaluate(&self, item: &Item, path: &Path) -> Result<Option<Value>> {
        let old = select(item, path);
        match self {
            Self::Set(left, operation) => {
                let value = left.evaluate(item)?;
                match operation {
                    Some((subtract, right)) => {
                        arithmetic(&value, &right.evaluate(item)?, *subtract).map(Some)
                    }
                    None => Ok(Some(value)),
                }
            }
            Self::Remove => Ok(None),
            Self::Add(value) => {
                if let Value::Number(_) = value.as_ref() {
                    match old {
                        Some(old) => arithmetic(old, value, false).map(Some),
                        None => Ok(Some(value.as_ref().clone())),
                    }
                } else {
                    set_edit(old, value, false)
                }
            }
            Self::Delete(value) => set_edit(old, value, true),
        }
    }
}

fn arithmetic(left: &Value, right: &Value, subtract: bool) -> Result<Value> {
    let (Value::Number(left), Value::Number(right)) = (left, right) else {
        return Err(INVALID_OPERAND);
    };
    let (left, right, scale) = align_numbers(left, right);
    let result = if subtract { left - right } else { left + right };
    number(&format!("{result}e{scale}")).map(|(text, _)| Value::Number(text))
}

fn set_edit(old: Option<&Value>, operand: &Value, remove: bool) -> Result<Option<Value>> {
    let (entries, build) = match operand {
        Value::Strings(entries) => (entries, Value::Strings as fn(Vec<String>) -> Value),
        Value::Numbers(entries) => (entries, Value::Numbers as fn(Vec<String>) -> Value),
        Value::Binaries(entries) => (entries, Value::Binaries as fn(Vec<String>) -> Value),
        _ => return Err(INVALID_OPERAND),
    };
    let Some(old) = old else {
        return Ok((!remove).then(|| operand.clone()));
    };
    let current = match (old, operand) {
        (Value::Strings(current), Value::Strings(_))
        | (Value::Numbers(current), Value::Numbers(_))
        | (Value::Binaries(current), Value::Binaries(_)) => current,
        _ => return Err(INVALID_OPERAND),
    };
    let mut set: BTreeSet<_> = current.iter().cloned().collect();
    if remove {
        set.retain(|value| entries.binary_search(value).is_err());
    } else {
        set.extend(entries.iter().cloned());
    }
    Ok((!set.is_empty()).then(|| build(set.into_iter().collect())))
}

#[derive(Default)]
struct Edits {
    value: Option<Option<Value>>,
    children: BTreeMap<Part, Self>,
}

impl Edits {
    fn insert(&mut self, path: &[Part], value: Option<Value>) {
        if let Some((part, tail)) = path.split_first() {
            self.children
                .entry(part.clone())
                .or_default()
                .insert(tail, value);
        } else {
            self.value = Some(value);
        }
    }

    fn apply_map(self, map: &mut Item) -> Result<()> {
        for (part, edit) in self.children {
            let Part::Name(name) = part else {
                return Err(INVALID_PATH);
            };
            apply_field(map, name, edit)?;
        }
        Ok(())
    }

    fn apply_list(self, list: &mut Vec<Value>) -> Result<()> {
        let mut original = std::mem::take(list).into_iter().enumerate().peekable();
        for (part, edit) in self.children {
            let Part::Index(index) = part else {
                return Err(INVALID_PATH);
            };
            while original.peek().is_some_and(|(current, _)| *current < index) {
                list.extend(original.next().map(|(_, value)| value));
            }
            let mut target = original
                .next_if(|(current, _)| *current == index)
                .map(|(_, value)| value);
            edit.apply(&mut target)?;
            list.extend(target);
        }
        list.extend(original.map(|(_, value)| value));
        Ok(())
    }

    fn apply(mut self, target: &mut Option<Value>) -> Result<()> {
        if let Some(value) = self.value.take() {
            *target = value;
            return Ok(());
        }
        match target {
            Some(Value::Map(map)) => self.apply_map(map),
            Some(Value::List(list)) => self.apply_list(list),
            _ => Err(INVALID_PATH),
        }
    }
}

fn apply_field(map: &mut Item, name: Arc<str>, edit: Edits) -> Result<()> {
    let mut target = map.remove(name.as_ref());
    edit.apply(&mut target)?;
    if let Some(value) = target {
        map.insert(name.to_string(), value);
    }
    Ok(())
}
