use super::*;
use std::collections::HashSet;

#[test]
fn uids_are_22_alphanumeric_characters() {
    let ids: HashSet<String> = (0..1000).map(|_| new_uid()).collect();
    assert_eq!(ids.len(), 1000);
    assert!(ids.iter().all(|id| is_valid_uid(id)));
    assert!(!is_valid_uid(&"a".repeat(21)));
    assert!(!is_valid_uid(&"a".repeat(23)));
    assert!(!is_valid_uid(&format!("{}-", "a".repeat(21))));
    assert!(!is_valid_uid("Client-1234567890123456"));
}
