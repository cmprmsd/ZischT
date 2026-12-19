use super::*;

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
