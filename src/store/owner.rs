use rusqlite::{Connection, OptionalExtension, params};

use super::{Store, StoreError};
use crate::model;

impl Store {
    pub fn set_owner_password_hash(&mut self, phc: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO owner (id, password_hash, updated_at) VALUES (1, ?1, ?2)
             ON CONFLICT (id) DO UPDATE SET
                password_hash = excluded.password_hash,
                updated_at = excluded.updated_at",
            params![phc, model::now().to_string()],
        )?;

        Ok(())
    }

    pub fn owner_password_hash(&self) -> Result<Option<String>, StoreError> {
        owner_password_hash(&self.conn)
    }
}

pub fn owner_password_hash(conn: &Connection) -> Result<Option<String>, StoreError> {
    Ok(conn
        .query_row("SELECT password_hash FROM owner WHERE id = 1", [], |row| {
            row.get(0)
        })
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_password_hash_starts_unset() {
        let store = Store::open_in_memory().unwrap();

        assert_eq!(store.owner_password_hash().unwrap(), None);
    }

    #[test]
    fn set_replaces_previous_hash() {
        let mut store = Store::open_in_memory().unwrap();

        store.set_owner_password_hash("$argon2id$first").unwrap();
        assert_eq!(
            store.owner_password_hash().unwrap().as_deref(),
            Some("$argon2id$first")
        );

        store.set_owner_password_hash("$argon2id$second").unwrap();
        assert_eq!(
            store.owner_password_hash().unwrap().as_deref(),
            Some("$argon2id$second")
        );

        let rows: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM owner", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1);
    }
}
