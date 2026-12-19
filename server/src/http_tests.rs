use super::*;
use std::time::{Duration, Instant};

fn collapsed(text: &str) -> String {
    let uri: Uri = text.parse().unwrap();
    collapse_slashes(&uri).to_string()
}

#[test]
fn repeated_slashes_collapse_and_the_query_is_kept() {
    assert_eq!(collapsed("//graphql/v2?op=X"), "/graphql/v2?op=X");
    assert_eq!(collapsed("/ai///multi-agent"), "/ai/multi-agent");
    assert_eq!(collapsed("/healthz"), "/healthz");
}

#[test]
fn log_fields_cannot_forge_lines() {
    let forged = log_field("Op\n2026-12-19T00:00:00Z  INFO agent_finished request=x reason=done");
    assert!(!forged.contains('\n'), "{forged}");
    assert!(forged.starts_with("Op\\n2026"), "{forged}");
    assert_eq!(log_field("a\r\tb\u{1b}[31m"), "a\\r\\tb\\u{1b}[31m");
    assert_eq!(log_field("GetUser"), "GetUser");
    assert_eq!(log_field("").as_str(), "");
}

#[test]
fn log_fields_are_cut_to_100_characters() {
    let long = "é".repeat(150);
    let shown = log_field(&long);
    assert!(shown.starts_with(&"é".repeat(100)), "{shown}");
    assert!(shown.chars().count() <= 101, "{shown}");
    assert_eq!(shown.chars().nth(100), Some('…'));
    // An escape is never cut in half.
    let escapes = "\n".repeat(80);
    let shown = log_field(&escapes);
    assert!(shown.trim_end_matches('…').ends_with("\\n"), "{shown}");
    assert!(shown.chars().count() <= 101, "{shown}");
}

#[test]
fn a_rejected_token_is_reported_at_most_once_a_minute() {
    let limiter = Throttle::new(Duration::from_secs(60));
    let start = Instant::now();
    assert!(limiter.due(start));
    assert!(!limiter.due(start + Duration::from_secs(1)));
    assert!(!limiter.due(start + Duration::from_secs(59)));
    assert!(limiter.due(start + Duration::from_secs(60)));
    assert!(!limiter.due(start + Duration::from_secs(61)));
    assert!(limiter.due(start + Duration::from_secs(125)));
}
