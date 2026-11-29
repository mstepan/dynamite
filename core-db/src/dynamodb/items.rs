use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use super::{
    ApiError, Invalid, Item, Shard,
    expressions::{Bindings, Condition, Projection, Update},
    normalize_item, tables,
};
use crate::shard::Error;

#[derive(Default, Deserialize)]
#[serde(try_from = "String")]
pub(super) struct NoReturn;

impl TryFrom<String> for NoReturn {
    type Error = Invalid;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value == "NONE" {
            Ok(Self)
        } else {
            Err(Invalid("Only the NONE return option is supported"))
        }
    }
}

pub(super) fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE", try_from = "String")]
enum ReturnValues {
    #[default]
    None,
    AllOld,
    AllNew,
    UpdatedOld,
    UpdatedNew,
}

impl TryFrom<String> for ReturnValues {
    type Error = Invalid;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "NONE" => Ok(Self::None),
            "ALL_OLD" => Ok(Self::AllOld),
            "ALL_NEW" => Ok(Self::AllNew),
            "UPDATED_OLD" => Ok(Self::UpdatedOld),
            "UPDATED_NEW" => Ok(Self::UpdatedNew),
            _ => Err(Invalid("Invalid ReturnValues option")),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(try_from = "String")]
enum FailureValues {
    #[default]
    None,
    AllOld,
}

impl TryFrom<String> for FailureValues {
    type Error = Invalid;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "NONE" => Ok(Self::None),
            "ALL_OLD" => Ok(Self::AllOld),
            _ => Err(Invalid(
                "Invalid ReturnValuesOnConditionCheckFailure option",
            )),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WriteOptions {
    #[serde(default, deserialize_with = "present")]
    condition_expression: Option<String>,
    #[serde(default)]
    expression_attribute_names: BTreeMap<String, String>,
    #[serde(default)]
    expression_attribute_values: Item,
    #[serde(default)]
    return_values: ReturnValues,
    #[serde(default)]
    return_values_on_condition_check_failure: FailureValues,
    #[serde(default, rename = "ReturnConsumedCapacity")]
    _return_consumed_capacity: NoReturn,
    #[serde(default, rename = "ReturnItemCollectionMetrics")]
    _return_item_collection_metrics: NoReturn,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(super) struct PutItem {
    table_name: String,
    item: Item,
    #[serde(flatten)]
    options: WriteOptions,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(super) struct GetItem {
    table_name: String,
    key: Item,
    #[serde(default, deserialize_with = "present")]
    projection_expression: Option<String>,
    #[serde(default)]
    expression_attribute_names: BTreeMap<String, String>,
    #[serde(default, rename = "ConsistentRead")]
    _consistent_read: bool,
    #[serde(default, rename = "ReturnConsumedCapacity")]
    _return_consumed_capacity: NoReturn,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(super) struct DeleteItem {
    table_name: String,
    key: Item,
    #[serde(flatten)]
    options: WriteOptions,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(super) struct UpdateItem {
    table_name: String,
    key: Item,
    #[serde(default, deserialize_with = "present")]
    update_expression: Option<String>,
    #[serde(flatten)]
    options: WriteOptions,
}

enum Mutation<U> {
    Put,
    Delete,
    Update(U),
}

pub(crate) struct Write {
    mutation: Mutation<Update>,
    condition: Option<Condition>,
    values: ReturnValues,
    failure_values: FailureValues,
}

impl Write {
    fn new(mutation: Mutation<Option<String>>, options: WriteOptions) -> Result<Self, Invalid> {
        let mut bindings = Bindings::new(
            options.expression_attribute_names,
            options.expression_attribute_values,
        );
        let mutation = match mutation {
            Mutation::Put => Mutation::Put,
            Mutation::Delete => Mutation::Delete,
            Mutation::Update(expression) => {
                let update = expression
                    .as_deref()
                    .map(|text| Update::parse(text, &mut bindings))
                    .transpose()?;
                Mutation::Update(update.unwrap_or_default())
            }
        };
        let condition = options
            .condition_expression
            .as_deref()
            .map(|condition| Condition::parse(condition, &mut bindings))
            .transpose()?;
        bindings.finish()?;
        if !matches!(mutation, Mutation::Update(_))
            && !matches!(
                options.return_values,
                ReturnValues::None | ReturnValues::AllOld
            )
        {
            return Err(Invalid(
                "ReturnValues must be NONE or ALL_OLD for this operation",
            ));
        }
        Ok(Self {
            mutation,
            condition,
            values: options.return_values,
            failure_values: options.return_values_on_condition_check_failure,
        })
    }

    pub(crate) fn run(
        self,
        mut input: Item,
        old: Option<Item>,
    ) -> Result<(Option<Item>, Option<Item>), Error> {
        if let Mutation::Update(update) = &self.mutation {
            update.validate_key(&input)?;
        }
        if matches!(self.mutation, Mutation::Put | Mutation::Update(_)) {
            normalize_item(&mut input)?;
        }
        let empty = Item::new();
        if self
            .condition
            .as_ref()
            .is_some_and(|condition| !condition.matches(old.as_ref().unwrap_or(&empty)))
        {
            let item = match self.failure_values {
                FailureValues::None => None,
                FailureValues::AllOld => old,
            };
            return Err(Error::ConditionFailed(item));
        }
        let (new, returned) = match self.mutation {
            Mutation::Put => (Some(input), return_old(self.values, old)),
            Mutation::Delete => (None, return_old(self.values, old)),
            Mutation::Update(update) => {
                let before = match self.values {
                    ReturnValues::AllOld => old.clone(),
                    ReturnValues::UpdatedOld => old.as_ref().map(|old| update.project_changed(old)),
                    _ => None,
                };
                let exists = old.is_some();
                let mut new = old.unwrap_or_default();
                update.apply(&mut new, exists)?;
                if !exists {
                    if new.is_empty() && update.has_actions() {
                        return Ok((None, None));
                    }
                    new.extend(input);
                }
                normalize_item(&mut new)?;
                let returned = match self.values {
                    ReturnValues::AllNew => Some(new.clone()),
                    ReturnValues::UpdatedNew => Some(update.project_changed(&new)),
                    _ => before,
                };
                (Some(new), returned)
            }
        };
        Ok((new, returned.filter(|attributes| !attributes.is_empty())))
    }

    pub(crate) fn key_only(&self) -> bool {
        !matches!(self.mutation, Mutation::Put)
    }

    pub(crate) fn needs_old(&self) -> bool {
        matches!(self.mutation, Mutation::Update(_))
            || self.condition.is_some()
            || !matches!(self.values, ReturnValues::None)
    }
}

fn return_old(values: ReturnValues, old: Option<Item>) -> Option<Item> {
    matches!(values, ReturnValues::AllOld)
        .then_some(old)
        .flatten()
}

async fn write(
    shard: &Shard,
    table_name: String,
    item: Item,
    write: Write,
) -> Result<Value, ApiError> {
    tables::validate_table_name(&table_name)?;
    let attributes = shard.write_item(table_name, item, write).await?;
    Ok(attributes.map_or_else(|| json!({}), |attributes| json!({"Attributes": attributes})))
}

impl PutItem {
    pub(super) async fn execute(self, shard: &Shard) -> Result<Value, ApiError> {
        let mutation = Write::new(Mutation::Put, self.options)?;
        write(shard, self.table_name, self.item, mutation).await
    }
}

impl DeleteItem {
    pub(super) async fn execute(self, shard: &Shard) -> Result<Value, ApiError> {
        let mutation = Write::new(Mutation::Delete, self.options)?;
        write(shard, self.table_name, self.key, mutation).await
    }
}

impl UpdateItem {
    pub(super) async fn execute(self, shard: &Shard) -> Result<Value, ApiError> {
        let mutation = Write::new(Mutation::Update(self.update_expression), self.options)?;
        write(shard, self.table_name, self.key, mutation).await
    }
}

impl GetItem {
    pub(super) async fn execute(self, shard: &Shard) -> Result<Value, ApiError> {
        tables::validate_table_name(&self.table_name)?;
        let mut bindings = Bindings::new(self.expression_attribute_names, Item::new());
        let projection = self
            .projection_expression
            .as_deref()
            .map(|text| Projection::parse(text, &mut bindings))
            .transpose()?;
        bindings.finish()?;
        Ok(
            match (shard.get(self.table_name, self.key).await?, projection) {
                (Some(item), Some(projection)) => json!({"Item": projection.apply(&item)}),
                (Some(item), None) => json!({"Item": item}),
                (None, _) => json!({}),
            },
        )
    }
}

#[cfg(test)]
mod tests;
