use crate::app::App;
use crate::config::{uuid_v4, write_atomic};
use crate::projects::{self, jsonl_dir};
use parse::{Dialog, Rec, chat, classify, command_output, is_boundary, text_of};
use serde_json::Value;
use soapbox_proto::{ChatMsg, Outcome, ServerMsg, SessionState, TurnId};
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tokio::time::sleep;

mod parse;
pub use parse::sanitize;

pub enum SessionCmd {
    /// `mark` is where the paste is recorded (jsonl file and offset) so it never happens twice; with a mark present
    /// the turn only waits for landing, unless `repaste` says an earlier wait already timed out.
    Deliver {
        turn: TurnId,
        text: String,
        mark: PathBuf,
        repaste: bool,
        done: oneshot::Sender<Outcome>,
    },
    Stop {
        done: oneshot::Sender<()>,
    },
    Clear,
    Compact,
}

const ENTER_DELAY: Duration = Duration::from_millis(150);
const ENTER_RETRY: Duration = Duration::from_secs(5);
const NEEDLE_CHARS: usize = 48;
const CHECK: Duration = Duration::from_secs(2);
/// How long a held turn waits on a missing input box before the app is told: a starting claude has none yet.
const BLOCKED_GRACE: Duration = Duration::from_secs(5);
const HEAD_BYTES: u64 = 256 * 1024;
const HEAD_RECORDS: usize = 12;
/// How long a compaction may run once claude is otherwise idle before the app is told it never finished.
const COMPACT_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const COMPACTED: &str = "Compacted";

pub fn tmux_name(project: &str) -> String {
    let safe: String = project.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
    format!("sb-{safe}")
}

pub fn spawn(app: Arc<App>, project: String) -> mpsc::UnboundedSender<SessionCmd> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        if let Err(e) = run(&app, &project, rx).await {
            log!("session.err", project = &project, err = e);
        }
        app.session_ended(&project);
        log!("session.end", project = &project);
    });
    tx
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

struct Pending {
    turn: TurnId,
    needle: String,
    done: oneshot::Sender<Outcome>,
    at: Instant,
    due: Instant,
    retried: bool,
}

struct Tail {
    file: PathBuf,
    offset: u64,
    partial: Vec<u8>,
}

impl Tail {
    fn new(file: PathBuf) -> Tail {
        let offset = std::fs::metadata(&file).map_or(0, |m| m.len());
        Tail { file, offset, partial: Vec::new() }
    }

    /// Complete records since the last call with their byte offsets; a trailing partial line waits for its newline.
    fn read(&mut self) -> Vec<(u64, Value)> {
        let Ok(mut f) = std::fs::File::open(&self.file) else { return Vec::new() };
        if f.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let mut buf = Vec::new();
        let _ = f.read_to_end(&mut buf);
        let base = self.offset - self.partial.len() as u64;
        self.offset += buf.len() as u64;
        self.partial.extend_from_slice(&buf);
        let Some(end) = self.partial.iter().rposition(|&b| b == b'\n') else { return Vec::new() };
        let lines: Vec<u8> = self.partial.drain(..=end).collect();
        records(base, &lines)
    }
}

/// Each parseable line of `buf` with its offset, `base` being the offset of `buf` itself.
fn records(base: u64, buf: &[u8]) -> Vec<(u64, Value)> {
    let mut at = base;
    let mut out = Vec::new();
    for l in buf.split(|&b| b == b'\n') {
        if let Ok(v) = serde_json::from_slice(l) {
            out.push((at, v));
        }
        at += l.len() as u64 + 1;
    }
    out
}

const HISTORY_READ: u64 = 256 * 1024;

/// Up to `want` chat messages starting before byte `before`, oldest first, read backwards so paging a long session
/// stays cheap; the bool says older ones may remain. A compaction boundary ends the page with its marker on top.
pub fn history(file: &Path, before: u64, want: usize) -> (Vec<ChatMsg>, bool) {
    let mut out = Vec::new();
    let Ok(mut f) = std::fs::File::open(file) else { return (out, false) };
    let mut end = before.min(f.metadata().map_or(0, |m| m.len()));
    // Bytes from `end` up to the earliest line start already handled: the head of a line split by the read window.
    let mut carry = Vec::new();
    while end > 0 && out.len() < want {
        let start = end.saturating_sub(HISTORY_READ);
        let mut buf = vec![0; (end - start) as usize];
        if f.seek(SeekFrom::Start(start)).is_err() || f.read_exact(&mut buf).is_err() {
            break;
        }
        buf.extend_from_slice(&carry);
        let cut = match buf.iter().position(|&b| b == b'\n') {
            _ if start == 0 => 0,
            Some(i) => i + 1,
            None => buf.len(),
        };
        for (at, v) in records(start + cut as u64, &buf[cut..]).into_iter().rev() {
            if is_boundary(&v) {
                out.push(marker(at));
                out.reverse();
                return (out, false);
            }
            if let Some((user, text)) = chat(&v) {
                out.push(ChatMsg { at, user, text });
                if out.len() == want {
                    break;
                }
            }
        }
        buf.truncate(cut);
        carry = buf;
        end = start;
    }
    let more = out.len() == want;
    out.reverse();
    (out, more)
}

/// The jsonl of the project's current (or last) session.
pub fn current(app: &App, project: &str) -> std::io::Result<PathBuf> {
    let real = projects::path(&app.cfg.projects_dir, project)?;
    let id = std::fs::read_to_string(app.paths.state.join("sessions").join(project)).unwrap_or_default();
    Ok(jsonl_dir(&real).join(format!("{}.jsonl", id.trim())))
}

pub fn session_id(file: &Path) -> String {
    file.file_stem().unwrap_or_default().to_string_lossy().into()
}

fn marker(at: u64) -> ChatMsg {
    ChatMsg { at, user: false, text: COMPACTED.into() }
}

/// The session as the chat view knows it: the jsonl id, plus `@offset` of the latest compaction boundary, so a
/// client drops what it holds from before a compaction just as it does after a /clear. The marker line sits at
/// that offset.
pub fn chat_session(file: &Path, boundary: Option<u64>) -> String {
    let id = session_id(file);
    match boundary {
        Some(at) => format!("{id}@{at}"),
        None => id,
    }
}

/// Offset of the latest compaction boundary in the file.
pub fn compacted_at(file: &Path) -> Option<u64> {
    let buf = std::fs::read(file).ok()?;
    let needle = b"\"compact_boundary\"";
    let mut end = buf.len();
    for l in buf.rsplit(|&b| b == b'\n') {
        let start = end - l.len();
        if l.windows(needle.len()).any(|w| w == needle)
            && serde_json::from_slice::<Value>(l).is_ok_and(|v| is_boundary(&v))
        {
            return Some(start as u64);
        }
        end = start.saturating_sub(1);
    }
    None
}

fn post_tokens(boundary: &Value) -> u64 {
    boundary["compactMetadata"]["postTokens"].as_u64().unwrap_or(0)
}

/// Context window tokens from a main chain assistant record's usage.
fn context(v: &Value) -> Option<u64> {
    let u = &v["message"]["usage"];
    (v["type"] == "assistant" && v["isSidechain"] != true && u.is_object()).then(|| {
        ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens", "output_tokens"]
            .iter()
            .filter_map(|k| u[k].as_u64())
            .sum()
    })
}

/// Latest context in the file before `upto`, scanning backwards so a long history stays cheap.
fn seed_context(file: &Path, upto: u64) -> u64 {
    let mut buf = Vec::new();
    if let Ok(f) = std::fs::File::open(file) {
        let _ = f.take(upto).read_to_end(&mut buf);
    }
    buf.rsplit(|&b| b == b'\n')
        .filter_map(|l| serde_json::from_slice(l).ok())
        .find_map(|v| if is_boundary(&v) { Some(post_tokens(&v)) } else { context(&v) })
        .unwrap_or(0)
}

fn jsonl_names(dir: &Path) -> HashSet<String> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str().filter(|n| n.ends_with(".jsonl")).map(Into::into))
        .collect()
}

async fn spawn_claude(
    app: &App,
    name: &str,
    real: &Path,
    dir: &Path,
    saved: Option<String>,
) -> std::io::Result<String> {
    let resume = saved.filter(|id| dir.join(format!("{id}.jsonl")).exists());
    let id = resume.clone().unwrap_or_else(uuid_v4);
    let mut argv = vec![app.cfg.claude.clone()];
    argv.extend(if resume.is_some() { ["--resume".into(), id.clone()] } else { ["--session-id".into(), id.clone()] });
    argv.extend(["--append-system-prompt".into(), app.cfg.voice_prompt.clone()]);
    if app.cfg.remote_control {
        argv.push("--remote-control".into());
    }
    argv.extend(app.cfg.claude_args.iter().cloned());
    app.tmux.kill(name).await;
    app.tmux.new_session(name, real, &login_shell(argv)).await?;
    log!("session.spawn", name = name, id = &id, resume = resume.is_some());
    Ok(id)
}

/// Complete records in the first `cap` bytes of a file.
fn head(file: &Path, cap: u64) -> Vec<Value> {
    let mut buf = Vec::new();
    if let Ok(f) = std::fs::File::open(file) {
        let _ = f.take(cap).read_to_end(&mut buf);
    }
    let end = buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    buf[..end].split(|&b| b == b'\n').filter_map(|l| serde_json::from_slice(l).ok()).collect()
}

/// The Remote Control bridge id stays the same across a /clear in one claude process and differs between processes.
fn bridge(records: &[Value]) -> Option<String> {
    records.iter().find(|v| v["type"] == "bridge-session").and_then(|v| v["bridgeSessionId"].as_str()).map(Into::into)
}

fn is_clear(v: &Value) -> bool {
    match v["type"].as_str() {
        Some("user") => text_of(&v["message"]["content"]).starts_with("<command-name>/clear</command-name>"),
        Some("queue-operation") => text_of(&v["content"]).trim() == "/clear",
        _ => false,
    }
}

fn needle(text: &str) -> String {
    squash(text).chars().take(NEEDLE_CHARS).collect()
}

/// Whether a user record carrying `needle` was written to `file` after `offset`.
fn landed_in(file: &Path, offset: u64, needle: &str) -> bool {
    let mut t = Tail { file: file.into(), offset, partial: Vec::new() };
    t.read()
        .iter()
        .any(|(_, v)| matches!(classify(v), Rec::User(text) | Rec::Queued(text) if squash(&text).contains(needle)))
}

fn working(pane: &str) -> bool {
    pane.to_lowercase().contains("esc to interrupt")
}

struct Held {
    turn: TurnId,
    text: String,
    mark: PathBuf,
    done: oneshot::Sender<Outcome>,
}

struct Session<'a> {
    app: &'a Arc<App>,
    project: &'a str,
    name: String,
    dir: PathBuf,
    id_file: PathBuf,
    tail: Tail,
    known: HashSet<String>,
    held: Vec<Held>,
    pending: Vec<Pending>,
    landed: Option<(TurnId, Instant)>,
    asked: bool,
    blocked: Option<(Instant, bool)>,
    busy: bool,
    stopping: bool,
    expect_clear: bool,
    /// Deadline of the compaction we asked for, until its boundary (or its failure output) lands.
    compacting: Option<Instant>,
    boundary: Option<u64>,
}

async fn run(app: &Arc<App>, project: &str, mut rx: mpsc::UnboundedReceiver<SessionCmd>) -> std::io::Result<()> {
    let real = projects::path(&app.cfg.projects_dir, project)?;
    let dir = jsonl_dir(&real);
    let name = tmux_name(project);
    let id_file = app.paths.state.join("sessions").join(project);
    std::fs::create_dir_all(app.paths.state.join("sessions"))?;
    let saved = std::fs::read_to_string(&id_file).ok().map(|s| s.trim().to_string());
    let adopted = app.tmux.has(&name).await;
    let id = match (adopted, saved) {
        (true, Some(id)) => id,
        (_, saved) => spawn_claude(app, &name, &real, &dir, saved).await?,
    };
    write_atomic(&id_file, id.as_bytes())?;
    let file = dir.join(format!("{id}.jsonl"));
    // After a restart, files written since our own was last touched may come from a /clear while we were down.
    let since = adopted.then(|| mtime(&file));
    let mut known: HashSet<String> =
        jsonl_names(&dir).into_iter().filter(|f| since.is_none_or(|t| mtime(&dir.join(f)) <= t)).collect();
    known.insert(format!("{id}.jsonl"));
    // Offset is taken before anything else can happen: a resumed claude may finish an interrupted reply at once.
    let tail = Tail::new(file);
    app.set_context(project, seed_context(&tail.file, tail.offset));
    let boundary = compacted_at(&tail.file);
    app.set_state(project, SessionState::Idle);
    let mut s = Session {
        app,
        project,
        name,
        dir,
        id_file,
        tail,
        known,
        held: Vec::new(),
        pending: Vec::new(),
        landed: None,
        asked: false,
        blocked: None,
        busy: false,
        stopping: false,
        expect_clear: false,
        compacting: None,
        boundary,
    };
    if !adopted {
        sleep(Duration::from_millis(1500)).await;
        app.tmux.keys(&s.name, &["Down"]).await?;
        app.tmux.keys(&s.name, &["Enter"]).await?;
    }
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    let mut n = 0u64;
    loop {
        tokio::select! {
            cmd = rx.recv() => match cmd {
                Some(SessionCmd::Deliver { turn, text, mark, repaste, done }) => {
                    s.deliver(Held { turn, text, mark, done }, repaste).await?
                }
                // Idle /clear leaves no mark in the old jsonl; the new file is picked up by follow.
                Some(SessionCmd::Clear) => {
                    if s.command("/clear").await? {
                        s.expect_clear = true;
                        app.set_context(project, 0);
                        log!("session.clear", project = project);
                    }
                }
                Some(SessionCmd::Compact) => {
                    if s.compacting.is_none() && s.command("/compact").await? {
                        s.compacting = Some(Instant::now() + COMPACT_TIMEOUT);
                        s.state(SessionState::Busy);
                        log!("session.compact", project = project);
                    }
                }
                Some(SessionCmd::Stop { done }) => {
                    let _ = done.send(());
                    if s.idle(&app.tmux.capture(&s.name).await) {
                        app.tmux.kill(&s.name).await;
                        return Ok(());
                    }
                    if !s.stopping {
                        log!("session.stop_wait", project = project);
                        s.stopping = true;
                        app.set_state(project, SessionState::Stopping);
                    }
                }
                None => return Ok(()),
            },
            _ = tick.tick() => {
                n += 1;
                s.read();
                s.enter_retry().await?;
                for p in s.pending.extract_if(.., |p| p.due < Instant::now()) {
                    let _ = p.done.send(Outcome::Error("turn never appeared in the session".into()));
                }
                s.compact_check();
                if n.is_multiple_of(10) {
                    if !app.tmux.has(&s.name).await {
                        return Ok(());
                    }
                    s.follow()?;
                    let pane = app.tmux.capture(&s.name).await;
                    s.dialog(Dialog::of(&pane)).await?;
                    if s.stopping && s.idle(&pane) {
                        log!("session.stop", project = project);
                        app.tmux.kill(&s.name).await;
                        return Ok(());
                    }
                }
            }
        }
    }
}

fn mtime(f: &Path) -> std::time::SystemTime {
    std::fs::metadata(f).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH)
}

impl Session<'_> {
    fn state(&self, s: SessionState) {
        let s = match s {
            _ if self.stopping => SessionState::Stopping,
            SessionState::Idle if self.compacting.is_some() => SessionState::Busy,
            s => s,
        };
        self.app.set_state(self.project, s);
    }

    fn idle(&self, pane: &str) -> bool {
        !self.busy && self.compacting.is_none() && self.held.is_empty() && self.pending.is_empty() && !working(pane)
    }

    /// Types a slash command, under the same rule as a held turn: only onto claude's own input box, never into a
    /// menu or an unknown popup, where its Enter could answer a permission prompt.
    async fn command(&self, cmd: &str) -> std::io::Result<bool> {
        let tmux = &self.app.tmux;
        if Dialog::of(&tmux.capture(&self.name).await) != Dialog::None {
            log!("session.cmd_blocked", project = self.project, cmd = cmd);
            let message = format!(
                "{}: Claude is showing a popup, open the terminal to clear it, then try {cmd} again.",
                self.project
            );
            self.app.broadcast(ServerMsg::Error { message });
            return Ok(false);
        }
        tmux.literal(&self.name, cmd).await?;
        sleep(ENTER_DELAY).await;
        tmux.keys(&self.name, &["Enter"]).await?;
        Ok(true)
    }

    /// A /compact sent while claude works is queued behind the turn, so its clock only runs once claude is idle.
    fn compact_check(&mut self) {
        let Some(due) = self.compacting else { return };
        if self.busy {
            self.compacting = Some(Instant::now() + COMPACT_TIMEOUT);
        } else if due < Instant::now() {
            self.compact_failed("it never finished".into());
        }
    }

    fn compact_failed(&mut self, why: String) {
        self.compacting = None;
        log!("session.compact_fail", project = self.project, why = &why);
        self.app.broadcast(ServerMsg::Error { message: format!("{}: compaction failed: {why}", self.project) });
        self.state(if self.busy { SessionState::Busy } else { SessionState::Idle });
    }

    async fn deliver(&mut self, h: Held, repaste: bool) -> std::io::Result<()> {
        let mark = std::fs::read_to_string(&h.mark).ok();
        if let Some((file, offset)) = mark.as_deref().and_then(|m| m.split_once('\n')) {
            let needle = needle(&h.text);
            if landed_in(&self.dir.join(file), offset.trim().parse().unwrap_or(0), &needle) {
                log!("turn.landed", id = h.turn, earlier = true);
                let _ = h.done.send(Outcome::Landed);
                return Ok(());
            }
            if !repaste {
                log!("turn.rewait", id = h.turn);
                self.wait(h.turn, needle, h.done);
                return Ok(());
            }
        }
        self.held.push(h);
        if let Some((_, told)) = &mut self.blocked {
            *told = false;
        }
        let pane = self.app.tmux.capture(&self.name).await;
        self.dialog(Dialog::of(&pane)).await
    }

    fn confirm(&mut self, text: &str) {
        let text = squash(text);
        if let Some(i) = self.pending.iter().position(|p| text.contains(&p.needle)) {
            let p = self.pending.remove(i);
            log!("turn.landed", id = p.turn, ms = p.at.elapsed().as_millis());
            let _ = p.done.send(Outcome::Landed);
            self.landed = Some((p.turn, Instant::now()));
        }
    }

    fn wait(&mut self, turn: TurnId, needle: String, done: oneshot::Sender<Outcome>) {
        let at = Instant::now();
        self.pending.push(Pending {
            turn,
            needle,
            done,
            at,
            due: at + Duration::from_secs(self.app.cfg.land_timeout_secs),
            retried: false,
        });
    }

    /// Held turns are pasted only onto a plain prompt: a paste into a menu answers it, and a permission menu
    /// answered by a stray Enter runs a tool nobody approved.
    async fn paste_held(&mut self) -> std::io::Result<()> {
        let tmux = &self.app.tmux;
        for h in std::mem::take(&mut self.held) {
            let sent = async {
                tmux.paste(&self.name, &h.text).await?;
                let mark = format!(
                    "{}\n{}",
                    self.tail.file.file_name().unwrap_or_default().to_string_lossy(),
                    self.tail.offset
                );
                write_atomic(&h.mark, mark.as_bytes())?;
                sleep(ENTER_DELAY).await;
                tmux.keys(&self.name, &["Enter"]).await
            };
            match sent.await {
                Ok(()) => self.wait(h.turn, needle(&h.text), h.done),
                Err(e) => drop(h.done.send(Outcome::Error(e.to_string()))),
            }
        }
        Ok(())
    }

    async fn dialog(&mut self, d: Dialog) -> std::io::Result<()> {
        let tmux = &self.app.tmux;
        if d != Dialog::None {
            // Time spent in a menu (often the user being slow to answer a prompt) does not count toward landing.
            for p in &mut self.pending {
                p.due += CHECK;
            }
        }
        match d {
            Dialog::Permission if !self.asked => {
                self.asked = true;
                log!("session.permission", project = self.project, held = self.held.len());
                self.app.broadcast(ServerMsg::NeedsPermission { project: self.project.into() });
            }
            Dialog::Banner => {
                log!("session.dialog", project = self.project, action = "close");
                tmux.keys(&self.name, &["Enter"]).await?;
            }
            Dialog::Other => {
                log!("session.dialog", project = self.project, action = "dismiss");
                tmux.keys(&self.name, &["Escape"]).await?;
            }
            Dialog::None if !self.held.is_empty() => self.paste_held().await?,
            Dialog::Blocked => self.report_blocked(),
            _ => {}
        }
        if d != Dialog::Permission {
            self.asked = false;
        }
        if d != Dialog::Blocked {
            self.blocked = None;
        }
        Ok(())
    }

    /// An unknown popup may be a permission prompt, so it is never dismissed: held turns wait for the user to clear
    /// it in the terminal, with no time limit.
    fn report_blocked(&mut self) {
        let (since, told) = self.blocked.get_or_insert((Instant::now(), false));
        if self.held.is_empty() || *told || since.elapsed() < BLOCKED_GRACE {
            return;
        }
        *told = true;
        log!("session.blocked", project = self.project, held = self.held.len());
        let message = format!(
            "{}: Claude is showing a popup, open the terminal to clear it. Your turn is held and goes in once it is gone.",
            self.project
        );
        self.app.broadcast(ServerMsg::Error { message });
    }

    async fn enter_retry(&mut self) -> std::io::Result<()> {
        if !self.pending.iter().any(|p| !p.retried && p.at.elapsed() > ENTER_RETRY) {
            return Ok(());
        }
        if Dialog::of(&self.app.tmux.capture(&self.name).await) != Dialog::None {
            return Ok(());
        }
        for p in self.pending.iter_mut().filter(|p| !p.retried && p.at.elapsed() > ENTER_RETRY) {
            p.retried = true;
            log!("turn.enter_retry", id = p.turn);
        }
        self.app.tmux.keys(&self.name, &["Enter"]).await
    }

    fn read(&mut self) {
        for (at, v) in self.tail.read() {
            if is_boundary(&v) {
                self.boundary = Some(at);
                let post = post_tokens(&v);
                log!(
                    "session.compacted",
                    project = self.project,
                    trigger = v["compactMetadata"]["trigger"].as_str().unwrap_or("?"),
                    post = post
                );
                self.app.set_context(self.project, post);
                let session = chat_session(&self.tail.file, self.boundary);
                self.app.broadcast(ServerMsg::Chat { project: self.project.into(), session, message: marker(at) });
                self.compacting = None;
                self.state(if self.busy { SessionState::Busy } else { SessionState::Idle });
            }
            if self.compacting.is_some()
                && let Some(out) = command_output(&v)
                && !out.starts_with(COMPACTED)
            {
                self.compact_failed(out);
            }
            if let Some((user, text)) = chat(&v) {
                let (project, session) = (self.project.into(), chat_session(&self.tail.file, self.boundary));
                self.app.broadcast(ServerMsg::Chat { project, session, message: ChatMsg { at, user, text } });
            }
            if let Some(tokens) = context(&v) {
                self.app.set_context(self.project, tokens);
            }
            if is_clear(&v) {
                self.expect_clear = true;
            }
            match classify(&v) {
                Rec::Queued(text) => self.confirm(&text),
                Rec::User(text) => {
                    self.confirm(&text);
                    self.busy = true;
                    self.state(SessionState::Busy);
                }
                Rec::Assistant(text) if !text.trim().is_empty() => {
                    if let Some((turn, at)) = self.landed.take() {
                        log!("turn.claude", id = turn, first_reply_ms = at.elapsed().as_millis());
                    }
                    self.busy = true;
                    self.state(SessionState::Busy);
                    self.app.speak(self.project, text);
                }
                Rec::Synthetic(text) if !text.trim().is_empty() => self.app.speak(self.project, text),
                Rec::ApiError(text) => {
                    self.busy = false;
                    self.state(SessionState::Idle);
                    if !text.trim().is_empty() {
                        self.app.speak(self.project, text);
                    }
                }
                Rec::TurnEnd => {
                    self.busy = false;
                    self.state(SessionState::Idle);
                }
                _ => {}
            }
        }
    }

    /// Moves to a new jsonl only when it is this claude's own after a /clear: the new file opens with the /clear
    /// command record, and either we asked for the clear (our command, or a queued /clear in our file) or it
    /// carries our Remote Control bridge id. A claude started elsewhere in the same repo is ignored.
    fn follow(&mut self) -> std::io::Result<()> {
        let mut fresh: Vec<String> = jsonl_names(&self.dir).into_iter().filter(|f| !self.known.contains(f)).collect();
        fresh.sort_by_key(|f| mtime(&self.dir.join(f)));
        for f in fresh {
            let records = head(&self.dir.join(&f), HEAD_BYTES);
            let ours = if records.iter().any(is_clear) {
                self.expect_clear
                    || bridge(&records).is_some_and(|b| bridge(&head(&self.tail.file, HEAD_BYTES)) == Some(b))
            } else if records.len() >= HEAD_RECORDS {
                false
            } else {
                continue;
            };
            self.known.insert(f.clone());
            if !ours {
                log!("session.ignore", project = self.project, file = &f);
                continue;
            }
            log!("session.follow", project = self.project, file = &f);
            self.tail = Tail { file: self.dir.join(&f), offset: 0, partial: Vec::new() };
            self.expect_clear = false;
            self.boundary = None;
            self.app.set_context(self.project, 0);
            write_atomic(&self.id_file, f.trim_end_matches(".jsonl").as_bytes())?;
            break;
        }
        Ok(())
    }
}

/// Runs claude through the user's login shell, so a session sees the same PATH and environment as a terminal
/// instead of the bare one a systemd service gets. The arguments pass through untouched, never re-quoted.
fn login_shell(argv: Vec<String>) -> Vec<String> {
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
    let (script, name) = if shell.ends_with("fish") { ("exec $argv", None) } else { ("exec \"$@\"", Some("sh")) };
    let mut out = vec![shell, "-l".into(), "-c".into(), script.into()];
    out.extend(name.map(Into::into));
    out.extend(argv);
    out
}
