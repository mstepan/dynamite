use std::collections::BTreeMap;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

pub(crate) type Item = BTreeMap<String, Attribute>;

#[derive(Deserialize, Serialize)]
pub(crate) enum Attribute {
    S(String),
    N(String),
    B(String),
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(crate) enum Scalar {
    S,
    N,
    B,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct KeyAttribute {
    pub(crate) name: String,
    pub(crate) scalar: Scalar,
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

        let partition = self.partition.encode(item, 2048)?;
        // The partition length makes the prefix unambiguous even for binary keys.
        let mut key = (partition.len() as u16).to_be_bytes().to_vec();
        key.extend_from_slice(&partition);
        if let Some(sort) = &self.sort {
            key.extend(sort.encode(item, 1024)?);
        }
        Ok(key)
    }
}

impl KeyAttribute {
    fn encode(&self, item: &Item, limit: usize) -> Result<Vec<u8>, Invalid> {
        let bytes = match (self.scalar, item.get(&self.name)) {
            (Scalar::S, Some(Attribute::S(value))) => value.as_bytes().to_vec(),
            (Scalar::B, Some(Attribute::B(value))) => binary(value)?,
            (Scalar::N, Some(Attribute::N(value))) => number(value)?.0.into_bytes(),
            (_, None) => return Err(Invalid("Missing primary key attribute")),
            _ => {
                return Err(Invalid(
                    "Primary key attribute type does not match the table schema",
                ));
            }
        };
        if !(1..=limit).contains(&bytes.len()) {
            return Err(Invalid("Primary key attribute length is out of range"));
        }
        Ok(bytes)
    }
}

pub(crate) fn normalize_item(item: &mut Item) -> Result<(), Invalid> {
    let mut size = 0;
    for (name, value) in item {
        if !(1..65536).contains(&name.len()) {
            return Err(Invalid(
                "Attribute names must contain 1 to 65,535 UTF-8 bytes",
            ));
        }
        size += name.len()
            + match value {
                Attribute::S(value) => value.len(),
                Attribute::B(value) => binary(value)?.len(),
                Attribute::N(value) => {
                    let (normalized, digits) = number(value)?;
                    *value = normalized;
                    digits.div_ceil(2) + 1
                }
            };
    }
    if size > 400 * 1024 {
        return Err(Invalid("Item exceeds 400 KiB"));
    }
    Ok(())
}

fn binary(value: &str) -> Result<Vec<u8>, Invalid> {
    STANDARD
        .decode(value)
        .map_err(|_| Invalid("Invalid base64 Binary attribute"))
}

fn number(value: &str) -> Result<(String, usize), Invalid> {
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
