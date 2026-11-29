//! Dynamite single-node key-value storage.

#[cfg(test)]
mod tests;

use std::{path::Path, sync::Arc};

use protocol::{KEY_ATTRIBUTE, VALUE_ATTRIBUTE};
use redb::{
    Database, ReadableDatabase, ReadableTable, TableDefinition, TableError, WriteTransaction,
};
use tokio::task::spawn_blocking;

use crate::dynamodb::{InvalidItem, Item, StringAttribute, encode_item, validate_item};

const ITEMS: TableDefinition<&[u8], &str> = TableDefinition::new("items");
const LEGACY_ITEMS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("items");
const ARCHIVE: TableDefinition<&[u8], &[u8]> = TableDefinition::new("legacy_items");

type StorageError = Box<dyn std::error::Error + Send + Sync>;
type StorageResult<T> = Result<T, StorageError>;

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
        run_blocking(move || {
            Database::create(path)
                .map_err(StorageError::from)
                .and_then(|database| {
                    write_transaction(&database, initialize_items).map(|()| database)
                })
        })
        .await
        .map(|database| Self {
            database: Arc::new(database),
        })
    }

    /// Inserts or replaces a value and returns after the change is durable.
    pub(super) async fn put(&self, key: &[u8], value: &str) -> Result<(), Error> {
        let value = value.to_owned();
        self.write(key, move |table, key| {
            table.insert(key, value.as_str()).map(|_| ())
        })
        .await
    }

    /// Returns the committed value for `key`, if present.
    pub(super) async fn get(&self, key: &[u8]) -> Result<Option<String>, Error> {
        let database = Arc::clone(&self.database);
        let key = key.to_vec();
        run_blocking(move || {
            database
                .begin_read()
                .map_err(StorageError::from)
                .and_then(|transaction| transaction.open_table(ITEMS).map_err(StorageError::from))
                .and_then(|table| {
                    table
                        .get(key.as_slice())
                        .map(|result| result.map(|value| value.value().to_owned()))
                        .map_err(StorageError::from)
                })
        })
        .await
    }

    /// Durably removes `key`. An absent key also returns success.
    pub(super) async fn delete(&self, key: &[u8]) -> Result<(), Error> {
        self.write(key, |table, key| table.remove(key).map(|_| ()))
            .await
    }

    async fn write(
        &self,
        key: &[u8],
        mutate: impl FnOnce(&mut redb::Table<'_, &[u8], &str>, &[u8]) -> Result<(), redb::StorageError>
        + Send
        + 'static,
    ) -> Result<(), Error> {
        let database = Arc::clone(&self.database);
        let key = key.to_vec();
        run_blocking(move || {
            write_transaction(&database, |transaction| {
                transaction
                    .open_table(ITEMS)
                    .map_err(StorageError::from)
                    .and_then(|mut table| mutate(&mut table, &key).map_err(StorageError::from))
            })
        })
        .await
    }
}

fn write_transaction(
    database: &Database,
    update: impl FnOnce(&WriteTransaction) -> StorageResult<()>,
) -> StorageResult<()> {
    // redb defaults to immediate durability for every write transaction.
    database
        .begin_write()
        .map_err(StorageError::from)
        .and_then(|transaction| {
            update(&transaction).and_then(|()| transaction.commit().map_err(StorageError::from))
        })
}

fn initialize_items(transaction: &WriteTransaction) -> StorageResult<()> {
    match transaction.open_table(ITEMS) {
        Ok(_) => Ok(()),
        Err(TableError::TableTypeMismatch(_)) => migrate_items(transaction),
        Err(error) => Err(error.into()),
    }
}

fn migrate_items(transaction: &WriteTransaction) -> StorageResult<()> {
    transaction
        .open_table(LEGACY_ITEMS)
        .and_then(|legacy| transaction.rename_table(legacy, ARCHIVE))
        .and_then(|()| transaction.open_table(ARCHIVE))
        .and_then(|archive| transaction.open_table(ITEMS).map(|items| (archive, items)))
        .map_err(StorageError::from)
        .and_then(|(archive, mut items)| {
            archive
                .iter()
                .map_err(StorageError::from)
                .and_then(|mut rows| {
                    rows.try_for_each(|row| {
                        row.map_err(StorageError::from).and_then(|(key, value)| {
                            let item = legacy_item(key.value(), value.value())?;
                            items
                                .insert(key.value(), encode_item(&item).as_str())
                                .map(|_| ())
                                .map_err(StorageError::from)
                        })
                    })
                })
        })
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
pub(super) struct Error(#[source] StorageError);

async fn run_blocking<T: Send + 'static>(
    operation: impl FnOnce() -> StorageResult<T> + Send + 'static,
) -> Result<T, Error> {
    spawn_blocking(operation)
        .await
        .map_err(|error| Error(Box::new(error)))
        .and_then(|result| result.map_err(Error))
}
