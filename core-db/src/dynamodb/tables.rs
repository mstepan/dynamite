use std::{collections::BTreeMap, fmt, marker::PhantomData};

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};
use serde_json::{Value, json};

use super::keys::{Invalid, KeyAttribute, KeySchema, ScalarAttributeType};

struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Table {
    pub(crate) key: KeySchema,
    billing: Billing,
}

#[derive(Serialize, Deserialize)]
enum Billing {
    OnDemand,
    Provisioned(Throughput),
}

#[derive(Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum BillingMode {
    PayPerRequest,
    Provisioned,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct Throughput {
    read_capacity_units: i64,
    write_capacity_units: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct Definition {
    attribute_name: String,
    attribute_type: ScalarAttributeType,
}

#[derive(Deserialize)]
enum KeyType {
    #[serde(rename = "HASH")]
    Hash,
    #[serde(rename = "RANGE")]
    Range,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct Element {
    attribute_name: String,
    key_type: KeyType,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(super) struct CreateTable {
    table_name: String,
    attribute_definitions: Vec<Object<Definition>>,
    key_schema: Vec<Object<Element>>,
    billing_mode: Option<BillingMode>,
    provisioned_throughput: Option<Object<Throughput>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(super) struct TableName {
    pub(super) table_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(super) struct ListTables {
    exclusive_start_table_name: Option<String>,
    limit: Option<usize>,
}

impl CreateTable {
    pub(super) fn validate(self) -> Result<(String, Table), Invalid> {
        validate_table_name(&self.table_name)?;
        let (partition, sort) = match self.key_schema.as_slice() {
            [
                Object(
                    partition @ Element {
                        key_type: KeyType::Hash,
                        ..
                    },
                ),
            ] => (partition, None),
            [
                Object(
                    partition @ Element {
                        key_type: KeyType::Hash,
                        ..
                    },
                ),
                Object(
                    sort @ Element {
                        key_type: KeyType::Range,
                        ..
                    },
                ),
            ] => (partition, Some(sort)),
            _ => {
                return Err(Invalid(
                    "KeySchema requires a HASH key followed by an optional RANGE key",
                ));
            }
        };
        let mut definitions = BTreeMap::new();
        for Object(definition) in self.attribute_definitions {
            if definitions
                .insert(definition.attribute_name, definition.attribute_type)
                .is_some()
            {
                return Err(Invalid("Duplicate attribute definition"));
            }
        }

        let mut key_attribute = |element: &Element| {
            let name = &element.attribute_name;
            if !(1..=255).contains(&name.len()) {
                return Err(Invalid(
                    "Key attribute names must contain 1 to 255 UTF-8 bytes",
                ));
            }
            let scalar = definitions
                .remove(name)
                .ok_or(Invalid("Key attribute lacks an attribute definition"))?;
            Ok(KeyAttribute {
                name: name.clone(),
                scalar,
            })
        };
        let key = KeySchema {
            partition: key_attribute(partition)?,
            sort: sort.map(key_attribute).transpose()?,
        };
        if !definitions.is_empty() {
            return Err(Invalid(
                "Attribute definitions must match the primary key schema",
            ));
        }

        let billing = match (
            self.billing_mode.unwrap_or(BillingMode::Provisioned),
            self.provisioned_throughput,
        ) {
            (BillingMode::PayPerRequest, None) => Billing::OnDemand,
            (BillingMode::Provisioned, Some(Object(units)))
                if units.read_capacity_units > 0 && units.write_capacity_units > 0 =>
            {
                Billing::Provisioned(units)
            }
            _ => {
                return Err(Invalid(
                    "ProvisionedThroughput requires positive units and PROVISIONED billing",
                ));
            }
        };
        Ok((self.table_name, Table { key, billing }))
    }
}

impl ListTables {
    pub(super) fn validate(self) -> Result<(Option<String>, usize), Invalid> {
        if let Some(start) = &self.exclusive_start_table_name {
            validate_table_name(start)?;
        }
        let limit = self.limit.unwrap_or(100);
        if !(1..=100).contains(&limit) {
            return Err(Invalid("ListTables Limit must be between 1 and 100"));
        }
        Ok((self.exclusive_start_table_name, limit))
    }
}

impl Table {
    pub(super) fn description(&self, name: String, status: &str) -> Value {
        let keys = std::iter::once((&self.key.partition, "HASH"))
            .chain(self.key.sort.iter().map(|key| (key, "RANGE")));
        let mut schema = Vec::new();
        let mut definitions = Vec::new();
        for (key, role) in keys {
            schema.push(json!({"AttributeName": key.name, "KeyType": role}));
            definitions.push(json!({"AttributeName": key.name, "AttributeType": key.scalar}));
        }
        let mut description = json!({
            "TableName": name,
            "TableStatus": status,
            "KeySchema": schema,
            "AttributeDefinitions": definitions,
        });
        match &self.billing {
            Billing::OnDemand => {
                description["BillingModeSummary"] = json!({"BillingMode": "PAY_PER_REQUEST"})
            }
            Billing::Provisioned(units) => {
                description["BillingModeSummary"] = json!({"BillingMode": "PROVISIONED"});
                description["ProvisionedThroughput"] = json!(units);
            }
        }
        description
    }
}

pub(super) fn validate_table_name(name: &str) -> Result<(), Invalid> {
    if (3..=255).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
    {
        Ok(())
    } else {
        Err(Invalid(
            "Table name must contain 3 to 255 letters, digits, dots, underscores, or hyphens",
        ))
    }
}
