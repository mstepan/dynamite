mod condition;
mod update;

use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    sync::{Arc, LazyLock},
};

use super::keys::{AttributeValue, Invalid, Item};

pub(super) use condition::Condition;
pub(super) use update::Update;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Part {
    Name(Arc<str>),
    Index(usize),
}

#[derive(Debug, PartialEq)]
struct Path {
    root: Arc<str>,
    tail: Vec<Part>,
}
type Result<T> = std::result::Result<T, Invalid>;

// https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/ReservedWords.html
static RESERVED_WORDS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    include_str!("expressions/reserved_words.txt")
        .split_ascii_whitespace()
        .collect()
});

const SYNTAX: Invalid = Invalid("Invalid expression syntax");

#[derive(Default)]
pub(super) struct Bindings {
    names: BTreeMap<String, Arc<str>>,
    values: Item,
    used_names: BTreeSet<String>,
    used_values: BTreeMap<String, Arc<AttributeValue>>,
}

impl Bindings {
    pub(super) fn new(names: BTreeMap<String, String>, values: Item) -> Self {
        Self {
            names: names
                .into_iter()
                .map(|(key, name)| (key, Arc::from(name)))
                .collect(),
            values,
            ..Self::default()
        }
    }

    pub(super) fn finish(self) -> Result<()> {
        if self.names.len() == self.used_names.len() && self.values.len() == self.used_values.len()
        {
            Ok(())
        } else {
            Err(Invalid(
                "Expression attribute names and values must be used",
            ))
        }
    }
}

struct Parser<'a> {
    tokens: VecDeque<&'a str>,
    bindings: &'a mut Bindings,
    depth: usize,
    operators: usize,
}

impl<'a> Parser<'a> {
    fn new(mut text: &'a str, bindings: &'a mut Bindings) -> Result<Self> {
        if text.len() > 4096 {
            return Err(Invalid("Expression exceeds 4 KiB"));
        }
        let mut tokens = VecDeque::new();
        while !text.is_empty() {
            let first = text.as_bytes()[0];
            let length = match first {
                b' ' | b'\t' | b'\n' | b'\r' => {
                    text = &text[1..];
                    continue;
                }
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'#' | b':' => {
                    1 + text.as_bytes()[1..]
                        .iter()
                        .take_while(|byte| byte.is_ascii_alphanumeric() || **byte == b'_')
                        .count()
                }
                b'<' if text.starts_with("<>") || text.starts_with("<=") => 2,
                b'>' if text.starts_with(">=") => 2,
                b'.' | b'[' | b']' | b'(' | b')' | b',' | b'=' | b'<' | b'>' | b'+' | b'-' => 1,
                _ => return Err(SYNTAX),
            };
            let (token, rest) = text.split_at(length);
            tokens.push_back(token);
            text = rest;
        }
        Ok(Self {
            tokens,
            bindings,
            depth: 0,
            operators: 0,
        })
    }

    fn peek(&self) -> &str {
        self.tokens.front().copied().unwrap_or("")
    }

    fn next(&mut self) -> Result<&'a str> {
        self.tokens.pop_front().ok_or(SYNTAX)
    }

    fn take(&mut self, token: &str) -> bool {
        if self.peek().eq_ignore_ascii_case(token) {
            self.tokens.pop_front();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, token: &str) -> Result<()> {
        self.take(token).then_some(()).ok_or(SYNTAX)
    }

    fn complete(self) -> Result<()> {
        if self.operators > 300 {
            return Err(Invalid("Expression contains more than 300 operators"));
        }
        self.tokens.is_empty().then_some(()).ok_or(SYNTAX)
    }

    fn name(&mut self) -> Result<Arc<str>> {
        let token = self.next()?;
        let name = if token.starts_with('#') && (2..=255).contains(&token.len()) {
            let name = self
                .bindings
                .names
                .get(token)
                .filter(|name| (1..65536).contains(&name.len()))
                .ok_or(Invalid("Undefined or invalid expression attribute name"))?;
            self.bindings.used_names.insert(token.into());
            name.clone()
        } else if token.as_bytes()[0].is_ascii_alphabetic() {
            if RESERVED_WORDS.contains(token.to_ascii_uppercase().as_str()) {
                return Err(Invalid(
                    "Reserved words require an expression attribute name",
                ));
            }
            token.into()
        } else {
            return Err(SYNTAX);
        };
        Ok(name)
    }

    fn path(&mut self) -> Result<Path> {
        let root = self.name()?;
        let mut tail = Vec::new();
        loop {
            if self.take(".") {
                tail.push(Part::Name(self.name()?));
            } else if self.take("[") {
                let token = self.next()?;
                let index = token.parse().map_err(|_| SYNTAX)?;
                self.expect("]")?;
                tail.push(Part::Index(index));
            } else {
                break;
            }
            if tail.len() >= super::keys::MAX_DOCUMENT_LEVELS {
                return Err(Invalid(
                    "Document paths may have at most 32 attribute levels",
                ));
            }
        }
        Ok(Path { root, tail })
    }

    fn value(&mut self) -> Result<Arc<AttributeValue>> {
        let token = self.next()?;
        if !token.starts_with(':') || !(2..=255).contains(&token.len()) {
            return Err(SYNTAX);
        }
        if let Some(value) = self.bindings.used_values.get(token) {
            return Ok(Arc::clone(value));
        }
        let mut value = self
            .bindings
            .values
            .get(token)
            .cloned()
            .ok_or(Invalid("Undefined expression attribute value"))?;
        let size = value.normalize(0)?;
        if size > super::keys::MAX_ITEM_SIZE {
            return Err(Invalid("Expression attribute value exceeds 400 KiB"));
        }
        let value = Arc::new(value);
        self.bindings
            .used_values
            .insert(token.into(), Arc::clone(&value));
        Ok(value)
    }

    // Callers have already recognized a function name followed by an opening parenthesis.
    fn begin_call(&mut self) -> &'a str {
        let name = self.tokens[0];
        self.tokens.drain(..2);
        self.operators += 1;
        name
    }

    fn operator(&mut self) {
        self.operators += 1;
    }

    fn enter_nested(&mut self) -> Result<()> {
        if self.depth == 300 {
            return Err(Invalid("Expression nesting is too deep"));
        }
        self.depth += 1;
        Ok(())
    }

    fn nested<T>(&mut self, parse: fn(&mut Self) -> Result<T>) -> Result<T> {
        self.enter_nested().and_then(|()| {
            let result = parse(self);
            self.depth -= 1;
            result
        })
    }
}

fn select<'a>(item: &'a Item, path: &Path) -> Option<&'a AttributeValue> {
    let mut value = item.get(path.root.as_ref())?;
    for part in &path.tail {
        value = match (part, value) {
            (Part::Name(name), AttributeValue::Map(map)) => map.get(name.as_ref())?,
            (Part::Index(index), AttributeValue::List(list)) => list.get(*index)?,
            _ => return None,
        };
    }
    Some(value)
}

#[derive(Default)]
struct Selection {
    terminal: bool,
    children: BTreeMap<Part, Self>,
}

impl Selection {
    fn insert(&mut self, path: &[Part]) -> Result<()> {
        if self.terminal {
            return Err(Invalid("Expression contains overlapping document paths"));
        }
        if let Some((part, tail)) = path.split_first() {
            if self.children.first_key_value().is_some_and(|(other, _)| {
                std::mem::discriminant(other) != std::mem::discriminant(part)
            }) {
                return Err(Invalid("Expression contains conflicting document paths"));
            }
            self.children.entry(part.clone()).or_default().insert(tail)
        } else if self.children.is_empty() {
            self.terminal = true;
            Ok(())
        } else {
            Err(Invalid("Expression contains overlapping document paths"))
        }
    }

    fn project_item(&self, item: &Item) -> Item {
        self.children
            .iter()
            .filter_map(|(part, node)| {
                let Part::Name(name) = part else { return None };
                node.project(item.get(name.as_ref())?)
                    .map(|value| (name.to_string(), value))
            })
            .collect()
    }

    fn project(&self, value: &AttributeValue) -> Option<AttributeValue> {
        if self.terminal {
            return Some(value.clone());
        }
        match value {
            AttributeValue::Map(map) => {
                let map = self.project_item(map);
                (!map.is_empty()).then_some(AttributeValue::Map(map))
            }
            AttributeValue::List(list) => {
                let selected: Vec<_> = self
                    .children
                    .iter()
                    .filter_map(|(part, node)| {
                        let Part::Index(index) = part else {
                            return None;
                        };
                        node.project(list.get(*index)?)
                    })
                    .collect();
                (!selected.is_empty()).then_some(AttributeValue::List(selected))
            }
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Projection(BTreeMap<Arc<str>, Selection>);

impl Projection {
    pub(super) fn parse(text: &str, bindings: &mut Bindings) -> Result<Self> {
        let mut parser = Parser::new(text, bindings)?;
        let mut selection = Self::default();
        loop {
            selection.insert(&parser.path()?)?;
            if !parser.take(",") {
                break;
            }
        }
        parser.complete()?;
        Ok(selection)
    }

    fn insert(&mut self, path: &Path) -> Result<()> {
        self.0
            .entry(path.root.clone())
            .or_default()
            .insert(&path.tail)
    }

    pub(super) fn apply(&self, item: &Item) -> Item {
        self.0
            .iter()
            .filter_map(|(name, selection)| {
                selection
                    .project(item.get(name.as_ref())?)
                    .map(|value| (name.to_string(), value))
            })
            .collect()
    }
}

fn align_numbers(left: &str, right: &str) -> (num_bigint::BigInt, num_bigint::BigInt, i32) {
    use num_bigint::BigInt;
    // Stored numbers and bound values have already been normalized.
    fn split(value: &str) -> (BigInt, i32) {
        let (digits, exponent) = value.split_once('e').unwrap_or((value, "0"));
        (
            digits.parse().expect("normalized decimal coefficient"),
            exponent.parse().expect("normalized decimal exponent"),
        )
    }
    let ((left, left_scale), (right, right_scale)) = (split(left), split(right));
    let scale = left_scale.min(right_scale);
    let ten = BigInt::from(10);
    (
        left * ten.pow((left_scale - scale) as u32),
        right * ten.pow((right_scale - scale) as u32),
        scale,
    )
}

#[cfg(test)]
mod tests;
