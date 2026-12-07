const ALPHABET: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";

fn random_string(len: usize) -> String {
    let mut bytes = vec![0u8; len];
    getrandom::fill(&mut bytes).expect("the operating system supplies random bytes");
    bytes
        .iter()
        .map(|byte| ALPHABET[usize::from(byte & 31)] as char)
        .collect()
}

pub fn new_id() -> String {
    random_string(10)
}

pub fn new_lease() -> String {
    random_string(26)
}

pub fn is_valid_id(id: &str) -> bool {
    id.len() == 10 && id.bytes().all(|byte| ALPHABET.contains(&byte))
}

pub fn new_token() -> String {
    format!("ck_{}", random_string(52))
}

pub fn token_hash(token: &str) -> String {
    use sha2::{Digest, Sha256};

    let digest = Sha256::digest(token.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALPHABET: &str = "0123456789abcdefghjkmnpqrstvwxyz";

    #[test]
    fn new_id_is_10_chars_of_the_alphabet() {
        for _ in 0..100 {
            let id = new_id();

            assert_eq!(id.len(), 10);
            assert!(id.chars().all(|c| ALPHABET.contains(c)), "bad id {id}");
        }
    }

    #[test]
    fn new_lease_is_26_chars_of_the_alphabet() {
        for _ in 0..100 {
            let lease = new_lease();

            assert_eq!(lease.len(), 26);
            assert!(
                lease.chars().all(|c| ALPHABET.contains(c)),
                "bad lease {lease}"
            );
        }
    }

    #[test]
    fn new_ids_differ() {
        let mut seen = std::collections::HashSet::new();

        for _ in 0..1000 {
            assert!(seen.insert(new_id()), "duplicate id");
        }
    }

    #[test]
    fn is_valid_id_accepts_ids_and_rejects_others() {
        assert!(is_valid_id("0123456789"));
        assert!(is_valid_id("abcdefghjk"));
        assert!(!is_valid_id(""));
        assert!(!is_valid_id("012345678"));
        assert!(!is_valid_id("0123456789a"));
        assert!(!is_valid_id("012345678A"));
        assert!(!is_valid_id("012345678i"));
        assert!(!is_valid_id("../x"));
    }

    #[test]
    fn new_token_has_prefix_and_length() {
        let token = new_token();

        assert!(token.starts_with("ck_"));
        assert_eq!(token.len(), 3 + 52);
        assert!(token[3..].chars().all(|c| ALPHABET.contains(c)));
    }

    #[test]
    fn token_hash_is_sha256_hex() {
        assert_eq!(
            token_hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
