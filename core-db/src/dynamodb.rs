mod keys;
mod tables;

use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::CONTENT_TYPE,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::shard::{Error, Shard};

pub(crate) use keys::{Invalid, Item, normalize_item};
pub(crate) use tables::Table;
use tables::{CreateTable, ListTables, TableName};

const MAX_BODY_BYTES: usize = 3 * 1024 * 1024;

#[derive(Default, Deserialize)]
#[serde(try_from = "String")]
struct NoReturn;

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

enum ApiError {
    Validation(String),
    UnknownOperation,
    Shard(Error),
}

impl From<Invalid> for ApiError {
    fn from(error: Invalid) -> Self {
        Self::Validation(error.to_string())
    }
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        Self::Shard(error)
    }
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
                ApiError::Shard(error @ Error::NotFound) => (
                    StatusCode::BAD_REQUEST,
                    "ResourceNotFoundException",
                    error.to_string(),
                ),
                ApiError::Shard(error @ Error::AlreadyExists) => (
                    StatusCode::BAD_REQUEST,
                    "ResourceInUseException",
                    error.to_string(),
                ),
                ApiError::Shard(Error::Invalid(error)) => (
                    StatusCode::BAD_REQUEST,
                    "ValidationException",
                    error.to_string(),
                ),
                ApiError::UnknownOperation => (
                    StatusCode::BAD_REQUEST,
                    "UnknownOperationException",
                    "Unsupported DynamoDB operation".into(),
                ),
                ApiError::Shard(error) => {
                    eprintln!("DynamoDB request failed: {error}");
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "InternalServerError",
                        "Could not complete the storage operation".into(),
                    )
                }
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
        Some("DynamoDB_20120810.CreateTable") => {
            let (name, table) = decode::<CreateTable>(&body)?.validate()?;
            let table = shard.create(name.clone(), table).await?;
            Ok(json!({"TableDescription": table.description(name, "ACTIVE")}))
        }
        Some("DynamoDB_20120810.DescribeTable") => {
            let TableName { table_name } = decode(&body)?;
            tables::validate_table_name(&table_name)?;
            let table = shard.describe(table_name.clone()).await?;
            Ok(json!({"Table": table.description(table_name, "ACTIVE")}))
        }
        Some("DynamoDB_20120810.ListTables") => {
            let (start, limit) = decode::<ListTables>(&body)?.validate()?;
            shard
                .list(start, limit)
                .await
                .map_err(ApiError::from)
                .map(|mut names| {
                    if names.len() > limit {
                        names.pop();
                        json!({"LastEvaluatedTableName": names.last(), "TableNames": names})
                    } else {
                        json!({"TableNames": names})
                    }
                })
        }
        Some("DynamoDB_20120810.DeleteTable") => {
            let TableName { table_name } = decode(&body)?;
            tables::validate_table_name(&table_name)?;
            let table = shard.delete_table(table_name.clone()).await?;
            Ok(json!({"TableDescription": table.description(table_name, "DELETING")}))
        }
        Some("DynamoDB_20120810.PutItem") => {
            let request: PutItem = decode(&body)?;
            tables::validate_table_name(&request.table_name)?;
            shard.put(request.table_name, request.item).await?;
            Ok(json!({}))
        }
        Some("DynamoDB_20120810.GetItem") => {
            let request: GetItem = decode(&body)?;
            tables::validate_table_name(&request.table_name)?;
            match shard.get(request.table_name, request.key).await? {
                Some(item) => Ok(json!({"Item": item})),
                None => Ok(json!({})),
            }
        }
        Some("DynamoDB_20120810.DeleteItem") => {
            let request: DeleteItem = decode(&body)?;
            tables::validate_table_name(&request.table_name)?;
            shard.delete(request.table_name, request.key).await?;
            Ok(json!({}))
        }
        _ => Err(ApiError::UnknownOperation),
    }
}
