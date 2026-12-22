use super::*;
use serde_json::json;

const CONFIG: &str = r#"
default_model = "melious/glm-5.3"
[[providers]]
name = "melious"
base_url = "https://api.melious.ai/v1"
[[providers.models]]
id = "glm-5.3"
display_name = "GLM 5.3"
context_window = 200000
vision = true
[[providers]]
name = "local"
kind = "scripted"
[[providers.models]]
id = "qwen"
"#;

fn config() -> Config {
    Config::from_toml(CONFIG).unwrap()
}

fn answer(op: &str) -> serde_json::Value {
    graphql_answer(&config(), op).unwrap_or_else(|| panic!("no answer for {op}"))
}

#[test]
fn conversation_usage_is_empty() {
    assert_eq!(
        answer("GetConversationUsage"),
        json!({"data":{"user":{"__typename":"UserOutput","user":{"conversationUsage":[]}}}})
    );
}

#[test]
fn request_limit_info_is_unlimited_with_a_large_limit() {
    let value = answer("GetRequestLimitInfo");
    let info = &value["data"]["user"]["user"]["requestLimitInfo"];
    assert_eq!(info["isUnlimited"], json!(true));
    assert_eq!(info["requestLimit"], json!(1000000));
    assert_eq!(info["requestLimitRefreshDuration"], json!("MONTHLY"));
    assert_eq!(
        value,
        json!({"data":{"user":{"__typename":"UserOutput","user":{
          "workspaces":[],
          "requestLimitInfo":{"isUnlimited":true,"nextRefreshTime":"2099-01-01T00:00:00Z","requestLimit":1000000,
            "requestsUsedSinceLastRefresh":0,"includedUsageCents":null,"usageCentsUsedSinceLastRefresh":null,
            "requestLimitRefreshDuration":"MONTHLY","isUnlimitedVoice":true,"voiceRequestLimit":1000000,
            "voiceRequestsUsedSinceLastRefresh":0,"isUnlimitedCodebaseIndices":true,"maxCodebaseIndices":1000,
            "maxFilesPerRepo":100000,"embeddingGenerationBatchSize":100},
          "bonusGrants":[]}}}})
    );
}

#[test]
fn available_harnesses_mirror_the_default() {
    assert_eq!(
        answer("GetAvailableHarnesses"),
        json!({"data":{"user":{"__typename":"UserOutput","user":{"availableHarnesses":{"harnesses":[
            {"harness":"OZ","displayName":"ZischT","enabled":true,"availableModels":[]}]}}}}})
    );
}

#[test]
fn github_info_uses_its_own_root_field() {
    assert_eq!(
        answer("UserGithubInfo"),
        json!({"data":{"userGithubInfo":{"__typename":"GithubConnectedOutput","username":null,
            "installedRepos":[],"appInstallLink":""}}})
    );
}

#[test]
fn referral_info_has_no_claims() {
    assert_eq!(
        answer("GetReferralInfo"),
        json!({"data":{"user":{"__typename":"UserOutput","user":{
            "referrals":{"referralCode":"","numberClaimed":0,"isReferred":false}}}}})
    );
}

#[test]
fn model_choices_list_every_configured_model() {
    let value = answer("GetFeatureModelChoices");
    let user = &value["data"]["user"];
    assert_eq!(user["__typename"], json!("UserOutput"));
    let workspaces = user["user"]["workspaces"].as_array().unwrap();
    assert_eq!(workspaces.len(), 1);
    let choice = &workspaces[0]["featureModelChoice"];
    let model = |id: &str, name: &str, vision: bool, window: u32| {
        json!({"displayName":name,"baseModelName":name,"id":id,"reasoningLevel":null,
          "usageMetadata":{"creditMultiplier":null,"requestMultiplier":1},
          "description":null,"disableReason":null,"visionSupported":vision,"spec":null,
          "provider":"UNKNOWN","hostConfigs":[],"pricing":{"discountPercentage":null},
          "contextWindow":{"isConfigurable":false,"min":0,"max":0,"default":window}})
    };
    let expected = json!({
        "defaultId":"melious/glm-5.3",
        "choices":[
            model("melious/glm-5.3", "GLM 5.3", true, 200000),
            model("local/qwen", "qwen", false, 128000)],
        "preferredCodexModelId":null});
    for category in [
        "agentMode",
        "planning",
        "coding",
        "cliAgent",
        "computerUseAgent",
    ] {
        assert_eq!(choice[category], expected, "{category}");
    }
    assert_eq!(choice.as_object().unwrap().len(), 5);
}

#[test]
fn drive_and_workspace_polls_are_left_to_the_drive_module() {
    let config = config();
    assert!(graphql_answer(&config, "GetUpdatedCloudObjects").is_none());
    assert!(graphql_answer(&config, "GetWorkspacesMetadataForUser").is_none());
}

#[test]
fn ai_credit_availability_is_available_without_a_warp_credit_source() {
    assert_eq!(
        answer("GetAICreditAvailability"),
        json!({"data":{"user":{"__typename":"UserOutput","user":{
          "aiCreditAvailability":{"available":true,"denialReason":"NONE","creditSource":null}}}}})
    );
}

#[test]
fn the_model_picker_gets_prices_and_a_cost_relative_to_the_dearest_model() {
    let config = Config::from_toml(
        r#"
default_model = "a/dear"
[[providers]]
name = "a"
kind = "scripted"
[[providers.models]]
id = "dear"
price = { input = 2.0, output = 10.0 }
[[providers.models]]
id = "unknown"
[[providers]]
name = "b"
kind = "scripted"
price_usd_rate = 1.07
[[providers.models]]
id = "cheap"
price = { input = 1.0, output = 3.0 }
"#,
    )
    .unwrap();
    let answer = graphql_answer(&config, "GetFeatureModelChoices").unwrap();
    let choices = &answer["data"]["user"]["user"]["workspaces"][0]["featureModelChoice"]
        ["agentMode"]["choices"];
    assert_eq!(
        choices[0]["description"],
        json!("$2.00 in / $10.00 out per 1M tokens")
    );
    // Quality and speed are not rated.
    assert_eq!(
        choices[0]["spec"],
        json!({"cost": 1.0, "quality": 0.0, "speed": 0.0})
    );
    assert_eq!(
        (&choices[1]["description"], &choices[1]["spec"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(
        choices[2]["description"],
        json!("~$1.07 in / ~$3.21 out per 1M tokens")
    );
    // (0.75 * 1.07 + 0.25 * 3.21) / (0.75 * 2 + 0.25 * 10)
    let cost = choices[2]["spec"]["cost"].as_f64().unwrap();
    assert!((cost - 1.605 / 4.0).abs() < 1e-9, "{cost}");
}
