//! Neutral answers for the terminal's two suggestion endpoints.

use axum::Json;
use serde_json::{json, Value};

/// `POST /ai/generate_input_suggestions`: no command or query suggestions.
pub async fn generate_input_suggestions() -> Json<Value> {
    Json(json!({"commands": [], "ai_queries": [], "most_likely_action": ""}))
}

/// `POST /ai/generate_am_query_suggestions`: no suggested prompt.
pub async fn generate_am_query_suggestions() -> Json<Value> {
    Json(json!({"id": "", "suggestion": null}))
}
