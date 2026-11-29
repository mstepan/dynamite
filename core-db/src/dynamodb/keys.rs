use std::collections::BTreeMap;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

pub(super) const MAX_ITEM_SIZE: usize = 400 * 1024;
pub(super) const MAX_DOCUMENT_LEVELS: usize = 32;

pub(crate) type Item = BTreeMap<String, AttributeValue>;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) enum AttributeValue {
    #[serde(rename = "S")]
    Str(String),
    #[serde(rename = "N")]
    Number(String),
    #[serde(rename = "B")]
    Binary(String),
    #[serde(rename = "BOOL")]
    Bool(bool),
    #[serde(rename = "NULL")]
    Null(bool),
    #[serde(rename = "M")]
    Map(Item),
    #[serde(rename = "L")]
    List(Vec<Self>),
    #[serde(rename = "SS")]
    Strings(Vec<String>),
    #[serde(rename = "NS")]
    Numbers(Vec<String>),
    #[serde(rename = "BS")]
    Binaries(Vec<String>),
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(crate) enum ScalarAttributeType {
    #[serde(rename = "S")]
    Str,
    #[serde(rename = "N")]
    Number,
    #[serde(rename = "B")]
    Binary,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct KeyAttribute {
    pub(crate) name: String,
    pub(crate) scalar: ScalarAttributeType,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct KeySchema {
    pub(crate) partition: KeyAttribute,
    pub(crate) sort: Option<KeyAttribute>,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct Invalid(pub(crate) &'static str);

impl KeySchema {
    pub(crate) fn encode(&self, item: &Item, key_only: bool) -> Result<Vec<u8>, Invalid> {
        if key_only && item.len() != 1 + usize::from(self.sort.is_some()) {
            return Err(Invalid(
                "Key must contain exactly the primary key attributes",
            ));
        }

        let mut key = self.partition_prefix(self.partition.value(item)?)?;
        if let Some(sort) = &self.sort {
            key.extend(sort.sort_bytes(sort.value(item)?)?);
        }
        Ok(key)
    }

    pub(super) fn partition_prefix(&self, value: &AttributeValue) -> Result<Vec<u8>, Invalid> {
        let partition = self.partition.bytes(value, 2048, false)?;
        // The partition length makes the prefix unambiguous even for binary keys.
        let mut key = (partition.len() as u16).to_be_bytes().to_vec();
        key.extend_from_slice(&partition);
        Ok(key)
    }

    pub(super) fn extract_key(&self, item: &Item) -> Result<Item, Invalid> {
        let mut key = Item::from([(
            self.partition.name.clone(),
            self.partition.value(item)?.clone(),
        )]);
        if let Some(sort) = &self.sort {
            key.insert(sort.name.clone(), sort.value(item)?.clone());
        }
        Ok(key)
    }

    pub(super) fn is_key(&self, name: &str) -> bool {
        self.partition.name == name || self.sort.as_ref().is_some_and(|sort| sort.name == name)
    }
}

impl KeyAttribute {
    fn value<'a>(&self, item: &'a Item) -> Result<&'a AttributeValue, Invalid> {
        item.get(&self.name)
            .ok_or(Invalid("Missing primary key attribute"))
    }

    fn bytes(
        &self,
        value: &AttributeValue,
        limit: usize,
        allow_empty: bool,
    ) -> Result<Vec<u8>, Invalid> {
        let bytes = match (self.scalar, value) {
            (ScalarAttributeType::Str, AttributeValue::Str(value)) => value.as_bytes().to_vec(),
            (ScalarAttributeType::Binary, AttributeValue::Binary(value)) => binary(value)?,
            (ScalarAttributeType::Number, AttributeValue::Number(value)) => {
                number(value)?.0.into_bytes()
            }
            _ => {
                return Err(Invalid(
                    "Primary key attribute type does not match the table schema",
                ));
            }
        };
        if bytes.len() > limit || (!allow_empty && bytes.is_empty()) {
            return Err(Invalid("Primary key attribute length is out of range"));
        }
        Ok(bytes)
    }

    pub(super) fn sort_bytes(&self, value: &AttributeValue) -> Result<Vec<u8>, Invalid> {
        let bytes = self.bytes(value, 1024, false)?;
        if matches!(self.scalar, ScalarAttributeType::Number) {
            Ok(ordered_number(&bytes))
        } else {
            Ok(bytes)
        }
    }

    pub(super) fn sort_prefix(&self, value: &AttributeValue) -> Result<Vec<u8>, Invalid> {
        if matches!(self.scalar, ScalarAttributeType::Number) {
            return Err(Invalid("begins_with requires a String or Binary sort key"));
        }
        self.bytes(value, 1024, true)
    }
}

fn ordered_number(canonical: &[u8]) -> Vec<u8> {
    if canonical == b"0" {
        return vec![1];
    }
    let canonical = std::str::from_utf8(canonical).expect("normalized numbers use ASCII");
    let negative = canonical.starts_with('-');
    let unsigned = canonical.trim_start_matches('-');
    let (digits, scale) = unsigned.split_once('e').unwrap_or((unsigned, "0"));
    let scale: i32 = scale
        .parse()
        .expect("normalized number has a decimal exponent");
    let biased_exponent = (scale + digits.len() as i32 - 1 + 130) as u8;
    let mut key = vec![b'0'; 40];
    key[0] = if negative { 0 } else { 2 };
    key[1] = biased_exponent;
    key[2..2 + digits.len()].copy_from_slice(digits.as_bytes());
    if negative {
        // Reversing the magnitude places larger negative magnitudes first.
        for byte in &mut key[1..] {
            *byte = !*byte;
        }
    }
    key
}

pub(crate) fn normalize_item(item: &mut Item) -> Result<(), Invalid> {
    item_size(item).map(|_| ())
}

pub(super) fn item_size(item: &mut Item) -> Result<usize, Invalid> {
    let size = map_size(item, 0)?;
    if size > MAX_ITEM_SIZE {
        return Err(Invalid("Item exceeds 400 KiB"));
    }
    Ok(size)
}

fn map_size(item: &mut Item, depth: usize) -> Result<usize, Invalid> {
    item.iter_mut().try_fold(0, |size, (name, value)| {
        if !(1..65536).contains(&name.len()) {
            return Err(Invalid(
                "Attribute names must contain 1 to 65,535 UTF-8 bytes",
            ));
        }
        Ok(size + name.len() + value.normalize(depth)?)
    })
}

impl AttributeValue {
    pub(super) fn normalize(&mut self, depth: usize) -> Result<usize, Invalid> {
        if depth >= MAX_DOCUMENT_LEVELS {
            return Err(Invalid("Documents may have at most 32 attribute levels"));
        }
        Ok(match self {
            Self::Str(value) => value.len(),
            Self::Binary(value) => binary(value)?.len(),
            Self::Number(value) => normalize_number(value)?,
            Self::Bool(_) | Self::Null(true) => 1,
            Self::Null(false) => return Err(Invalid("NULL must be true")),
            Self::Map(map) => 3 + map.len() + map_size(map, depth + 1)?,
            Self::List(list) => list.iter_mut().try_fold(3, |size, value| {
                Ok(size + 1 + value.normalize(depth + 1)?)
            })?,
            Self::Strings(set) => normalize_set(set, |value| Ok(value.len()))?,
            Self::Numbers(set) => normalize_set(set, normalize_number)?,
            Self::Binaries(set) => normalize_set(set, |value| Ok(binary(value)?.len()))?,
        })
    }
}

fn normalize_set(
    set: &mut [String],
    size_of: fn(&mut String) -> Result<usize, Invalid>,
) -> Result<usize, Invalid> {
    let size = set
        .iter_mut()
        .try_fold(0, |size, value| Ok(size + size_of(value)?))?;
    set.sort_unstable();
    if set.is_empty() || set.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(Invalid("Sets must be nonempty and contain distinct values"));
    }
    Ok(size)
}

fn normalize_number(value: &mut String) -> Result<usize, Invalid> {
    let (normalized, digits) = number(value)?;
    *value = normalized;
    Ok(digits.div_ceil(2) + 1)
}

pub(super) fn binary(value: &str) -> Result<Vec<u8>, Invalid> {
    STANDARD
        .decode(value)
        .map_err(|_| Invalid("Invalid base64 Binary attribute"))
}

pub(super) fn number(value: &str) -> Result<(String, usize), Invalid> {
    const INVALID_NUMBER: Invalid =
        Invalid("Number must be a decimal within DynamoDB's precision and range");

    let negative = value.starts_with('-');
    let unsigned = value.strip_prefix(['-', '+']).unwrap_or(value);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (
            mantissa,
            exponent.parse::<i64>().map_err(|_| INVALID_NUMBER)?,
        ),
        None => (unsigned, 0),
    };
    let (integral, fractional) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{integral}{fractional}");
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(INVALID_NUMBER);
    }

    let significant = digits.trim_start_matches('0');
    if significant.is_empty() {
        return Ok(("0".into(), 1));
    }
    let leading_zeros = digits.len() - significant.len();
    let significant = significant.trim_end_matches('0');
    let exponent = exponent
        .checked_add(integral.len() as i64 - leading_zeros as i64 - 1)
        .filter(|exponent| (-130..=125).contains(exponent))
        .ok_or(INVALID_NUMBER)?;
    if significant.len() > 38 {
        return Err(INVALID_NUMBER);
    }

    let sign = if negative { "-" } else { "" };
    let scale = exponent - significant.len() as i64 + 1;
    let decimal = if scale == 0 {
        format!("{sign}{significant}")
    } else {
        format!("{sign}{significant}e{scale}")
    };
    Ok((decimal, significant.len()))
}
