//! Claude Code as a provider: model calls run through the official `claude`
//! command-line client (headless, streaming JSON) with its own tools off
//! and the request's tools offered through the MCP bridge.
//!
//! Live sessions (`session_idle_secs` > 0, requests with tools): the
//! process of a conversation is kept between calls. A call that ends with
//! tool calls leaves the process waiting on its held `tools/call`s; the
//! next request, if it is exactly that conversation plus their results
//! (`session::match_request`), hands each result to the bridge as the
//! answer of its call, and the model goes on in the same process. After a
//! final answer the process waits for the next user message on its open
//! stdin. Between calls a drain task owns the process (`live`). Anything
//! else is a miss: a fresh process gets the conversation replayed as a
//! transcript and becomes the session. Without sessions (stage 1) every
//! call starts a fresh process, ended once the model has asked for tools
//! or answered.
//!
//! What `claude` gets: the argv of [`argv`] (never conversation text, a
//! prompt or a secret), the environment of [`child_env`] (an allowlist),
//! the provider's fixed empty working directory (so the client's
//! per-directory state does not grow per call), the system text and the
//! mcp-config in a private per-process directory, and the conversation as
//! stream-json user messages on stdin. It runs in its own process group.
//!
//! Ending (one routine, [`end_process`]): SIGTERM to the group, and SIGKILL
//! a second later if the leader is still there; without a session, after
//! a final answer it first gets a second to exit by itself. The terminal's
//! stream ends first; the reaping goes on in the owning task, which keeps
//! the process slot, the bridge session and the private directory until
//! the process is gone.

pub mod bridge;
mod live;
pub mod render;
pub mod session;
pub mod stream;

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::StreamExt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;

use self::bridge::{Bridge, Session};
use self::stream::{Limits, Parser, Step};
use super::{ChatRequest, Provider, ProviderError, ProviderEvent, ProviderStream};
use crate::config::{locate_command, ProviderConfig, CLAUDE_FIXED_ENV, CLAUDE_TOKEN_ENV};
use crate::http::log_field;

/// Variables of the server's environment `claude` gets when they are set,
/// beside the names in `env` and [`CLAUDE_FIXED_ENV`].
pub const ENV_ALLOWLIST: [&str; 12] = [
    "HOME",
    "PATH",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "TMPDIR",
];
/// The file holding the request's system text.
pub const SYSTEM_FILE: &str = "system.md";
/// The file holding the bridge's address and secret.
pub const MCP_CONFIG_FILE: &str = "mcp.json";
/// What a per-call directory's name starts with: then the server's pid
/// and 32 hex digits.
const CALL_DIR_PREFIX: &str = "zischt-claude-";
/// What a provider's working directory's name starts with.
const WORK_DIR_PREFIX: &str = "zischt-claude-cwd-";
/// After the bridge got a `tools/call`: how long the stream may stay
/// silent before the call ends with the tool calls completed so far.
const BRIDGE_GRACE: Duration = Duration::from_secs(2);
/// After claude exited: how long its output is still read.
const EXIT_DRAIN: Duration = Duration::from_millis(500);
/// After a final answer: how long claude gets to exit by itself.
const NATURAL_EXIT: Duration = Duration::from_secs(1);
/// After SIGTERM: how long before SIGKILL.
const TERM_GRACE: Duration = Duration::from_secs(1);
/// How long a killed process gets to be reaped.
const REAP_WAIT: Duration = Duration::from_secs(2);

/// Where a call reads the server's environment from.
pub type EnvSource = Arc<dyn Fn(&str) -> Option<OsString> + Send + Sync>;

/// One configured `claude-code` provider.
pub struct ClaudeCodeProvider {
    name: String,
    command: String,
    env: Vec<String>,
    config_dir: Option<PathBuf>,
    /// The configured `oauth_token`; never logged.
    oauth_token: Option<String>,
    idle_timeout: Duration,
    /// Model ids with `vision`.
    vision: HashSet<String>,
    max_processes: usize,
    slots: Arc<Semaphore>,
    bridge: Arc<Bridge>,
    limits: Limits,
    env_source: EnvSource,
    /// How long a live session may wait; zero: none (stage 1).
    session_idle: Duration,
    kept: Arc<live::Kept>,
}

impl std::fmt::Debug for ClaudeCodeProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeCodeProvider")
            .field("name", &self.name)
            .field("command", &self.command)
            .field("env", &self.env)
            .field("config_dir", &self.config_dir)
            .field("idle_timeout", &self.idle_timeout)
            .field("max_processes", &self.max_processes)
            .field("session_idle", &self.session_idle)
            .finish_non_exhaustive()
    }
}

impl ClaudeCodeProvider {
    pub fn new(config: &ProviderConfig, bridge: Arc<Bridge>) -> ClaudeCodeProvider {
        ClaudeCodeProvider {
            name: config.name.clone(),
            command: config.command.clone(),
            env: config.env.clone(),
            config_dir: config.config_dir.clone(),
            oauth_token: config.oauth_token.clone(),
            idle_timeout: config.idle_timeout,
            vision: config
                .models
                .iter()
                .filter(|m| m.vision)
                .map(|m| m.id.clone())
                .collect(),
            max_processes: config.max_processes,
            slots: Arc::new(Semaphore::new(config.max_processes)),
            bridge,
            limits: Limits::default(),
            env_source: Arc::new(|name: &str| std::env::var_os(name)),
            session_idle: config.session_idle,
            kept: Arc::new(live::Kept::new()),
        }
    }

    /// The same provider keeping live sessions for `idle` (zero: none).
    pub fn with_session_idle(mut self, idle: Duration) -> Self {
        self.session_idle = idle;
        self
    }

    /// Live sessions now (tests).
    pub fn live_sessions(&self) -> usize {
        self.kept.len()
    }

    /// The same provider with another limit on silence (tests).
    pub fn with_idle_timeout(mut self, idle_timeout: Duration) -> Self {
        self.idle_timeout = idle_timeout;
        self
    }

    /// The same provider with other bounds on a call's output.
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// The same provider reading another environment (tests).
    pub fn with_env_source(mut self, source: EnvSource) -> Self {
        self.env_source = source;
        self
    }
}

/// The arguments `claude` is started with. Nothing of the conversation,
/// no rule text and no secret: those are in the files and on stdin.
pub fn argv(model: &str, mcp_config: Option<&Path>, system_file: Option<&Path>) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-p",
        "--model",
        model,
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--tools",
        "",
        "--strict-mcp-config",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    if let Some(config) = mcp_config {
        args.push("--mcp-config".into());
        args.push(config.into());
        args.push("--allowedTools".into());
        args.push("mcp__zischt".into());
    }
    for arg in [
        "--setting-sources",
        "",
        "--disable-slash-commands",
        "--no-session-persistence",
    ] {
        args.push(arg.into());
    }
    if let Some(file) = system_file {
        args.push("--append-system-prompt-file".into());
        args.push(file.into());
    }
    args
}

/// The environment `claude` gets: of the server's (`lookup`), the
/// [`ENV_ALLOWLIST`] and the names in `names` that are set, then the fixed
/// [`CLAUDE_FIXED_ENV`], then `CLAUDE_CONFIG_DIR` for a `config_dir` and
/// [`CLAUDE_TOKEN_ENV`] for an `oauth_token`. Nothing else.
pub fn child_env(
    names: &[String],
    config_dir: Option<&Path>,
    oauth_token: Option<&str>,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> BTreeMap<String, OsString> {
    let mut env = BTreeMap::new();
    for name in ENV_ALLOWLIST
        .iter()
        .copied()
        .chain(names.iter().map(String::as_str))
    {
        if let Some(value) = lookup(name) {
            env.insert(name.to_owned(), value);
        }
    }
    for (name, value) in CLAUDE_FIXED_ENV {
        env.insert(name.to_owned(), OsString::from(value));
    }
    if let Some(dir) = config_dir {
        env.insert("CLAUDE_CONFIG_DIR".to_owned(), dir.as_os_str().to_owned());
    }
    if let Some(token) = oauth_token {
        env.insert(CLAUDE_TOKEN_ENV.to_owned(), OsString::from(token));
    }
    env
}

/// Where the private directories go: `$RUNTIME_DIRECTORY` (its first
/// entry), else `$XDG_RUNTIME_DIR`, else the system's temporary directory.
pub fn private_base(lookup: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    let set = |name: &str| lookup(name).filter(|value| !value.is_empty());
    if let Some(dirs) = set("RUNTIME_DIRECTORY") {
        let first = dirs
            .to_string_lossy()
            .split(':')
            .next()
            .unwrap_or("")
            .to_owned();
        if !first.is_empty() {
            return PathBuf::from(first);
        }
    }
    set("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            // The variable TMPDIR of the source, as std::env::temp_dir reads it.
            set("TMPDIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/tmp"))
        })
}

/// SHA-256 of `data` as 64 hex digits.
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, data);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// The effective user id of the server.
fn own_uid() -> u32 {
    // SAFETY: geteuid(2) has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

/// Creates `path` (mode 0700) if it is missing, else checks that it is a
/// directory of the server's user and not a link; leaves it at 0700.
fn private_dir(path: &Path) -> std::io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.uid() != own_uid() {
        return Err(std::io::Error::other(format!(
            "{} is not a directory of the server's user",
            path.display()
        )));
    }
    // The umask may only have taken bits away; make it exact.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

/// The provider's working directory under `base`: fixed per provider name
/// (`zischt-claude-cwd-<16 hex of the name's SHA-256>`), private, reused.
pub fn work_dir(base: &Path, provider: &str) -> std::io::Result<PathBuf> {
    let path = base.join(format!(
        "{WORK_DIR_PREFIX}{}",
        &sha256_hex(provider.as_bytes())[..16]
    ));
    private_dir(&path)?;
    Ok(path)
}

/// Creates `dir` and its missing parents with mode 0700 (the client's
/// `config_dir`); an existing directory is left as it is.
fn config_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// The pid in a per-call directory's name, when the name is one.
fn call_dir_pid(name: &str) -> Option<i32> {
    let rest = name.strip_prefix(CALL_DIR_PREFIX)?;
    let (pid, hex) = rest.split_once('-')?;
    let valid = !pid.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && hex.len() == 32
        && hex.bytes().all(|b| b.is_ascii_hexdigit());
    if valid {
        pid.parse().ok()
    } else {
        None
    }
}

/// Whether process `pid` exists.
fn process_exists(pid: i32) -> bool {
    // SAFETY: kill(2) with signal 0 only checks; no memory is involved.
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Removes the per-call directories under `base` that a server left behind:
/// directories (never links) of the server's user, last changed before
/// `started` (this server's start), whose name carries the pid of a process
/// that no longer exists. A provider's working directory
/// (`zischt-claude-cwd-…`) never matches. Returns how many were removed.
pub fn sweep_stale(base: &Path, started: std::time::SystemTime) -> usize {
    let Ok(entries) = std::fs::read_dir(base) else {
        return 0;
    };
    let own = std::process::id() as i32;
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(call_dir_pid) else {
            continue;
        };
        if pid == own || process_exists(pid) {
            continue;
        }
        let path = entry.path();
        // symlink_metadata: a link is not followed, and not removed.
        let ours = std::fs::symlink_metadata(&path).is_ok_and(|meta| {
            meta.is_dir()
                && meta.uid() == own_uid()
                && meta.modified().is_ok_and(|changed| changed < started)
        });
        if ours && std::fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// A call's private directory for its files (mode 0700); removed when dropped.
#[derive(Debug)]
pub struct CallDir {
    path: PathBuf,
}

impl CallDir {
    pub fn create(base: &Path) -> std::io::Result<CallDir> {
        let bytes: [u8; 16] = rand::random();
        let name: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let path = base.join(format!("{CALL_DIR_PREFIX}{}-{name}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        // The umask may only have taken bits away; make it exact.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
        Ok(CallDir { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes a new file `name` (mode 0600) holding `content`.
    pub fn write(&self, name: &str, content: &str) -> std::io::Result<PathBuf> {
        let path = self.path.join(name);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        file.write_all(content.as_bytes())?;
        Ok(path)
    }
}

impl Drop for CallDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A process group. Dropped while still armed (the call's task itself was
/// dropped: the runtime is shutting down) it is killed at once.
struct Group {
    pgid: Option<i32>,
}

impl Group {
    fn signal(&self, signal: i32) {
        if let Some(pgid) = self.pgid {
            // SAFETY: kill(2) with a negative pid signals the group; no memory is involved.
            unsafe {
                libc::kill(-pgid, signal);
            }
        }
    }

    /// SIGKILL to what is left of the group; disarms.
    fn kill(&mut self) {
        self.signal(libc::SIGKILL);
        self.pgid = None;
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// By itself.
    Exited,
    /// On SIGTERM (or by itself within the grace after it).
    Terminated,
    /// SIGKILL was needed.
    Killed,
}

impl Ending {
    fn word(self) -> &'static str {
        match self {
            Ending::Exited => "exited",
            Ending::Terminated => "terminated",
            Ending::Killed => "killed",
        }
    }
}

/// Ends `child`, the leader of `group`: up to `wait_first` for it to exit
/// by itself, then SIGTERM to the group, then after [`TERM_GRACE`] SIGKILL;
/// at the end whatever of the group outlived the leader is killed.
async fn end_process(child: &mut Child, group: &mut Group, wait_first: Duration) -> Ending {
    let exited = matches!(child.try_wait(), Ok(Some(_)))
        || (!wait_first.is_zero()
            && matches!(
                tokio::time::timeout(wait_first, child.wait()).await,
                Ok(Ok(_))
            ));
    let ending = if exited {
        Ending::Exited
    } else {
        group.signal(libc::SIGTERM);
        if matches!(
            tokio::time::timeout(TERM_GRACE, child.wait()).await,
            Ok(Ok(_))
        ) {
            Ending::Terminated
        } else {
            group.signal(libc::SIGKILL);
            let _ = tokio::time::timeout(REAP_WAIT, child.wait()).await;
            Ending::Killed
        }
    };
    group.kill();
    ending
}

/// Aborts a task when dropped.
struct AbortOnDrop<T>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The `claude_call` log line of one call, written once: when the call
/// ends, or, when the stream is dropped first, as `cancelled`.
struct Record {
    provider: String,
    model: String,
    tools: usize,
    started: Instant,
    tool_calls: usize,
    usage: Option<(u32, u32)>,
    /// Tokens read from and written to the prompt cache.
    cache: (Option<u64>, Option<u64>),
    /// The client's own figure for its process so far, in micro-dollars.
    client_cost: Option<u64>,
    /// `new`, `reused` or `off`.
    session: &'static str,
    /// Why no live session was continued.
    miss: Option<&'static str>,
    outcome: Option<&'static str>,
}

impl Record {
    fn finish(&mut self, outcome: &'static str) {
        self.outcome.get_or_insert(outcome);
    }
}

impl Drop for Record {
    fn drop(&mut self) {
        let (prompt, completion) = match self.usage {
            Some((prompt, completion)) => (prompt.to_string(), completion.to_string()),
            None => ("-".to_owned(), "-".to_owned()),
        };
        let count = |n: Option<u64>| n.map_or_else(|| "-".to_owned(), |n| n.to_string());
        let (cache_read, cache_creation) = (count(self.cache.0), count(self.cache.1));
        let client_cost = count(self.client_cost);
        tracing::info!(
            "claude_call provider={} model={} tools={} outcome={} duration_ms={} tool_calls={} \
             prompt_tokens={prompt} completion_tokens={completion} session={} miss={} \
             cache_read_tokens={cache_read} cache_creation_tokens={cache_creation} \
             client_cost_microusd={client_cost}",
            log_field(&self.provider),
            log_field(&self.model),
            self.tools,
            self.outcome.unwrap_or("cancelled"),
            self.started.elapsed().as_millis(),
            self.tool_calls,
            self.session,
            self.miss.unwrap_or("-"),
        );
    }
}

/// The kind of a failure, for the log: never its text.
fn error_kind(error: &ProviderError) -> &'static str {
    match error {
        ProviderError::InvalidApiKey => "invalid_api_key",
        ProviderError::Unavailable(_) => "unreachable",
        ProviderError::Status { .. } => "http_status",
        ProviderError::ContextWindowExceeded => "context_window",
        ProviderError::Other(_) => "provider_error",
        ProviderError::Server(_) => "server_error",
    }
}

type Item = Result<ProviderEvent, ProviderError>;

#[async_trait]
impl Provider for ClaudeCodeProvider {
    /// The waiting sessions end: their conversations replay into the
    /// provider that replaces this one.
    fn retire(&self) {
        self.kept.end_all("replaced");
    }

    async fn stream(&self, request: ChatRequest) -> Result<ProviderStream, ProviderError> {
        let mut record = Record {
            provider: self.name.clone(),
            model: request.model.clone(),
            tools: request.tools.len(),
            started: Instant::now(),
            tool_calls: 0,
            usage: None,
            cache: (None, None),
            client_cost: None,
            session: "off",
            miss: None,
            outcome: None,
        };
        // Requests without tools (helpers, summaries) or without a
        // conversation never use a session.
        let facts = if self.session_idle.is_zero() || request.tools.is_empty() {
            None
        } else {
            session::RequestFacts::of(&request)
        };
        let live = facts.is_some();
        let mut keep = None;
        if let Some(facts) = &facts {
            match self.kept.find(facts) {
                live::Found::Reuse(reuse) => {
                    if let Some(proc) = reuse.take().await {
                        record.session = "reused";
                        let run = self.continued(proc, &reuse, facts, &request);
                        return Ok(self.spawn_drive(run, record, Some(reuse.key)));
                    }
                    // It ended in the meantime (and forgot its slot).
                    record.miss = Some(session::Miss::None.word());
                }
                live::Found::Miss(kind) => record.miss = Some(kind.word()),
            }
            record.session = "new";
            keep = Some(live::Slot::new(facts));
        }
        let Some(permit) = self.permit().await else {
            record.finish("busy");
            return Err(ProviderError::Unavailable(format!(
                "all {} claude processes of {} stayed busy for {} s",
                self.max_processes,
                self.name,
                self.idle_timeout.as_secs()
            )));
        };
        match self.start(&request, permit, live).await {
            Ok(run) => {
                let key = keep.map(|slot| self.kept.insert(slot));
                Ok(self.spawn_drive(run, record, key))
            }
            Err(error) => {
                record.finish(error_kind(&error));
                Err(error)
            }
        }
    }
}

impl ClaudeCodeProvider {
    fn server_error(&self, what: &str, error: std::io::Error) -> ProviderError {
        ProviderError::Server(format!("provider {:?}: {what}: {error}", self.name))
    }

    /// A process slot: free at once, or freed by ending the least recently
    /// used live session that no call owns, or waited for up to the idle
    /// timeout.
    async fn permit(&self) -> Option<OwnedSemaphorePermit> {
        let deadline = tokio::time::Instant::now() + self.idle_timeout;
        loop {
            if let Ok(permit) = Arc::clone(&self.slots).try_acquire_owned() {
                return Some(permit);
            }
            self.kept.evict_least_recent();
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return None;
            }
            let wait = (deadline - now).min(Duration::from_millis(250));
            if let Ok(Ok(permit)) =
                tokio::time::timeout(wait, Arc::clone(&self.slots).acquire_owned()).await
            {
                return Some(permit);
            }
        }
    }

    /// Starts the task that runs `run` and gives the terminal its stream.
    fn spawn_drive(&self, run: Run, record: Record, key: Option<u64>) -> ProviderStream {
        let (sender, receiver) = mpsc::channel::<Item>(64);
        let keep = key.map(|key| Keep {
            key,
            kept: Arc::clone(&self.kept),
            idle: self.session_idle,
        });
        // Not aborted with the stream: the task notices the dropped stream,
        // then ends the process the orderly way.
        tokio::spawn(run.drive(sender, record, keep));
        futures::stream::unfold(receiver, |mut receiver| async move {
            let item = receiver.recv().await?;
            Some((item, receiver))
        })
        .boxed()
    }

    /// A live session taken over for `request`: its results put where the
    /// bridge answers the client from, or its new user message written.
    fn continued(
        &self,
        mut proc: Proc,
        reuse: &live::Reuse,
        facts: &session::RequestFacts,
        request: &ChatRequest,
    ) -> Run {
        let rest = &facts.conversation[reuse.from..];
        let mut note = reuse.environment.as_deref().map(session::environment_note);
        match reuse.kind {
            session::Continue::ToolResults => {
                // The pending calls in the model's order: the first result
                // the client reads carries the note.
                for entry in proc.pending.iter_mut() {
                    let content = rest
                        .iter()
                        .find(|message| message.tool_call_id.as_deref() == Some(entry.id.as_str()))
                        .map(|message| message.content.clone())
                        .unwrap_or_default();
                    entry.result = Some(match note.take() {
                        Some(note) => content + &note,
                        None => content,
                    });
                }
                proc.flush();
            }
            session::Continue::UserTurn => {
                let mut message = (*rest[rest.len() - 1]).clone();
                if let Some(note) = note.take() {
                    message.content.push_str(&note);
                }
                let line =
                    render::user_line(&[message], self.vision.contains(&request.model)) + "\n";
                if let Some(input) = &proc.input {
                    let _ = input.send(line);
                }
            }
        }
        let offered = proc.aliases.clone();
        Run {
            proc,
            parser: Parser::new(&self.name, offered, self.limits).continuing(),
            answer: String::new(),
            name: self.name.clone(),
            idle_timeout: self.idle_timeout,
        }
    }

    /// A failed start, naming what was missing: exec and chdir both say
    /// ENOENT, so the program and the working directory are looked at.
    fn spawn_error(&self, program: &Path, cwd: &Path, error: std::io::Error) -> ProviderError {
        if error.kind() == std::io::ErrorKind::NotFound {
            if !program.exists() {
                return self.server_error(
                    &format!(
                        "cannot start {}: {} is gone (replaced or removed since it was found)",
                        self.command,
                        program.display()
                    ),
                    error,
                );
            }
            if !cwd.is_dir() {
                return self.server_error(
                    &format!(
                        "cannot start {}: its working directory {} is missing",
                        self.command,
                        cwd.display()
                    ),
                    error,
                );
            }
        }
        self.server_error(&format!("cannot start {}", self.command), error)
    }

    /// Prepares the call's directories, files and bridge session and starts
    /// `claude`. With `keep_open`, stdin stays open for a live session.
    async fn start(
        &self,
        request: &ChatRequest,
        permit: OwnedSemaphorePermit,
        keep_open: bool,
    ) -> Result<Run, ProviderError> {
        let lookup = |name: &str| (self.env_source)(name);
        let base = private_base(lookup);
        let cwd = work_dir(&base, &self.name).map_err(|error| {
            self.server_error("cannot prepare the working directory for claude", error)
        })?;
        let dir = CallDir::create(&base).map_err(|error| {
            self.server_error("cannot create a private directory for claude", error)
        })?;
        if let Some(dir) = &self.config_dir {
            config_dir(dir)
                .map_err(|error| self.server_error("cannot create config_dir", error))?;
        }
        let system = render::system_text(&request.messages);
        let system_file = if system.is_empty() {
            None
        } else {
            Some(
                dir.write(SYSTEM_FILE, &system)
                    .map_err(|e| self.server_error("cannot write the system text", e))?,
            )
        };
        let bridge = if request.tools.is_empty() {
            None
        } else {
            Some(self.bridge.session(&request.tools).await?)
        };
        let mcp_file = match &bridge {
            Some(session) => Some(
                dir.write(MCP_CONFIG_FILE, &session.mcp_config())
                    .map_err(|e| self.server_error("cannot write the MCP configuration", e))?,
            ),
            None => None,
        };
        let env = child_env(
            &self.env,
            self.config_dir.as_deref(),
            self.oauth_token.as_deref(),
            lookup,
        );
        let program = locate_command(&self.command, env.get("PATH").map(OsString::as_os_str))
            .ok_or_else(|| {
                self.server_error(
                    &format!("cannot start {}", self.command),
                    std::io::Error::from_raw_os_error(libc::ENOENT),
                )
            })?;
        let mut command = Command::new(&program);
        command
            .args(argv(
                &request.model,
                mcp_file.as_deref(),
                system_file.as_deref(),
            ))
            .env_clear()
            .envs(&env)
            .current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|error| self.spawn_error(&program, &cwd, error))?;
        let group = Group {
            pgid: child.id().and_then(|pid| i32::try_from(pid).ok()),
        };
        let line =
            render::user_line(&request.messages, self.vision.contains(&request.model)) + "\n";
        let (input, mut lines_in) = mpsc::unbounded_channel::<String>();
        let _ = input.send(line);
        let stdin = child.stdin.take().map(|mut stdin| {
            AbortOnDrop(tokio::spawn(async move {
                // A claude that exits early closes the pipe: nothing to do.
                while let Some(line) = lines_in.recv().await {
                    if stdin.write_all(line.as_bytes()).await.is_err()
                        || stdin.flush().await.is_err()
                    {
                        return;
                    }
                }
                let _ = stdin.shutdown().await;
            }))
        });
        let stderr = child.stderr.take().map(|mut stderr| {
            AbortOnDrop(tokio::spawn(async move {
                // Read so claude never blocks on a full pipe; only the size is kept.
                let mut total = 0usize;
                let mut buffer = vec![0u8; 16 * 1024];
                while let Ok(n) = stderr.read(&mut buffer).await {
                    if n == 0 {
                        break;
                    }
                    total += n;
                }
                total
            }))
        });
        let stdout = child.stdout.take().ok_or_else(|| {
            ProviderError::Server(format!("provider {:?}: no stdout from claude", self.name))
        })?;
        let aliases = bridge
            .as_ref()
            .map(|s| s.aliases().to_vec())
            .unwrap_or_default();
        Ok(Run {
            parser: Parser::new(&self.name, aliases.clone(), self.limits),
            answer: String::new(),
            proc: Proc {
                group,
                child,
                // Without a live session stdin is closed after the line.
                input: keep_open.then_some(input),
                _stdin: stdin,
                stderr,
                lines: Lines::new(stdout, self.limits.line_bytes),
                bridge,
                aliases,
                _dir: dir,
                _permit: permit,
                pending: Vec::new(),
                held: Vec::new(),
                last_message: String::new(),
                born: Instant::now(),
                calls: 0,
            },
            name: self.name.clone(),
            idle_timeout: self.idle_timeout,
        })
    }
}

/// A tool call the model asked for in a live session's last call.
#[derive(Debug)]
struct PendingCall {
    id: String,
    /// The name the bridge listed for its tool.
    alias: String,
    arguments: serde_json::Value,
    /// Its `tools/call` reached the bridge.
    arrived: bool,
    /// The terminal's result, until it is handed to the client.
    result: Option<String>,
}

/// One running `claude` and what belongs to it. Dropped (after the process
/// is ended, or with the runtime) it kills what is left of the group, ends
/// the bridge session (releasing a held call), removes the per-call
/// directory and frees the process slot, in that order.
struct Proc {
    group: Group,
    child: Child,
    /// Lines for stdin; `None`: stdin is closed after the first.
    input: Option<mpsc::UnboundedSender<String>>,
    _stdin: Option<AbortOnDrop<()>>,
    stderr: Option<AbortOnDrop<usize>>,
    lines: Lines<tokio::process::ChildStdout>,
    bridge: Option<Session>,
    aliases: Vec<(String, String)>,
    _dir: CallDir,
    _permit: OwnedSemaphorePermit,
    /// The tool calls of the last call; their results are held here only
    /// until the client's `tools/call` for each is answered.
    pending: Vec<PendingCall>,
    /// `tools/call`s held open: the position in `pending` once known.
    held: Vec<(Option<usize>, bridge::BridgeCall)>,
    /// The model message read last (a live session's drain knows a new one).
    last_message: String,
    born: Instant,
    /// Calls this process served.
    calls: u32,
}

/// What a `tools/call` is to a live session.
enum Claim {
    /// One of the pending calls, not seen before.
    Pending(usize),
    /// A pending call whose `tools/call` came already.
    Again,
    /// Not a pending call.
    Unknown,
}

impl Proc {
    /// Which pending call `call` is: by its tool-use id, or, without one,
    /// by tool and arguments among those not yet seen, in order.
    fn claim(&self, call: &bridge::BridgeCall) -> Claim {
        let matches = |entry: &PendingCall| match &call.tool_use_id {
            Some(id) => entry.id == *id,
            None => entry.alias == call.name && entry.arguments == call.arguments,
        };
        if let Some(position) = self
            .pending
            .iter()
            .position(|entry| !entry.arrived && matches(entry))
        {
            return Claim::Pending(position);
        }
        // Without an id, an identical call is a new one (the model may run
        // the same command again); only an id can be asked for twice.
        if call.tool_use_id.is_some()
            && self
                .pending
                .iter()
                .any(|entry| entry.arrived && matches(entry))
        {
            Claim::Again
        } else {
            Claim::Unknown
        }
    }

    /// Answers every held call whose result is in.
    fn flush(&mut self) {
        let held = std::mem::take(&mut self.held);
        for (position, call) in held {
            match position
                .and_then(|p| self.pending.get_mut(p))
                .and_then(|entry| entry.result.take())
            {
                Some(result) => {
                    tracing::debug!(
                        "claude_session delivered tool_use_id={}",
                        log_field(call.tool_use_id.as_deref().unwrap_or("-"))
                    );
                    call.answer(result);
                }
                None => self.held.push((position, call)),
            }
        }
    }

    /// The tool calls of a call that ended with them become the pending
    /// ones; the `tools/call`s already held are matched to them.
    fn expect(&mut self, calls: &[super::ToolCallRequest]) {
        self.pending = calls
            .iter()
            .map(|call| PendingCall {
                id: call.id.clone(),
                alias: self
                    .aliases
                    .iter()
                    .find(|(_, original)| *original == call.name)
                    .map(|(alias, _)| alias.clone())
                    .unwrap_or_default(),
                arguments: serde_json::from_str(&call.arguments).unwrap_or(serde_json::Value::Null),
                arrived: false,
                result: None,
            })
            .collect();
        let held = std::mem::take(&mut self.held);
        for (_, call) in held {
            if let Claim::Pending(position) = self.claim(&call) {
                self.pending[position].arrived = true;
                self.held.push((Some(position), call));
            } else {
                self.held.push((None, call));
            }
        }
    }
}

/// A live session a call runs in, and where it is parked afterwards.
struct Keep {
    key: u64,
    kept: Arc<live::Kept>,
    idle: Duration,
}

/// One call: a process and the parser of this call's output.
struct Run {
    proc: Proc,
    parser: Parser,
    /// The answer's text as streamed (for a live session's next match).
    answer: String,
    name: String,
    idle_timeout: Duration,
}

/// How a call that did not fail ended.
enum End {
    Answer,
    ToolCalls(Vec<super::ToolCallRequest>),
    /// The stream was dropped.
    Dropped,
}

impl Run {
    /// Runs the call to its end, sending its events; ends the terminal's
    /// stream. Without a live session (`keep`), or when the call failed or
    /// was dropped, it then ends and reaps `claude`; otherwise the process
    /// is parked for the conversation's next call.
    async fn drive(mut self, sender: mpsc::Sender<Item>, mut record: Record, keep: Option<Keep>) {
        let outcome = self.read(&sender).await;
        if let Some(ProviderEvent::Usage(usage)) = self.parser.usage() {
            record.usage = Some((usage.prompt_tokens, usage.completion_tokens));
        }
        record.cache = self.parser.cache_tokens();
        record.client_cost = self.parser.client_cost_microusd();
        let answered = matches!(outcome, Ok(End::Answer));
        let reason = match &outcome {
            Ok(End::Dropped) => "cancelled",
            _ => "error",
        };
        let mut parked: Option<session::State> = None;
        match outcome {
            Ok(End::Answer) => {
                record.finish("answer");
                parked = Some(session::State::Idle(session::answer_hash(&self.answer)));
            }
            Ok(End::ToolCalls(calls)) => {
                record.tool_calls = calls.len();
                record.finish("tool_calls");
                self.proc.expect(&calls);
                parked = Some(session::State::Pending(calls));
            }
            Ok(End::Dropped) => {}
            Err(error) => {
                record.finish(error_kind(&error));
                let _ = sender.send(Err(error)).await;
            }
        }
        let bad = self.parser.bad_lines();
        if bad > 0 {
            tracing::debug!(
                "claude skipped_lines provider={} count={bad}",
                log_field(&self.name)
            );
        }
        if let (Some(keep), Some(state)) = (&keep, parked) {
            // Parked before the terminal's stream ends, so the next request
            // finds it waiting.
            self.proc.calls += 1;
            self.proc.last_message = self.parser.message_id().to_owned();
            if matches!(state, session::State::Idle(_)) {
                self.proc.pending.clear();
            }
            self.proc
                .pending
                .iter_mut()
                .for_each(|entry| entry.result = None);
            live::park(
                Arc::clone(&keep.kept),
                keep.key,
                state,
                self.proc,
                keep.idle,
                self.name,
            );
            drop(sender);
            drop(record);
            return;
        }
        // The terminal's stream ends here; the process slot stays taken
        // until the process is gone.
        drop(sender);
        drop(record);
        // The session stays counted, out of the search, until its process
        // is gone: no second eviction for the same room meanwhile.
        if let Some(keep) = &keep {
            keep.kept.mark_ending(keep.key);
            self.proc.calls += 1;
        }
        let wait_first = if answered && keep.is_none() {
            NATURAL_EXIT
        } else {
            Duration::ZERO
        };
        let ending = end_process(&mut self.proc.child, &mut self.proc.group, wait_first).await;
        tracing::debug!(
            "claude ended provider={} how={}",
            log_field(&self.name),
            ending.word()
        );
        if keep.is_some() {
            live::log_end(&self.name, reason, &self.proc);
        }
        if let Some(mut stderr) = self.proc.stderr.take() {
            let bytes = tokio::time::timeout(REAP_WAIT, &mut stderr.0).await;
            if let Ok(Ok(bytes)) = bytes {
                tracing::debug!(
                    "claude stderr provider={} bytes={bytes}",
                    log_field(&self.name)
                );
            }
        }
        if let Some(keep) = keep {
            // The process slot (its permit) goes with the run.
            drop(self);
            keep.kept.remove(keep.key);
        }
    }

    async fn send(sender: &mpsc::Sender<Item>, event: ProviderEvent) -> bool {
        sender.send(Ok(event)).await.is_ok()
    }

    /// A `tools/call` that came during the call: answered at once when it
    /// is a pending call of a live session whose result is in; refused
    /// (and the call fails) when it repeats one; else a new tool call of
    /// the model, which may end the call (true).
    fn route(&mut self, call: bridge::BridgeCall) -> Result<bool, ProviderError> {
        match self.proc.claim(&call) {
            Claim::Pending(position) => {
                self.proc.pending[position].arrived = true;
                self.proc.held.push((Some(position), call));
                self.proc.flush();
                Ok(false)
            }
            Claim::Again => {
                call.refuse("this tool call was answered already");
                Err(ProviderError::Server(format!(
                    "provider {:?}: claude asked again for a tool call it had the result of",
                    self.name
                )))
            }
            Claim::Unknown => {
                self.parser.bridge_call(
                    call.tool_use_id.as_deref(),
                    &call.name,
                    call.arguments.clone(),
                )?;
                self.proc.held.push((None, call));
                Ok(true)
            }
        }
    }

    async fn read(&mut self, sender: &mpsc::Sender<Item>) -> Result<End, ProviderError> {
        let mut grace: Option<tokio::time::Instant> = None;
        // Set when claude has exited: a child it left may hold stdout open,
        // so what is buffered is read for a moment, then the exit counts.
        let mut exited: Option<std::process::ExitStatus> = None;
        let mut drain: Option<tokio::time::Instant> = None;
        loop {
            let steps = tokio::select! {
                read = tokio::time::timeout(self.idle_timeout, self.proc.lines.next()) => {
                    // Output keeps coming: the stream may yet show the calls.
                    if grace.is_some() {
                        grace = Some(tokio::time::Instant::now() + BRIDGE_GRACE);
                    }
                    match read {
                        Err(_) => {
                            return Err(ProviderError::Unavailable(format!(
                                "no output from claude for {} s",
                                self.idle_timeout.as_secs()
                            )))
                        }
                        Ok(Err(error)) => {
                            return Err(ProviderError::Unavailable(format!("cannot read claude's output: {}", error.kind())))
                        }
                        Ok(Ok(None)) => return Err(self.exit_error(exited).await),
                        Ok(Ok(Some(Line::TooLong))) => self.parser.skip_line().into_iter().collect(),
                        Ok(Ok(Some(Line::Text(line)))) => self.parser.line(&line),
                    }
                },
                Some(call) = next_call(&mut self.proc.bridge) => {
                    if self.route(call)? {
                        grace.get_or_insert_with(|| tokio::time::Instant::now() + BRIDGE_GRACE);
                    }
                    continue;
                }
                () = sleep_until(grace), if grace.is_some() => vec![Step::ToolUse],
                status = self.proc.child.wait(), if exited.is_none() => {
                    if let Ok(status) = status {
                        exited = Some(status);
                    }
                    // What the leader left running goes now; what is in the
                    // pipe stays readable.
                    self.proc.group.kill();
                    drain = Some(tokio::time::Instant::now() + EXIT_DRAIN);
                    continue;
                }
                () = sleep_until(drain), if drain.is_some() => return Err(self.exit_error(exited).await),
                () = sender.closed() => return Ok(End::Dropped),
            };
            for step in steps {
                match step {
                    Step::Event(event) => {
                        if let ProviderEvent::TextDelta(text) = &event {
                            self.answer.push_str(text);
                        }
                        if !Self::send(sender, event).await {
                            return Ok(End::Dropped);
                        }
                    }
                    Step::ToolUse => return self.end_with_tool_calls(sender).await,
                    Step::Finished => {
                        if self.parser.has_tool_calls() {
                            return self.end_with_tool_calls(sender).await;
                        }
                        if let Some(usage) = self.parser.usage() {
                            if !Self::send(sender, usage).await {
                                return Ok(End::Dropped);
                            }
                        }
                        return Ok(End::Answer);
                    }
                    Step::Fail(error) => return Err(error),
                }
            }
        }
    }

    async fn end_with_tool_calls(
        &mut self,
        sender: &mpsc::Sender<Item>,
    ) -> Result<End, ProviderError> {
        let calls = self.parser.tool_calls()?;
        if calls.is_empty() {
            return Err(ProviderError::Server(format!(
                "provider {:?}: claude stopped for a tool call but named none",
                self.name
            )));
        }
        for call in &calls {
            if !Self::send(sender, ProviderEvent::ToolCall(call.clone())).await {
                return Ok(End::Dropped);
            }
        }
        if let Some(usage) = self.parser.usage() {
            if !Self::send(sender, usage).await {
                return Ok(End::Dropped);
            }
        }
        Ok(End::ToolCalls(calls))
    }

    /// `claude` closed its output without a `result` line.
    async fn exit_error(&mut self, exited: Option<std::process::ExitStatus>) -> ProviderError {
        let status = match exited {
            Some(status) => Ok(Ok(status)),
            None => tokio::time::timeout(self.idle_timeout, self.proc.child.wait()).await,
        };
        match status {
            Ok(Ok(status)) => match (
                status.code(),
                std::os::unix::process::ExitStatusExt::signal(&status),
            ) {
                (Some(code), _) => {
                    ProviderError::Unavailable(format!("claude exited with status {code}"))
                }
                (None, Some(signal)) => {
                    ProviderError::Unavailable(format!("claude exited on signal {signal}"))
                }
                (None, None) => ProviderError::Unavailable("claude exited".to_owned()),
            },
            Ok(Err(error)) => {
                ProviderError::Unavailable(format!("cannot wait for claude: {}", error.kind()))
            }
            Err(_) => ProviderError::Unavailable(format!(
                "claude closed its output but did not exit for {} s",
                self.idle_timeout.as_secs()
            )),
        }
    }
}

/// The next call the bridge received, or never.
async fn next_call(session: &mut Option<Session>) -> Option<bridge::BridgeCall> {
    match session {
        Some(session) => session.calls.recv().await,
        None => std::future::pending().await,
    }
}

async fn sleep_until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// A stdout line.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    Text(Vec<u8>),
    /// A line longer than the limit; its bytes are dropped.
    TooLong,
}

/// Splits a byte stream into lines, never holding more than the limit (plus
/// one read) of a line.
pub struct Lines<R> {
    reader: R,
    buffer: Vec<u8>,
    /// Bytes of `buffer` known to hold no newline.
    scanned: usize,
    max: usize,
    /// Dropping the rest of a line that was too long.
    skipping: bool,
    eof: bool,
    chunk: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    pub fn new(reader: R, max: usize) -> Lines<R> {
        Lines {
            reader,
            buffer: Vec::new(),
            scanned: 0,
            max,
            skipping: false,
            eof: false,
            chunk: vec![0; 64 * 1024],
        }
    }

    /// The next non-blank line; `None` at the end. Cancel-safe: a read that
    /// is dropped loses no data.
    pub async fn next(&mut self) -> std::io::Result<Option<Line>> {
        loop {
            if let Some(offset) = self.buffer[self.scanned..].iter().position(|b| *b == b'\n') {
                let end = self.scanned + offset;
                let mut line: Vec<u8> = self.buffer.drain(..=end).collect();
                self.scanned = 0;
                line.pop();
                if std::mem::take(&mut self.skipping) {
                    continue;
                }
                if line.len() > self.max {
                    return Ok(Some(Line::TooLong));
                }
                if line.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                return Ok(Some(Line::Text(line)));
            }
            self.scanned = self.buffer.len();
            if self.eof {
                let line = std::mem::take(&mut self.buffer);
                self.scanned = 0;
                if std::mem::take(&mut self.skipping) || line.iter().all(u8::is_ascii_whitespace) {
                    return Ok(None);
                }
                if line.len() > self.max {
                    return Ok(Some(Line::TooLong));
                }
                return Ok(Some(Line::Text(line)));
            }
            if self.skipping {
                self.buffer.clear();
                self.scanned = 0;
            } else if self.buffer.len() > self.max {
                self.buffer.clear();
                self.scanned = 0;
                self.skipping = true;
                return Ok(Some(Line::TooLong));
            }
            let n = self.reader.read(&mut self.chunk).await?;
            if n == 0 {
                self.eof = true;
            } else {
                self.buffer.extend_from_slice(&self.chunk[..n]);
            }
        }
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
