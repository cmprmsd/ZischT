use futures::StreamExt;

use super::*;

fn config() -> Config {
    Config::from_toml(
        "default_model = \"s/m\"\n\
         [[providers]]\nname = \"s\"\nkind = \"scripted\"\n[[providers.models]]\nid = \"m\"\n\
         [[providers]]\nname = \"o\"\nbase_url = \"http://127.0.0.1:1/v1\"\n[[providers.models]]\nid = \"x\"\n",
    )
    .unwrap()
}

fn request() -> ChatRequest {
    ChatRequest {
        model: "m".into(),
        messages: vec![ChatMessage {
            role: Role::User,
            content: "hi".into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            images: Vec::new(),
        }],
        tools: Vec::new(),
        max_tokens: None,
        continuity: Default::default(),
    }
}

async fn first_event(provider: Arc<dyn Provider>) -> Result<ProviderEvent, ProviderError> {
    let mut stream = provider.stream(request()).await?;
    stream.next().await.expect("at least one event")
}

#[tokio::test]
async fn scripted_providers_are_built_from_config() {
    let providers = Providers::from_config(&config());
    assert_eq!(
        first_event(providers.get("s")).await,
        Ok(ProviderEvent::TextDelta("Scripted ".into()))
    );
}

#[tokio::test]
async fn unknown_providers_fail_in_band() {
    let providers = Providers::from_config(&config());
    assert!(matches!(
        first_event(providers.get("nope")).await,
        Err(ProviderError::Server(_))
    ));
}

struct Fixed;

#[async_trait]
impl Provider for Fixed {
    async fn stream(&self, _request: ChatRequest) -> Result<ProviderStream, ProviderError> {
        Ok(futures::stream::iter(vec![Ok(ProviderEvent::TextDelta("fixed".into()))]).boxed())
    }
}

#[tokio::test]
async fn an_inserted_provider_replaces_the_configured_one() {
    let mut providers = Providers::from_config(&config());
    providers.insert("s", Arc::new(Fixed));
    assert_eq!(
        first_event(providers.get("s")).await,
        Ok(ProviderEvent::TextDelta("fixed".into()))
    );
}

#[tokio::test]
async fn openai_providers_are_built_from_config() {
    // Nothing listens on port 1, so the request fails at the connection.
    let providers = Providers::from_config(&config());
    assert!(matches!(
        first_event(providers.get("o")).await,
        Err(ProviderError::Unavailable(_))
    ));
}
