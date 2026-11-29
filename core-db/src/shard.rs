//! Dynamite single-node key-value storage.

#[cfg(test)]
mod tests;

use std::{path::Path, sync::Arc};

use protocol::{KEY_ATTRIBUTE, VALUE_ATTRIBUTE};
use redb::{Database, Durability, ReadableDatabase, ReadableTable, TableDefinition, TableError};
use tokio::task::spawn_blocking;

use crate::dynamodb::{InvalidItem, Item, StringAttribute, validate_item};

const ITEMS: TableDefinition<&[u8], &str> = TableDefinition::new("items");
const LEGACY_ITEMS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("items");
const ARCHIVE: TableDefinition<&[u8], &[u8]> = TableDefinition::new("legacy_items");

/// An open, durable key-value shard. Call its async methods from a Tokio runtime.
///
/// Dropping a shard may flush storage synchronously. A write can still commit
/// if its future is dropped after the blocking task starts.
pub(super) struct Shard {
    database: Arc<Database>,
}

impl Shard {
    /// Opens or creates a shard at `path`.
    pub(super) async fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref().to_owned();
        let database = run_blocking(move || {
            let database = Database::create(path)?;
            let mut transaction = database.begin_write()?;
            transaction.set_durability(Durability::Immediate)?;
            match transaction.open_table(ITEMS) {
                Ok(_) => {}
                Err(TableError::TableTypeMismatch(_)) => {
                    transaction.rename_table(transaction.open_table(LEGACY_ITEMS)?, ARCHIVE)?;
                    let archive = transaction.open_table(ARCHIVE)?;
                    let mut items = transaction.open_table(ITEMS)?;
                    for row in archive.iter()? {
                        let (key, value) = row?;
                        let item = legacy_item(key.value(), value.value())?;
                        items.insert(key.value(), serde_json::to_string(&item)?.as_str())?;
                    }
                }
                Err(error) => return Err(error.into()),
            }
            transaction.commit()?;
            Ok(database)
        })
        .await?;

        Ok(Self {
            database: Arc::new(database),
        })
    }

    /// Inserts or replaces a value and returns after the change is durable.
    pub(super) async fn put(&self, key: &[u8], value: &str) -> Result<(), Error> {
        let value = value.to_owned();
        self.write(key, move |table, key| {
            table.insert(key, value.as_str())?;
            Ok(())
        })
        .await
    }

    /// Returns the committed value for `key`, if present.
    pub(super) async fn get(&self, key: &[u8]) -> Result<Option<String>, Error> {
        let database = Arc::clone(&self.database);
        let key = key.to_vec();
        run_blocking(move || {
            let transaction = database.begin_read()?;
            let table = transaction.open_table(ITEMS)?;
            Ok(table
                .get(key.as_slice())?
                .map(|value| value.value().to_owned()))
        })
        .await
    }

    /// Durably removes `key`. An absent key also returns success.
    pub(super) async fn delete(&self, key: &[u8]) -> Result<(), Error> {
        self.write(key, |table, key| {
            table.remove(key)?;
            Ok(())
        })
        .await
    }

    async fn write(
        &self,
        key: &[u8],
        mutate: impl FnOnce(&mut redb::Table<'_, &[u8], &str>, &[u8]) -> Result<(), redb::Error>
        + Send
        + 'static,
    ) -> Result<(), Error> {
        let database = Arc::clone(&self.database);
        let key = key.to_vec();
        run_blocking(move || {
            let mut transaction = database.begin_write()?;
            transaction.set_durability(Durability::Immediate)?;
            mutate(&mut transaction.open_table(ITEMS)?, &key)?;
            transaction.commit()?;
            Ok(())
        })
        .await
    }
}

#[derive(Debug, thiserror::Error)]
enum LegacyError {
    #[error("Legacy item contains invalid UTF-8: {0}")]
    Utf8(#[from] std::str::Utf8Error),
    #[error("Legacy item is incompatible with the DynamoDB schema: {0}")]
    InvalidItem(#[from] InvalidItem),
}

fn legacy_item(key: &[u8], value: &[u8]) -> Result<Item, LegacyError> {
    let item = [
        (
            KEY_ATTRIBUTE.to_owned(),
            StringAttribute::S(std::str::from_utf8(key)?.to_owned()),
        ),
        (
            VALUE_ATTRIBUTE.to_owned(),
            StringAttribute::S(std::str::from_utf8(value)?.to_owned()),
        ),
    ]
    .into();
    validate_item(&item)?;
    Ok(item)
}

/// A failure in the shard's storage or blocking task.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(super) struct Error(#[source] Box<dyn std::error::Error + Send + Sync>);

async fn run_blocking<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T, Box<dyn std::error::Error + Send + Sync>> + Send + 'static,
) -> Result<T, Error> {
    spawn_blocking(operation)
        .await
        .map_err(|error| Error(Box::new(error)))?
        .map_err(Error)
}
