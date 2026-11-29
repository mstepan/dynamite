use std::collections::BTreeMap;

use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::CONTENT_TYPE,
};
use protocol::{KEY_ATTRIBUTE, TABLE_NAME};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::shard::Shard;

const MAX_BODY_BYTES: usize = 3 * 1024 * 1024;

pub(super) type Item = BTreeMap<String, StringAttribute>;

#[derive(Deserialize, Serialize)]
pub(super) enum StringAttribute {
    S(String),
}

pub(super) fn encode_item(item: &Item) -> String {
    serde_json::to_string(item).expect("string attributes serialize to JSON")
}

#[derive(Default, Deserialize)]
#[serde(try_from = "String")]
struct NoReturn;

impl TryFrom<String> for NoReturn {
    type Error = InvalidItem;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value == "NONE" {
            Ok(Self)
        } else {
            Err(InvalidItem("Only the NONE return option is supported"))
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct PutItem {
    table_name: String,
    item: Item,
    #[serde(default, rename = "ReturnValues")]
    _return_values: NoReturn,
    #[serde(default, rename = "ReturnConsumedCapacity")]
    _return_consumed_capacity: NoReturn,
    #[serde(default, rename = "ReturnItemCollectionMetrics")]
    _return_item_collection_metrics: NoReturn,
    #[serde(default, rename = "ReturnValuesOnConditionCheckFailure")]
    _return_values_on_condition_check_failure: NoReturn,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct GetItem {
    table_name: String,
    key: Item,
    #[serde(default, rename = "ConsistentRead")]
    _consistent_read: bool,
    #[serde(default, rename = "ReturnConsumedCapacity")]
    _return_consumed_capacity: NoReturn,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct DeleteItem {
    table_name: String,
    key: Item,
    #[serde(default, rename = "ReturnValues")]
    _return_values: NoReturn,
    #[serde(default, rename = "ReturnConsumedCapacity")]
    _return_consumed_capacity: NoReturn,
    #[serde(default, rename = "ReturnItemCollectionMetrics")]
    _return_item_collection_metrics: NoReturn,
    #[serde(default, rename = "ReturnValuesOnConditionCheckFailure")]
    _return_values_on_condition_check_failure: NoReturn,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(super) struct InvalidItem(&'static str);

fn partition_key(item: &Item) -> Result<&str, InvalidItem> {
    let StringAttribute::S(key) = item
        .get(KEY_ATTRIBUTE)
        .ok_or(InvalidItem("Missing partition key `key`"))?;
    if !(1..=2048).contains(&key.len()) {
        return Err(InvalidItem(
            "Partition key must contain 1 to 2,048 UTF-8 bytes",
        ));
    }
    Ok(key)
}

pub(super) fn validate_item(item: &Item) -> Result<&str, InvalidItem> {
    let key = partition_key(item)?;
    if item.keys().any(|name| !(1..65536).contains(&name.len())) {
        return Err(InvalidItem(
            "Attribute names must contain 1 to 65,535 UTF-8 bytes",
        ));
    }
    if item
        .iter()
        .map(|(name, StringAttribute::S(value))| name.len() + value.len())
        .sum::<usize>()
        > 400 * 1024
    {
        return Err(InvalidItem("Item exceeds 400 KiB"));
    }
    Ok(key)
}

fn validate_key(key: &Item) -> Result<&str, InvalidItem> {
    if key.len() != 1 {
        return Err(InvalidItem("Key must contain only the partition key `key`"));
    }
    partition_key(key)
}

enum ApiError {
    Validation(String),
    TableNotFound,
    UnknownOperation,
    Internal,
}

impl From<InvalidItem> for ApiError {
    fn from(error: InvalidItem) -> Self {
        Self::Validation(error.to_string())
    }
}

fn internal(error: impl std::fmt::Display) -> ApiError {
    eprintln!("DynamoDB request failed: {error}");
    ApiError::Internal
}

fn check_table(name: &str) -> Result<(), ApiError> {
    if name != TABLE_NAME {
        return Err(ApiError::TableNotFound);
    }
    Ok(())
}

fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, ApiError> {
    // Serde structs also accept positional arrays, while DynamoDB requires request objects.
    if body.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return Err(ApiError::Validation(
            "Request body must be a JSON object".into(),
        ));
    }
    serde_json::from_slice(body).map_err(|error| ApiError::Validation(error.to_string()))
}

pub(super) async fn handle(shard: &Shard, request: Request<Incoming>) -> Response<Full<Bytes>> {
    let (status, body) = match execute(shard, request).await {
        Ok(body) => (StatusCode::OK, body),
        Err(error) => {
            let (status, kind, message) = match error {
                ApiError::Validation(message) => {
                    (StatusCode::BAD_REQUEST, "ValidationException", message)
                }
                ApiError::TableNotFound => (
                    StatusCode::BAD_REQUEST,
                    "ResourceNotFoundException",
                    "Requested table was not found".into(),
                ),
                ApiError::UnknownOperation => (
                    StatusCode::BAD_REQUEST,
                    "UnknownOperationException",
                    "Unsupported DynamoDB operation".into(),
                ),
                ApiError::Internal => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "InternalServerError",
                    "Could not complete the storage operation".into(),
                ),
            };
            (status, json!({"__type": kind, "message": message}))
        }
    };
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/x-amz-json-1.0")
        .body(Full::new(Bytes::from(body.to_string())))
        .expect("static response headers are valid")
}

async fn execute(shard: &Shard, request: Request<Incoming>) -> Result<Value, ApiError> {
    let (parts, body) = request.into_parts();
    if parts.method != Method::POST || parts.uri.path() != "/" {
        return Err(ApiError::UnknownOperation);
    }
    let target = parts
        .headers
        .get("x-amz-target")
        .and_then(|value| value.to_str().ok());
    let body = Limited::new(body, MAX_BODY_BYTES)
        .collect()
        .await
        .map_err(|_| ApiError::Validation("Request body is unreadable or exceeds 3 MiB".into()))?
        .to_bytes();
    match target {
        Some("DynamoDB_20120810.PutItem") => {
            let request: PutItem = decode(&body)?;
            check_table(&request.table_name)?;
            let key = validate_item(&request.item)?;
            let item = encode_item(&request.item);
            shard
                .put(key.as_bytes(), &item)
                .await
                .map_err(internal)
                .map(|()| json!({}))
        }
        Some("DynamoDB_20120810.GetItem") => {
            let request: GetItem = decode(&body)?;
            check_table(&request.table_name)?;
            let key = validate_key(&request.key)?;
            shard
                .get(key.as_bytes())
                .await
                .map_err(internal)
                .and_then(|item| {
                    if let Some(item) = item {
                        let item: Value = serde_json::from_str(&item).map_err(internal)?;
                        Ok(json!({"Item": item}))
                    } else {
                        Ok(json!({}))
                    }
                })
        }
        Some("DynamoDB_20120810.DeleteItem") => {
            let request: DeleteItem = decode(&body)?;
            check_table(&request.table_name)?;
            let key = validate_key(&request.key)?;
            shard
                .delete(key.as_bytes())
                .await
                .map_err(internal)
                .map(|()| json!({}))
        }
        _ => Err(ApiError::UnknownOperation),
    }
}
