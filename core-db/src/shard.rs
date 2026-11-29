//! Dynamite single-node key-value storage.

#[cfg(test)]
mod tests;

use std::{path::Path, sync::Arc};

use redb::{Database, Durability, ReadableDatabase, ReadableTable, TableDefinition};
use tokio::task::spawn_blocking;

const ITEMS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("items");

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
            let transaction = database.begin_write()?;
            transaction.open_table(ITEMS)?;
            transaction.commit()?;
            Ok(database)
        })
        .await?;

        Ok(Self {
            database: Arc::new(database),
        })
    }

    /// Inserts or replaces a value and returns after the change is durable.
    pub(super) async fn put(&self, key: &[u8], value: &[u8]) -> Result<(), Error> {
        let value = value.to_vec();
        self.write(key, move |table, key| {
            table.insert(key, value.as_slice())?;
            Ok(())
        })
        .await
    }

    /// Returns the committed value for `key`, if present.
    pub(super) async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        let database = Arc::clone(&self.database);
        let key = key.to_vec();
        run_blocking(move || {
            let transaction = database.begin_read()?;
            let table = transaction.open_table(ITEMS)?;
            Ok(table
                .get(key.as_slice())?
                .map(|value| value.value().to_vec()))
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
        mutate: impl FnOnce(&mut redb::Table<'_, &[u8], &[u8]>, &[u8]) -> Result<(), redb::Error>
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

/// A failure in the shard's storage or blocking task.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(super) struct Error(#[source] Box<dyn std::error::Error + Send + Sync>);

async fn run_blocking<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T, redb::Error> + Send + 'static,
) -> Result<T, Error> {
    spawn_blocking(operation)
        .await
        .map_err(|error| Error(Box::new(error)))?
        .map_err(|error| Error(Box::new(error)))
}
