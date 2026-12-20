//! Object uids: 22 random characters from `[A-Za-z0-9]`.

use rand::Rng;

const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
const UID_LEN: usize = 22;

pub fn new_uid() -> String {
    let mut rng = rand::rng();
    (0..UID_LEN)
        .map(|_| char::from(ALPHABET[rng.random_range(0..ALPHABET.len())]))
        .collect()
}

pub fn is_valid_uid(uid: &str) -> bool {
    uid.len() == UID_LEN && uid.bytes().all(|b| b.is_ascii_alphanumeric())
}

#[cfg(test)]
#[path = "ids_tests.rs"]
mod tests;
