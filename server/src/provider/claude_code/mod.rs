//! Claude Code as a provider: every model call starts the official `claude`
//! command-line client (headless, streaming JSON) with its own tools off
//! and the request's tools offered through the MCP bridge. Stage 1 is
//! stateless: one process per call, stopped as soon as the model has asked
//! for tools or has answered; the next call (with the tool results in the
//! history) starts a fresh one.
//!
//! What `claude` gets: the argv of [`argv`] (never conversation text, a
//! prompt or a secret), the environment of [`child_env`] (an allowlist),
//! a fresh private working directory holding the system text and the
//! mcp-config, and the conversation as one stream-json user message on
//! stdin. It runs in its own process group, which is killed when the call
//! ends for any reason, the terminal dropping the request included.

pub mod bridge;
pub mod render;
pub mod stream;

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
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
use crate::config::{locate_command, ProviderConfig, CLAUDE_FIXED_ENV};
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
/// After the bridge got a `tools/call`: how long the stream may still take
/// to show the message's tool calls before the call ends anyway.
const BRIDGE_GRACE: Duration = Duration::from_secs(2);
/// After claude exited: how long its output is still read.
const EXIT_DRAIN: Duration = Duration::from_millis(500);
/// How long a killed process gets to be reaped.
const REAP_WAIT: Duration = Duration::from_secs(2);

/// One configured `claude-code` provider.
pub struct ClaudeCodeProvider {
    name: String,
    command: String,
    env: Vec<String>,
    idle_timeout: Duration,
    /// Model ids with `vision`.
    vision: HashSet<String>,
    max_processes: usize,
    slots: Arc<Semaphore>,
    bridge: Arc<Bridge>,
    limits: Limits,
}

impl std::fmt::Debug for ClaudeCodeProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeCodeProvider")
            .field("name", &self.name)
            .field("command", &self.command)
            .field("env", &self.env)
            .field("idle_timeout", &self.idle_timeout)
            .field("max_processes", &self.max_processes)
            .finish_non_exhaustive()
    }
}

impl ClaudeCodeProvider {
    pub fn new(config: &ProviderConfig, bridge: Arc<Bridge>) -> ClaudeCodeProvider {
        ClaudeCodeProvider {
            name: config.name.clone(),
            command: config.command.clone(),
            env: config.env.clone(),
            idle_timeout: config.idle_timeout,
            vision: config.models.iter().filter(|m| m.vision).map(|m| m.id.clone()).collect(),
            max_processes: config.max_processes,
            slots: Arc::new(Semaphore::new(config.max_processes)),
            bridge,
            limits: Limits::default(),
        }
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
    for arg in ["--setting-sources", "", "--disable-slash-commands", "--no-session-persistence"] {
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
/// [`CLAUDE_FIXED_ENV`]. Nothing else.
pub fn child_env(names: &[String], lookup: impl Fn(&str) -> Option<OsString>) -> BTreeMap<String, OsString> {
    let mut env = BTreeMap::new();
    for name in ENV_ALLOWLIST.iter().copied().chain(names.iter().map(String::as_str)) {
        if let Some(value) = lookup(name) {
            env.insert(name.to_owned(), value);
        }
    }
    for (name, value) in CLAUDE_FIXED_ENV {
        env.insert(name.to_owned(), OsString::from(value));
    }
    env
}

/// Where the private directories go: `$RUNTIME_DIRECTORY` (its first
/// entry), else `$XDG_RUNTIME_DIR`, else the system's temporary directory.
pub fn private_base(lookup: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    let set = |name: &str| lookup(name).filter(|value| !value.is_empty());
    if let Some(dirs) = set("RUNTIME_DIRECTORY") {
        let first = dirs.to_string_lossy().split(':').next().unwrap_or("").to_owned();
        if !first.is_empty() {
            return PathBuf::from(first);
        }
    }
    set("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

/// A call's private working directory (mode 0700); removed when dropped.
#[derive(Debug)]
pub struct CallDir {
    path: PathBuf,
}

impl CallDir {
    pub fn create(base: &Path) -> std::io::Result<CallDir> {
        let bytes: [u8; 16] = rand::random();
        let name: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let path = base.join(format!("zischt-claude-{name}"));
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

/// Kills a process group when dropped, unless it was killed already.
struct GroupKill {
    pgid: Option<i32>,
}

impl GroupKill {
    fn kill(&mut self) {
        if let Some(pgid) = self.pgid.take() {
            // SAFETY: kill(2) with a negative pid signals the group; no memory is involved.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }
}

impl Drop for GroupKill {
    fn drop(&mut self) {
        self.kill();
    }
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
        tracing::info!(
            "claude_call provider={} model={} tools={} outcome={} duration_ms={} tool_calls={} \
             prompt_tokens={prompt} completion_tokens={completion}",
            log_field(&self.provider),
            log_field(&self.model),
            self.tools,
            self.outcome.unwrap_or("cancelled"),
            self.started.elapsed().as_millis(),
            self.tool_calls,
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
    async fn stream(&self, request: ChatRequest) -> Result<ProviderStream, ProviderError> {
        let mut record = Record {
            provider: self.name.clone(),
            model: request.model.clone(),
            tools: request.tools.len(),
            started: Instant::now(),
            tool_calls: 0,
            usage: None,
            outcome: None,
        };
        let permit = match tokio::time::timeout(self.idle_timeout, Arc::clone(&self.slots).acquire_owned()).await {
            Ok(Ok(permit)) => permit,
            _ => {
                record.finish("busy");
                return Err(ProviderError::Unavailable(format!(
                    "all {} claude processes of {} stayed busy for {} s",
                    self.max_processes,
                    self.name,
                    self.idle_timeout.as_secs()
                )));
            }
        };
        match self.start(&request, permit).await {
            Ok(run) => {
                let (sender, receiver) = mpsc::channel::<Item>(64);
                let task = AbortOnDrop(tokio::spawn(run.drive(sender, record)));
                Ok(futures::stream::unfold((receiver, task), |(mut receiver, task)| async move {
                    let item = receiver.recv().await?;
                    Some((item, (receiver, task)))
                })
                .boxed())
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

    /// Prepares the call's directory, files and bridge session and starts `claude`.
    async fn start(&self, request: &ChatRequest, permit: OwnedSemaphorePermit) -> Result<Run, ProviderError> {
        let lookup = |name: &str| std::env::var_os(name);
        let dir = CallDir::create(&private_base(lookup))
            .map_err(|error| self.server_error("cannot create a private directory for claude", error))?;
        let system = render::system_text(&request.messages);
        let system_file = if system.is_empty() {
            None
        } else {
            Some(dir.write(SYSTEM_FILE, &system).map_err(|e| self.server_error("cannot write the system text", e))?)
        };
        let session = if request.tools.is_empty() {
            None
        } else {
            Some(self.bridge.session(&request.tools).await?)
        };
        let mcp_file = match &session {
            Some(session) => Some(
                dir.write(MCP_CONFIG_FILE, &session.mcp_config())
                    .map_err(|e| self.server_error("cannot write the MCP configuration", e))?,
            ),
            None => None,
        };
        let env = child_env(&self.env, lookup);
        let program = locate_command(&self.command, env.get("PATH").map(OsString::as_os_str)).ok_or_else(|| {
            self.server_error(
                &format!("cannot start {}", self.command),
                std::io::Error::from_raw_os_error(libc::ENOENT),
            )
        })?;
        let mut command = Command::new(&program);
        command
            .args(argv(&request.model, mcp_file.as_deref(), system_file.as_deref()))
            .env_clear()
            .envs(&env)
            .current_dir(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|error| self.server_error(&format!("cannot start {}", self.command), error))?;
        let group = GroupKill {
            pgid: child.id().and_then(|pid| i32::try_from(pid).ok()),
        };
        let line = render::user_line(&request.messages, self.vision.contains(&request.model)) + "\n";
        let stdin = child.stdin.take().map(|mut stdin| {
            AbortOnDrop(tokio::spawn(async move {
                // A claude that exits early closes the pipe: nothing to do.
                let _ = stdin.write_all(line.as_bytes()).await;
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
        let stdout = child.stdout.take().ok_or_else(|| ProviderError::Server(format!("provider {:?}: no stdout from claude", self.name)))?;
        let offered = request.tools.iter().map(|tool| tool.name.clone()).collect();
        Ok(Run {
            group,
            child,
            _stdin: stdin,
            stderr,
            lines: Lines::new(stdout, self.limits.line_bytes),
            session,
            _dir: dir,
            _permit: permit,
            parser: Parser::new(&self.name, offered, self.limits),
            name: self.name.clone(),
            idle_timeout: self.idle_timeout,
        })
    }
}

/// One running `claude`. Dropping it kills the process group, ends the
/// bridge session (releasing a held call), removes the directory and
/// frees the process slot, in that order.
struct Run {
    group: GroupKill,
    child: Child,
    _stdin: Option<AbortOnDrop<()>>,
    stderr: Option<AbortOnDrop<usize>>,
    lines: Lines<tokio::process::ChildStdout>,
    session: Option<Session>,
    _dir: CallDir,
    _permit: OwnedSemaphorePermit,
    parser: Parser,
    name: String,
    idle_timeout: Duration,
}

/// How a call that did not fail ended.
enum End {
    Answer,
    ToolCalls(usize),
    /// The stream was dropped.
    Dropped,
}

impl Run {
    /// Runs the call to its end, sending its events, then stops `claude`
    /// before the stream ends.
    async fn drive(mut self, sender: mpsc::Sender<Item>, mut record: Record) {
        let outcome = self.read(&sender).await;
        if let Some(ProviderEvent::Usage {
            prompt_tokens,
            completion_tokens,
        }) = self.parser.usage()
        {
            record.usage = Some((prompt_tokens, completion_tokens));
        }
        match outcome {
            Ok(End::Answer) => record.finish("answer"),
            Ok(End::ToolCalls(count)) => {
                record.tool_calls = count;
                record.finish("tool_calls");
            }
            Ok(End::Dropped) => {}
            Err(error) => {
                record.finish(error_kind(&error));
                let _ = sender.send(Err(error)).await;
            }
        }
        self.stop().await;
        drop(record);
        drop(sender);
    }

    /// Kills the group and reaps the process; logs stderr's size.
    async fn stop(&mut self) {
        self.group.kill();
        let _ = tokio::time::timeout(REAP_WAIT, self.child.wait()).await;
        if let Some(mut stderr) = self.stderr.take() {
            let bytes = tokio::time::timeout(REAP_WAIT, &mut stderr.0).await;
            if let Ok(Ok(bytes)) = bytes {
                tracing::debug!("claude stderr provider={} bytes={bytes}", log_field(&self.name));
            }
        }
        let bad = self.parser.bad_lines();
        if bad > 0 {
            tracing::debug!("claude skipped_lines provider={} count={bad}", log_field(&self.name));
        }
    }

    async fn send(sender: &mpsc::Sender<Item>, event: ProviderEvent) -> bool {
        sender.send(Ok(event)).await.is_ok()
    }

    async fn read(&mut self, sender: &mpsc::Sender<Item>) -> Result<End, ProviderError> {
        let mut grace: Option<tokio::time::Instant> = None;
        // Set when claude has exited: a child it left may hold stdout open,
        // so what is buffered is read for a moment, then the exit counts.
        let mut exited: Option<std::process::ExitStatus> = None;
        let mut drain: Option<tokio::time::Instant> = None;
        loop {
            let steps = tokio::select! {
                read = tokio::time::timeout(self.idle_timeout, self.lines.next()) => match read {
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
                },
                Some(call) = next_call(&mut self.session) => {
                    self.parser.bridge_call(call.tool_use_id.as_deref(), &call.name, call.arguments)?;
                    grace.get_or_insert_with(|| tokio::time::Instant::now() + BRIDGE_GRACE);
                    continue;
                }
                () = sleep_until(grace), if grace.is_some() => vec![Step::ToolUse],
                status = self.child.wait(), if exited.is_none() => {
                    if let Ok(status) = status {
                        exited = Some(status);
                    }
                    drain = Some(tokio::time::Instant::now() + EXIT_DRAIN);
                    continue;
                }
                () = sleep_until(drain), if drain.is_some() => return Err(self.exit_error(exited).await),
            };
            for step in steps {
                match step {
                    Step::Event(event) => {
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

    async fn end_with_tool_calls(&mut self, sender: &mpsc::Sender<Item>) -> Result<End, ProviderError> {
        let calls = self.parser.tool_calls()?;
        if calls.is_empty() {
            return Err(ProviderError::Server(format!(
                "provider {:?}: claude stopped for a tool call but named none",
                self.name
            )));
        }
        let count = calls.len();
        for call in calls {
            if !Self::send(sender, ProviderEvent::ToolCall(call)).await {
                return Ok(End::Dropped);
            }
        }
        if let Some(usage) = self.parser.usage() {
            if !Self::send(sender, usage).await {
                return Ok(End::Dropped);
            }
        }
        Ok(End::ToolCalls(count))
    }

    /// `claude` closed its output without a `result` line.
    async fn exit_error(&mut self, exited: Option<std::process::ExitStatus>) -> ProviderError {
        // Waited for before the group is killed, so the status is its own.
        // The group id stays reserved while any member lives, so the kill
        // after the wait still reaches a member that outlived the leader.
        let status = match exited {
            Some(status) => Ok(Ok(status)),
            None => tokio::time::timeout(self.idle_timeout, self.child.wait()).await,
        };
        match status {
            Ok(Ok(status)) => match (status.code(), std::os::unix::process::ExitStatusExt::signal(&status)) {
                (Some(code), _) => ProviderError::Unavailable(format!("claude exited with status {code}")),
                (None, Some(signal)) => ProviderError::Unavailable(format!("claude exited on signal {signal}")),
                (None, None) => ProviderError::Unavailable("claude exited".to_owned()),
            },
            Ok(Err(error)) => ProviderError::Unavailable(format!("cannot wait for claude: {}", error.kind())),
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
