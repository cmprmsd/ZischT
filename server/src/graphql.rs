//! Canned GraphQL answers. The terminal sends one named operation per request;
//! the server answers the ones it can do harmlessly and leaves the rest to a 404.

use serde_json::{json, Value};

use crate::config::Config;
use crate::cost::ModelPrices;

const MODEL_CATEGORIES: [&str; 5] = [
    "agentMode",
    "planning",
    "coding",
    "cliAgent",
    "computerUseAgent",
];

/// The response body for `operation`, or `None` when the server does not answer it.
///
/// Drive operations, `GetWorkspacesMetadataForUser` among them, are answered by
/// `drive::ops` before this is asked.
pub fn graphql_answer(config: &Config, operation: &str) -> Option<Value> {
    match operation {
        "GetConversationUsage" => Some(user_output(json!({"conversationUsage": []}))),
        "GetRequestLimitInfo" => Some(request_limit_info()),
        "GetAvailableHarnesses" => Some(user_output(json!({"availableHarnesses": {"harnesses": [
            {"harness": "OZ", "displayName": "ZischT", "enabled": true, "availableModels": []}]}}))),
        "UserGithubInfo" => Some(json!({"data": {"userGithubInfo": {
            "__typename": "GithubConnectedOutput", "username": null,
            "installedRepos": [], "appInstallLink": ""}}})),
        "GetReferralInfo" => Some(user_output(json!({"referrals": {
            "referralCode": "", "numberClaimed": 0, "isReferred": false}}))),
        "GetFeatureModelChoices" => Some(model_choices(config)),
        // Available, with no Warp credit source: requests go to the configured
        // providers, like the "BYO API key" case that has none. `available: true`
        // hides the out-of-credits prompt alert and the buy-credits banner.
        "GetAICreditAvailability" => Some(user_output(json!({"aiCreditAvailability": {
            "available": true, "denialReason": "NONE", "creditSource": null}}))),
        _ => None,
    }
}

fn user_output(user: Value) -> Value {
    json!({"data": {"user": {"__typename": "UserOutput", "user": user}}})
}

// `isUnlimited: true` is read as "remaining == requestLimit", so the limit must be large.
fn request_limit_info() -> Value {
    user_output(json!({
        "workspaces": [],
        "requestLimitInfo": {
            "isUnlimited": true, "nextRefreshTime": "2099-01-01T00:00:00Z", "requestLimit": 1000000,
            "requestsUsedSinceLastRefresh": 0, "includedUsageCents": null,
            "usageCentsUsedSinceLastRefresh": null, "requestLimitRefreshDuration": "MONTHLY",
            "isUnlimitedVoice": true, "voiceRequestLimit": 1000000, "voiceRequestsUsedSinceLastRefresh": 0,
            "isUnlimitedCodebaseIndices": true, "maxCodebaseIndices": 1000, "maxFilesPerRepo": 100000,
            "embeddingGenerationBatchSize": 100},
        "bonusGrants": []}))
}

/// The bars of the picker's "Model Specs" panel: the cost relative to the
/// dearest configured model. The terminal shows no bars for the zeros, which
/// stand for "not rated".
fn cost_spec(prices: &ModelPrices, dearest: f64) -> Value {
    let cost = if dearest > 0.0 {
        prices.blended() / dearest
    } else {
        0.0
    };
    json!({"cost": cost, "quality": 0.0, "speed": 0.0})
}

fn model_choices(config: &Config) -> Value {
    let dearest = config
        .providers
        .iter()
        .flat_map(|provider| &provider.models)
        .filter_map(|model| model.prices.as_ref())
        .map(ModelPrices::blended)
        .fold(0.0, f64::max);
    let choices: Vec<Value> = config
        .providers
        .iter()
        .flat_map(|provider| {
            provider.models.iter().map(move |model| {
                let name = model.display_name.as_deref().unwrap_or(&model.id);
                json!({
                    "displayName": name,
                    "baseModelName": name,
                    "id": format!("{}/{}", provider.name, model.id),
                    "reasoningLevel": null,
                    "usageMetadata": {"creditMultiplier": null, "requestMultiplier": 1},
                    "description": model.prices.as_ref().map(ModelPrices::describe),
                    "disableReason": null,
                    "visionSupported": model.vision,
                    "spec": model.prices.as_ref().map(|prices| cost_spec(prices, dearest)),
                    "provider": "UNKNOWN",
                    "hostConfigs": [],
                    "pricing": {"discountPercentage": null},
                    "contextWindow": {"isConfigurable": false, "min": 0, "max": 0,
                                      "default": model.context_window},
                })
            })
        })
        .collect();
    let category = json!({
        "defaultId": config.default_model,
        "choices": choices,
        "preferredCodexModelId": null,
    });
    let feature_model_choice: serde_json::Map<String, Value> = MODEL_CATEGORIES
        .iter()
        .map(|name| (name.to_string(), category.clone()))
        .collect();
    user_output(json!({"workspaces": [{"featureModelChoice": feature_model_choice}]}))
}

#[cfg(test)]
#[path = "graphql_tests.rs"]
mod tests;
