//! Durable catalog and item storage for one shard.

#[cfg(test)]
mod tests;

use std::{
    ops::Bound::{Excluded, Unbounded},
    path::Path,
    sync::Arc,
};

use redb::{
    Database, ReadTransaction, ReadableDatabase, ReadableTable, TableDefinition, TableHandle,
    WriteTransaction,
};
use tokio::task::spawn_blocking;

use crate::dynamodb::{Invalid, Item, Page, ReadPage, Table, Write};

const CATALOG: TableDefinition<&str, &str> = TableDefinition::new("catalog_v2");
// Both previous formats used this name with a different type.
const FORMAT_MARKER: TableDefinition<&str, ()> = TableDefinition::new("items");

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("Shard file has an unsupported format. Use a new shard file")]
    UnsupportedFormat,
    #[error("Requested table was not found")]
    NotFound,
    #[error("A table with that name already exists")]
    AlreadyExists,
    #[error("The item table is missing from storage")]
    MissingItems,
    #[error("The conditional request failed")]
    ConditionFailed(Option<Item>),
    #[error("Stored item is invalid: {0}")]
    CorruptItem(Invalid),
    #[error(transparent)]
    Invalid(#[from] Invalid),
    #[error(transparent)]
    Storage(#[from] redb::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
}

pub(crate) struct Shard {
    database: Arc<Database>,
}

impl Shard {
    pub(crate) async fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref().to_owned();
        run_blocking(move || {
            storage(Database::create(path)).and_then(|database| {
                write_transaction(&database, initialize).map(|()| Self {
                    database: Arc::new(database),
                })
            })
        })
        .await
    }

    pub(crate) async fn create(&self, name: String, table: Table) -> Result<Table, Error> {
        self.write(move |transaction| {
            storage(transaction.open_table(CATALOG)).and_then(|mut catalog| {
                storage(catalog.get(name.as_str()))
                    .and_then(|entry| {
                        if entry.is_some() {
                            Err(Error::AlreadyExists)
                        } else {
                            Ok(())
                        }
                    })
                    .and_then(|()| {
                        let items_name = items_name(&name);
                        let entry = serde_json::to_string(&table)
                            .expect("catalog metadata serializes to JSON");
                        storage(transaction.open_table(items_table(&items_name))).and_then(|_| {
                            storage(catalog.insert(name.as_str(), entry.as_str())).map(|_| table)
                        })
                    })
            })
        })
        .await
    }

    pub(crate) async fn describe(&self, name: String) -> Result<Table, Error> {
        self.read(move |transaction| {
            storage(transaction.open_table(CATALOG)).and_then(|catalog| find_table(&catalog, &name))
        })
        .await
    }

    pub(crate) async fn list(
        &self,
        start: Option<String>,
        limit: usize,
    ) -> Result<Vec<String>, Error> {
        self.read(move |transaction| {
            let start = start.as_deref().map_or(Unbounded, Excluded);
            storage(transaction.open_table(CATALOG)).and_then(|catalog| {
                storage(catalog.range((start, Unbounded))).and_then(|entries| {
                    entries
                        .take(limit + 1)
                        .map(|entry| storage(entry).map(|(name, _)| name.value().to_owned()))
                        .collect()
                })
            })
        })
        .await
    }

    pub(crate) async fn delete_table(&self, name: String) -> Result<Table, Error> {
        self.write(move |transaction| {
            storage(transaction.open_table(CATALOG)).and_then(|mut catalog| {
                let table = find_table(&catalog, &name)?;
                storage(transaction.delete_table(items_table(&items_name(&name)))).and_then(
                    |deleted| {
                        if !deleted {
                            return Err(Error::MissingItems);
                        }
                        storage(catalog.remove(name.as_str())).map(|_| table)
                    },
                )
            })
        })
        .await
    }

    pub(crate) async fn get(&self, name: String, key: Item) -> Result<Option<Item>, Error> {
        self.read(move |transaction| {
            storage(transaction.open_table(CATALOG)).and_then(|catalog| {
                let key = find_table(&catalog, &name)?.key.encode(&key, true)?;
                storage(transaction.open_table(items_table(&items_name(&name)))).and_then(|items| {
                    storage(items.get(key.as_slice())).and_then(|item| {
                        item.map(|item| serde_json::from_str(item.value()))
                            .transpose()
                            .map_err(Error::from)
                    })
                })
            })
        })
        .await
    }

    pub(crate) async fn read_page(&self, name: String, request: ReadPage) -> Result<Page, Error> {
        self.read(move |transaction| {
            storage(transaction.open_table(CATALOG)).and_then(|catalog| {
                let table = find_table(&catalog, &name)?;
                let (start, end) = request.bounds(&table)?;
                let bounds = (
                    start.as_ref().map(Vec::as_slice),
                    end.as_ref().map(Vec::as_slice),
                );
                storage(transaction.open_table(items_table(&items_name(&name)))).and_then(|items| {
                    storage(items.range(bounds)).and_then(|mut entries| {
                        let mut page = request.page();
                        while let Some(entry) = if request.forward {
                            entries.next()
                        } else {
                            entries.next_back()
                        } {
                            let keep_going = storage(entry).and_then(|(_, value)| {
                                serde_json::from_str(value.value())
                                    .map_err(Error::from)
                                    .and_then(|item| {
                                        page.evaluate(&request, &table, item)
                                            .map_err(Error::CorruptItem)
                                    })
                            })?;
                            if !keep_going {
                                break;
                            }
                        }
                        Ok(page)
                    })
                })
            })
        })
        .await
    }

    pub(crate) async fn write_item(
        &self,
        name: String,
        input: Item,
        write: Write,
    ) -> Result<Option<Item>, Error> {
        self.write(move |transaction| {
            storage(transaction.open_table(CATALOG)).and_then(|catalog| {
                let key = find_table(&catalog, &name)?
                    .key
                    .encode(&input, write.key_only())?;
                storage(transaction.open_table(items_table(&items_name(&name)))).and_then(
                    |mut items| {
                        let old = if write.needs_old() {
                            storage(items.get(key.as_slice())).and_then(|entry| {
                                entry
                                    .map(|item| serde_json::from_str(item.value()))
                                    .transpose()
                                    .map_err(Error::from)
                            })?
                        } else {
                            None
                        };
                        let (new, returned) = write.run(input, old)?;
                        match new {
                            Some(new) => {
                                let json = serde_json::to_string(&new)
                                    .expect("item attributes serialize to JSON");
                                storage(items.insert(key.as_slice(), json.as_str()))
                                    .map(|_| returned)
                            }
                            None => storage(items.remove(key.as_slice())).map(|_| returned),
                        }
                    },
                )
            })
        })
        .await
    }

    async fn read<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&ReadTransaction) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let database = Arc::clone(&self.database);
        run_blocking(move || {
            storage(database.begin_read()).and_then(|transaction| operation(&transaction))
        })
        .await
    }

    async fn write<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&WriteTransaction) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let database = Arc::clone(&self.database);
        run_blocking(move || write_transaction(&database, operation)).await
    }
}

fn initialize(transaction: &WriteTransaction) -> Result<(), Error> {
    storage(transaction.list_tables())
        .and_then(|mut tables| {
            if let Some(first) = tables.next() {
                return if std::iter::once(first)
                    .chain(tables)
                    .any(|table| table.name() == CATALOG.name())
                {
                    Ok(())
                } else {
                    Err(Error::UnsupportedFormat)
                };
            }
            storage(transaction.list_multimap_tables()).and_then(|mut tables| {
                if tables.next().is_some() {
                    return Err(Error::UnsupportedFormat);
                }
                Ok(())
            })
        })
        .and_then(|()| {
            storage(transaction.open_table(FORMAT_MARKER))
                .and_then(|_| storage(transaction.open_table(CATALOG)).map(|_| ()))
        })
}

fn find_table(
    catalog: &impl ReadableTable<&'static str, &'static str>,
    name: &str,
) -> Result<Table, Error> {
    storage(catalog.get(name))
        .and_then(|entry| entry.ok_or(Error::NotFound))
        .and_then(|entry| serde_json::from_str(entry.value()).map_err(Error::from))
}

fn items_name(name: &str) -> String {
    format!("items:{name}")
}

fn items_table(name: &str) -> TableDefinition<'_, &'static [u8], &'static str> {
    TableDefinition::new(name)
}

fn storage<T>(result: Result<T, impl Into<redb::Error>>) -> Result<T, Error> {
    result.map_err(|error| Error::Storage(error.into()))
}

fn write_transaction<T>(
    database: &Database,
    operation: impl FnOnce(&WriteTransaction) -> Result<T, Error>,
) -> Result<T, Error> {
    // redb defaults to immediate durability for every write transaction.
    storage(database.begin_write()).and_then(|transaction| {
        operation(&transaction).and_then(|result| storage(transaction.commit()).map(|()| result))
    })
}

async fn run_blocking<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    spawn_blocking(operation)
        .await
        .map_err(Error::from)
        .and_then(std::convert::identity)
}
