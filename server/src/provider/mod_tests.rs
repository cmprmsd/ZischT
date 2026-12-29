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

/// Counts how often it was retired.
#[derive(Default)]
struct Retired(std::sync::atomic::AtomicUsize);

#[async_trait]
impl Provider for Retired {
    async fn stream(&self, _request: ChatRequest) -> Result<ProviderStream, ProviderError> {
        Err(ProviderError::Server("unused".into()))
    }

    fn retire(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[tokio::test]
async fn a_reload_keeps_providers_whose_settings_did_not_change() {
    let before = config();
    let providers = Providers::from_config(&before);
    let (scripted, openai) = (providers.get("s"), providers.get("o"));

    // The same file again: both stay the objects they were.
    let same = providers.reloaded(&before);
    assert!(Arc::ptr_eq(&same.get("s"), &scripted));
    assert!(Arc::ptr_eq(&same.get("o"), &openai));

    // Another address for "o": only that one is built anew.
    let changed = Config::from_toml(
        "default_model = \"s/m\"\n\
         [[providers]]\nname = \"s\"\nkind = \"scripted\"\n[[providers.models]]\nid = \"m\"\n\
         [[providers]]\nname = \"o\"\nbase_url = \"http://127.0.0.1:2/v1\"\n[[providers.models]]\nid = \"x\"\n",
    )
    .unwrap();
    let reloaded = providers.reloaded(&changed);
    assert!(Arc::ptr_eq(&reloaded.get("s"), &scripted));
    assert!(!Arc::ptr_eq(&reloaded.get("o"), &openai));
}

#[tokio::test]
async fn a_reload_retires_what_is_no_longer_part_of_the_configuration() {
    let mut providers = Providers::from_config(&config());
    let replaced = Arc::new(Retired::default());
    providers.insert("o", Arc::clone(&replaced) as Arc<dyn Provider>);
    let removed = Arc::new(Retired::default());
    providers.insert("gone", Arc::clone(&removed) as Arc<dyn Provider>);

    let reloaded = providers.reloaded(&config());
    let count = |retired: &Retired| retired.0.load(std::sync::atomic::Ordering::SeqCst);
    // "o" was set by hand, so its settings are unknown: built from the file.
    assert_eq!(count(&replaced), 1);
    assert_eq!(count(&removed), 1);
    assert!(matches!(
        first_event(reloaded.get("gone")).await,
        Err(ProviderError::Server(message)) if message.contains("no provider named")
    ));
}

#[tokio::test]
async fn a_server_without_providers_says_how_to_add_one() {
    let config = Config::unconfigured();
    assert!(!config.is_configured());
    let providers = Providers::from_config(&config);
    let (provider, model) = config.resolve_model("auto");
    assert_eq!(model.display_name.as_deref(), Some("No model configured"));
    match first_event(providers.get(&provider.name)).await {
        Err(ProviderError::Server(message)) => {
            assert!(message.contains("Settings > Models"), "{message}");
        }
        other => panic!("unexpected: {other:?}"),
    }
}
