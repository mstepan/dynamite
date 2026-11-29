use std::{
    collections::BTreeMap,
    ops::{Bound, RangeBounds},
};

use serde::{Deserialize, Serialize};

use super::{
    Invalid, Item, Shard, Table,
    expressions::{Bindings, Condition, Projection},
    items::{NoReturn, present},
    keys::item_size,
    tables,
};
use crate::shard::Error;

const PAGE_BYTES: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(super) struct Query {
    key_condition_expression: String,
    #[serde(default = "forward")]
    scan_index_forward: bool,
    #[serde(flatten)]
    options: Scan,
}

fn forward() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(super) struct Scan {
    table_name: String,
    #[serde(default, deserialize_with = "present")]
    exclusive_start_key: Option<Item>,
    #[serde(default, deserialize_with = "present")]
    limit: Option<u32>,
    #[serde(default, deserialize_with = "present")]
    filter_expression: Option<String>,
    #[serde(default, deserialize_with = "present")]
    projection_expression: Option<String>,
    #[serde(default)]
    expression_attribute_names: BTreeMap<String, String>,
    #[serde(default)]
    expression_attribute_values: Item,
    #[serde(default, deserialize_with = "present")]
    select: Option<Select>,
    #[serde(default, rename = "ConsistentRead")]
    _consistent_read: bool,
    #[serde(default, rename = "ReturnConsumedCapacity")]
    _return_consumed_capacity: NoReturn,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Select {
    AllAttributes,
    SpecificAttributes,
    Count,
}

pub(crate) struct ReadPage {
    condition: Option<Condition>,
    filter: Option<Condition>,
    projection: Option<Projection>,
    cursor: Option<Item>,
    limit: usize,
    count_only: bool,
    pub(crate) forward: bool,
}

pub(crate) type Bounds = (Bound<Vec<u8>>, Bound<Vec<u8>>);

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct Page {
    #[serde(skip_serializing_if = "Option::is_none")]
    items: Option<Vec<Item>>,
    count: usize,
    scanned_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_evaluated_key: Option<Item>,
    #[serde(skip)]
    bytes: usize,
    #[serde(skip)]
    last_key: Option<Item>,
}

impl Query {
    pub(super) async fn execute(self, shard: &Shard) -> Result<Page, Error> {
        self.options
            .execute(
                shard,
                Some(&self.key_condition_expression),
                self.scan_index_forward,
            )
            .await
    }
}

impl Scan {
    pub(super) async fn execute(
        self,
        shard: &Shard,
        condition: Option<&str>,
        forward: bool,
    ) -> Result<Page, Error> {
        tables::validate_table_name(&self.table_name)?;
        let limit = self.limit.unwrap_or(u32::MAX) as usize;
        if limit == 0 {
            return Err(Invalid("Limit must be positive").into());
        }
        let count_only = matches!(self.select, Some(Select::Count));
        match (self.select, self.projection_expression.is_some()) {
            (Some(Select::AllAttributes | Select::Count), true)
            | (Some(Select::SpecificAttributes), false) => {
                return Err(Invalid("Select is incompatible with ProjectionExpression").into());
            }
            _ => {}
        }
        let mut bindings = Bindings::new(
            self.expression_attribute_names,
            self.expression_attribute_values,
        );
        let condition = condition
            .map(|text| Condition::parse(text, &mut bindings))
            .transpose()?;
        let filter = self
            .filter_expression
            .as_deref()
            .map(|text| Condition::parse(text, &mut bindings))
            .transpose()?;
        let projection = self
            .projection_expression
            .as_deref()
            .map(|text| Projection::parse(text, &mut bindings))
            .transpose()?;
        bindings.finish()?;
        shard
            .read_page(
                self.table_name,
                ReadPage {
                    condition,
                    filter,
                    projection,
                    cursor: self.exclusive_start_key,
                    limit,
                    count_only,
                    forward,
                },
            )
            .await
    }
}

impl ReadPage {
    pub(crate) fn bounds(&self, table: &Table) -> Result<Bounds, Invalid> {
        let schema = &table.key;
        let mut bounds = if let Some(condition) = &self.condition {
            if self
                .filter
                .as_ref()
                .is_some_and(|filter| filter.references_key(schema))
            {
                return Err(Invalid(
                    "Query filters cannot reference primary key attributes",
                ));
            }
            condition.query_bounds(schema)?
        } else {
            (Bound::Unbounded, Bound::Unbounded)
        };
        if let Some(cursor) = &self.cursor {
            let encoded = schema.encode(cursor, true)?;
            if !bounds.contains(&encoded) {
                return Err(Invalid(
                    "ExclusiveStartKey does not match the query key condition",
                ));
            }
            if self.forward {
                bounds.0 = Bound::Excluded(encoded);
            } else {
                bounds.1 = Bound::Excluded(encoded);
            }
        }
        Ok(bounds)
    }

    pub(crate) fn page(&self) -> Page {
        Page {
            items: (!self.count_only).then(Vec::new),
            count: 0,
            scanned_count: 0,
            last_evaluated_key: None,
            bytes: 0,
            last_key: None,
        }
    }
}

impl Page {
    pub(crate) fn evaluate(
        &mut self,
        request: &ReadPage,
        table: &Table,
        mut item: Item,
    ) -> Result<bool, Invalid> {
        let size = item_size(&mut item)?;
        if self.bytes + size > PAGE_BYTES {
            self.last_evaluated_key = self.last_key.take();
            return Ok(false);
        }
        self.bytes += size;
        self.scanned_count += 1;
        self.last_key = Some(table.key.extract_key(&item)?);
        if request
            .filter
            .as_ref()
            .is_none_or(|filter| filter.matches(&item))
        {
            self.count += 1;
            if let Some(items) = &mut self.items {
                items.push(match &request.projection {
                    Some(projection) => projection.apply(&item),
                    None => item,
                });
            }
        }
        if self.scanned_count >= request.limit || self.bytes == PAGE_BYTES {
            self.last_evaluated_key = self.last_key.take();
            return Ok(false);
        }
        Ok(true)
    }
}
