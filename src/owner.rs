use argon2::{Argon2, PasswordHasher, PasswordVerifier};

pub fn hash_password(password: &str) -> Result<String, String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|error| format!("cannot hash the owner password: {error}"))
}

pub fn verify_password(password: &str, phc: &str) -> bool {
    Argon2::default()
        .verify_password(password.as_bytes(), phc)
        .is_ok()
}

pub fn check_new_password(password: &str) -> Result<(), String> {
    let length = password.chars().count();
    if !(12..=1024).contains(&length) {
        return Err("owner password must be 12 to 1024 characters".to_string());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn password() -> &'static str {
        "correct horse battery"
    }

    #[test]
    fn hash_then_verify() {
        let hash = hash_password(password()).unwrap();

        assert!(verify_password(password(), &hash));
        assert!(!verify_password("wrong password!!", &hash));
    }

    #[test]
    fn hashes_are_salted() {
        let first = hash_password(password()).unwrap();
        let second = hash_password(password()).unwrap();

        assert_ne!(first, second);
        assert!(verify_password(password(), &first));
        assert!(verify_password(password(), &second));
    }

    #[test]
    fn garbage_hash_never_verifies() {
        assert!(!verify_password(password(), "not a phc string"));
        assert!(!verify_password(password(), ""));
    }

    #[test]
    fn hash_is_argon2id_phc() {
        assert!(hash_password(password()).unwrap().starts_with("$argon2id$"));
    }

    #[test]
    fn check_new_password_bounds() {
        assert!(check_new_password(&"a".repeat(11)).is_err());
        assert!(check_new_password(&"a".repeat(12)).is_ok());
        assert!(check_new_password(&"a".repeat(1024)).is_ok());
        assert!(check_new_password(&"a".repeat(1025)).is_err());
    }
}
