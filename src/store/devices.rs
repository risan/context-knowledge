use rusqlite::{OptionalExtension, params};

use crate::ids;
use crate::model;
use crate::store::{Store, StoreError};

fn validate_device_name(name: &str) -> Result<(), StoreError> {
    let length = name.chars().count();
    if length == 0 || length > 64 {
        return Err(StoreError::Invalid(
            "device name must be 1 to 64 characters".to_string(),
        ));
    }
    if !name
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'))
    {
        return Err(StoreError::Invalid(
            "device name may only contain letters, digits, '.', '_' and '-'".to_string(),
        ));
    }

    Ok(())
}

impl Store {
    pub fn add_device(&mut self, name: &str) -> Result<String, StoreError> {
        validate_device_name(name)?;

        let exists: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM devices WHERE name = ?1 AND revoked_at IS NULL)",
            [name],
            |row| row.get(0),
        )?;
        if exists {
            return Err(StoreError::Invalid(format!("device {name} already exists")));
        }

        let token = ids::new_token();
        self.conn.execute(
            "INSERT INTO devices (name, token_hash, created_at) VALUES (?1, ?2, ?3)",
            params![name, ids::token_hash(&token), model::now().to_string()],
        )?;

        Ok(token)
    }

    pub fn revoke_device(&mut self, name: &str) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "UPDATE devices SET revoked_at = ?2 WHERE name = ?1 AND revoked_at IS NULL",
            params![name, model::now().to_string()],
        )?;

        Ok(changed > 0)
    }

    pub fn device_for_token(&self, token: &str) -> Result<Option<String>, StoreError> {
        let name = self
            .conn
            .query_row(
                "SELECT name FROM devices WHERE token_hash = ?1 AND revoked_at IS NULL",
                [ids::token_hash(token)],
                |row| row.get(0),
            )
            .optional()?;

        Ok(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn add_device_returns_token_that_resolves_to_name() {
        let mut store = Store::open_in_memory().unwrap();

        let token = store.add_device("laptop").unwrap();

        assert!(token.starts_with("ck_"));
        assert_eq!(
            store.device_for_token(&token).unwrap().as_deref(),
            Some("laptop")
        );
    }

    #[test]
    fn duplicate_active_name_is_invalid() {
        let mut store = Store::open_in_memory().unwrap();
        store.add_device("laptop").unwrap();

        let error = store.add_device("laptop").unwrap_err();

        assert!(matches!(error, StoreError::Invalid(_)), "{error:?}");
        assert!(error.to_string().contains("already exists"));
    }

    #[test]
    fn revoked_token_resolves_to_none() {
        let mut store = Store::open_in_memory().unwrap();
        let token = store.add_device("laptop").unwrap();

        assert!(store.revoke_device("laptop").unwrap());

        assert_eq!(store.device_for_token(&token).unwrap(), None);
    }

    #[test]
    fn name_can_be_added_again_after_revoke() {
        let mut store = Store::open_in_memory().unwrap();
        let old = store.add_device("laptop").unwrap();
        store.revoke_device("laptop").unwrap();

        let new = store.add_device("laptop").unwrap();

        assert_ne!(old, new);
        assert_eq!(
            store.device_for_token(&new).unwrap().as_deref(),
            Some("laptop")
        );
        assert_eq!(store.device_for_token(&old).unwrap(), None);
    }

    #[test]
    fn unknown_token_resolves_to_none() {
        let store = Store::open_in_memory().unwrap();

        assert_eq!(store.device_for_token("ck_unknown").unwrap(), None);
    }

    #[test]
    fn revoke_unknown_name_returns_false() {
        let mut store = Store::open_in_memory().unwrap();

        assert!(!store.revoke_device("ghost").unwrap());
    }

    #[test]
    fn only_the_hash_is_stored() {
        let mut store = Store::open_in_memory().unwrap();
        let token = store.add_device("laptop").unwrap();

        let mut statement = store
            .conn
            .prepare("SELECT token_hash FROM devices")
            .unwrap();
        let hashes: Vec<String> = statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|row| row.unwrap())
            .collect();

        assert!(hashes.iter().all(|hash| hash != &token));
        assert_eq!(hashes, vec![crate::ids::token_hash(&token)]);
    }

    #[test]
    fn device_name_is_validated() {
        let mut store = Store::open_in_memory().unwrap();

        assert!(store.add_device("").is_err());
        assert!(store.add_device("a b").is_err());
        assert!(store.add_device(&"a".repeat(65)).is_err());
        assert!(store.add_device("ok.name-1_2").is_ok());
    }
}
