use crate::config::{Config, Paths};
use crate::engine::{Engines, TTS_RATE, TtsJob, TtsOut};
use crate::groups::Groups;
use crate::pair::Keys;
use crate::projects;
use crate::session::{self, SessionCmd};
use crate::tmux::Tmux;
use crate::turn::{self, TurnCmd};
use soapbox_proto::{Group, GroupId, PendingTurn, Project, ReplyId, ReplyInfo, ServerMsg, SessionState, TurnId, pcm16};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, mpsc, oneshot};

pub type Outbox = mpsc::UnboundedSender<Arc<ServerMsg>>;

/// Per project.
const KEEP_REPLIES: usize = 8;
/// Marker file under XDG state: reply speech is off while it exists.
const SPEECH_OFF: &str = "speech-off";

struct Reply {
    info: ReplyInfo,
    started: Instant,
    frames: Vec<Arc<ServerMsg>>,
}

pub struct App {
    pub cfg: Config,
    pub paths: Paths,
    pub keys: Keys,
    pub engines: Engines,
    pub tmux: Tmux,
    pub events: broadcast::Sender<Arc<ServerMsg>>,
    turns: Mutex<HashMap<TurnId, mpsc::UnboundedSender<TurnCmd>>>,
    sessions: Mutex<HashMap<String, mpsc::UnboundedSender<SessionCmd>>>,
    states: Mutex<HashMap<String, (SessionState, u64)>>,
    replies: Mutex<VecDeque<Reply>>,
    groups: Mutex<Groups>,
    next_reply: AtomicU64,
    speech: AtomicBool,
}

impl App {
    pub fn new(cfg: Config, paths: Paths, keys: Keys, engines: Engines) -> Arc<App> {
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        let groups = Mutex::new(Groups::load(paths.data.join("groups.toml")));
        let speech = AtomicBool::new(!paths.state.join(SPEECH_OFF).exists());
        Arc::new(App {
            groups,
            tmux: Tmux { socket: cfg.tmux_socket.clone() },
            cfg,
            paths,
            keys,
            engines,
            events: broadcast::channel(256).0,
            turns: Mutex::default(),
            sessions: Mutex::default(),
            states: Mutex::default(),
            replies: Mutex::default(),
            next_reply: AtomicU64::new(now_ms),
            speech,
        })
    }

    pub fn broadcast(&self, msg: ServerMsg) {
        let _ = self.events.send(Arc::new(msg));
    }

    fn fill(&self, p: &mut Project) {
        (p.session, p.context) =
            self.states.lock().unwrap().get(&p.name).copied().unwrap_or((SessionState::Stopped, 0));
        let groups = self.groups.lock().unwrap();
        p.group = groups.of(&p.name);
        p.archived = groups.archived.contains(&p.name);
    }

    fn groups_changed(&self) {
        let list = self.groups.lock().unwrap().list.clone();
        self.broadcast(ServerMsg::Groups(list));
    }

    pub fn save_group(&self, group: Group) -> std::io::Result<()> {
        self.groups.lock().unwrap().put(group)?;
        self.groups_changed();
        Ok(())
    }

    pub fn delete_group(&self, id: GroupId) -> std::io::Result<()> {
        let moved = self.groups.lock().unwrap().delete(id)?;
        self.groups_changed();
        moved.iter().for_each(|p| self.project_changed(p));
        Ok(())
    }

    pub fn move_project(&self, project: &str, id: GroupId) -> std::io::Result<()> {
        self.groups.lock().unwrap().assign(project, id)?;
        self.project_changed(project);
        Ok(())
    }

    pub fn archive_project(&self, project: &str, archived: bool) -> std::io::Result<()> {
        projects::path(&self.cfg.projects_dir, project)?;
        self.groups.lock().unwrap().set_archived(&[project.into()], archived)?;
        self.project_changed(project);
        Ok(())
    }

    pub fn migrate_old_archive(&self) -> std::io::Result<()> {
        let moved = projects::migrate_old_archive(&self.cfg.projects_dir);
        if !moved.is_empty() {
            log!("archive.migrated", names = moved.join(","));
            self.groups.lock().unwrap().set_archived(&moved, true)?;
        }
        Ok(())
    }

    /// Clear or Compact for a running session.
    pub fn session_cmd(&self, project: &str, cmd: SessionCmd) -> std::io::Result<()> {
        let tx = self.sessions.lock().unwrap().get(project).cloned();
        tx.and_then(|tx| tx.send(cmd).ok())
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotConnected, "session not running"))
    }

    fn update(&self, name: &str, f: impl FnOnce(&mut (SessionState, u64))) {
        let mut map = self.states.lock().unwrap();
        let live = map.entry(name.into()).or_insert((SessionState::Stopped, 0));
        let old = *live;
        f(live);
        let changed = old != *live;
        drop(map);
        if changed {
            self.project_changed(name);
        }
    }

    pub fn set_state(&self, name: &str, s: SessionState) {
        self.update(name, |l| l.0 = s);
    }

    pub fn set_context(&self, name: &str, tokens: u64) {
        self.update(name, |l| l.1 = tokens);
    }

    pub fn project_changed(&self, name: &str) {
        if let Some(mut p) = projects::get(&self.cfg.projects_dir, name) {
            self.fill(&mut p);
            self.broadcast(ServerMsg::Project(p));
        }
    }

    /// Projects symlinked or removed by hand show up without a restart.
    pub async fn watch_projects(self: Arc<Self>) {
        let names = |root: &std::path::Path| {
            let mut v: Vec<String> = projects::list(root).into_iter().map(|p| p.name).collect();
            v.sort();
            v
        };
        let mut seen = names(&self.cfg.projects_dir);
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            let now = names(&self.cfg.projects_dir);
            if now != seen {
                log!("projects.changed", n = now.len());
                self.broadcast(self.snapshot());
                seen = now;
            }
        }
    }

    pub fn snapshot(&self) -> ServerMsg {
        let projects: Vec<Project> = projects::list(&self.cfg.projects_dir)
            .into_iter()
            .map(|mut p| {
                self.fill(&mut p);
                p
            })
            .collect();
        let replies = self.replies.lock().unwrap().iter().map(|r| r.info.clone()).collect();
        let groups = self.groups.lock().unwrap().list.clone();
        ServerMsg::Snapshot { projects, groups, pending: self.pending_turns(), replies }
    }

    fn pending_turns(&self) -> Vec<PendingTurn> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(self.paths.state.join("turns")).into_iter().flatten().flatten() {
            let d = e.path();
            if d.join("outcome").exists() {
                continue;
            }
            let (Some(turn), Ok(project)) =
                (e.file_name().to_str().and_then(|s| s.parse().ok()), std::fs::read_to_string(d.join("project")))
            else {
                continue;
            };
            let staged = std::fs::read_dir(&d)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|f| f.path().extension().is_some_and(|x| x == "pcm"))
                .count() as u32;
            out.push(PendingTurn { turn, project, staged });
        }
        out
    }

    /// Routes to the turn's single worker, spawning it if needed. Sends happen under the map lock and a worker
    /// only removes itself under that lock with an empty queue, so no command is lost and no turn gets two workers.
    pub fn turn(self: &Arc<Self>, turn: TurnId, project: &str, cmd: TurnCmd) {
        let mut map = self.turns.lock().unwrap();
        let tx = map.entry(turn).or_insert_with(|| turn::spawn(self.clone(), turn, project.into()));
        if let Err(e) = tx.send(cmd) {
            let fresh = turn::spawn(self.clone(), turn, project.into());
            let _ = fresh.send(e.0);
            map.insert(turn, fresh);
        }
    }

    pub fn turn_exit(&self, turn: TurnId, rx: &mpsc::UnboundedReceiver<TurnCmd>) -> bool {
        let mut map = self.turns.lock().unwrap();
        if !rx.is_empty() {
            return false;
        }
        map.remove(&turn);
        true
    }

    pub fn session(self: &Arc<Self>, project: &str) -> mpsc::UnboundedSender<SessionCmd> {
        let mut map = self.sessions.lock().unwrap();
        if let Some(tx) = map.get(project)
            && !tx.is_closed()
        {
            return tx.clone();
        }
        let tx = session::spawn(self.clone(), project.into());
        map.insert(project.into(), tx.clone());
        tx
    }

    pub fn session_ended(&self, project: &str) {
        let mut map = self.sessions.lock().unwrap();
        if map.get(project).is_some_and(|t| t.is_closed()) {
            map.remove(project);
        }
        drop(map);
        self.set_state(project, SessionState::Stopped);
    }

    pub async fn stop_session(&self, project: &str) {
        let tx = self.sessions.lock().unwrap().get(project).cloned();
        if let Some(tx) = tx {
            let (done, wait) = oneshot::channel();
            if tx.send(SessionCmd::Stop { done }).is_ok() {
                let _ = wait.await;
            }
        }
    }

    /// Picks up claude sessions still running in tmux from before a server restart.
    pub async fn adopt_sessions(self: &Arc<Self>) {
        let live = self.tmux.sessions().await;
        for mut p in projects::list(&self.cfg.projects_dir) {
            self.fill(&mut p);
            if !p.archived && live.contains(&session::tmux_name(&p.name)) {
                self.session(&p.name);
            }
        }
    }

    pub fn speech(&self) -> bool {
        self.speech.load(Ordering::Relaxed)
    }

    pub fn set_speech(&self, on: bool) -> std::io::Result<()> {
        let marker = self.paths.state.join(SPEECH_OFF);
        match (on, std::fs::exists(&marker)?) {
            (true, true) => std::fs::remove_file(&marker)?,
            (false, false) => std::fs::write(&marker, "")?,
            _ => {}
        }
        self.speech.store(on, Ordering::Relaxed);
        log!("speech", on = on);
        self.broadcast(ServerMsg::Speech { on });
        Ok(())
    }

    pub fn speak(&self, project: &str, text: String) {
        if !self.speech() {
            return;
        }
        let reply = self.next_reply.fetch_add(1, Ordering::Relaxed);
        let info = ReplyInfo { reply, project: project.into(), text: text.clone() };
        let mut cache = self.replies.lock().unwrap();
        cache.push_back(Reply { info, started: Instant::now(), frames: Vec::new() });
        if cache.iter().filter(|r| r.info.project == project).count() > KEEP_REPLIES
            && let Some(i) = cache.iter().position(|r| r.info.project == project)
        {
            cache.remove(i);
        }
        let _ = self.engines.tts.send(TtsJob { reply, text });
    }

    pub async fn forward_tts(self: Arc<Self>, mut rx: mpsc::UnboundedReceiver<TtsOut>) {
        while let Some(out) = rx.recv().await {
            let mut cache = self.replies.lock().unwrap();
            let (reply, msg) = match out {
                TtsOut::Chunk { reply, index, pcm } => {
                    let Some(r) = cache.iter().find(|r| r.info.reply == reply) else { continue };
                    let text = if index == 0 { r.info.text.clone() } else { String::new() };
                    let project = r.info.project.clone();
                    (
                        reply,
                        ServerMsg::ReplyAudio { reply, project, index, text, rate: TTS_RATE as u32, pcm: pcm16(&pcm) },
                    )
                }
                TtsOut::Done { reply, chunks } => (reply, ServerMsg::ReplyDone { reply, chunks }),
            };
            let msg = Arc::new(msg);
            if let Some(r) = cache.iter_mut().find(|r| r.info.reply == reply) {
                r.frames.push(msg.clone());
                if let ServerMsg::ReplyDone { chunks, .. } = *msg {
                    log!(
                        "reply",
                        id = reply,
                        project = &r.info.project,
                        chunks = chunks,
                        tts_ms = r.started.elapsed().as_millis()
                    );
                }
            }
            drop(cache);
            let _ = self.events.send(msg);
        }
    }

    pub fn replay(&self, pick: impl Fn(ReplyId) -> bool, to: &Outbox) {
        for r in self.replies.lock().unwrap().iter().filter(|r| pick(r.info.reply)) {
            for f in &r.frames {
                let _ = to.send(f.clone());
            }
        }
    }

    pub fn client_log(&self, lines: &[String]) {
        let f = std::fs::OpenOptions::new().create(true).append(true).open(self.paths.state.join("client.log"));
        if let Ok(mut f) = f {
            let _ = f.write_all(lines.iter().map(|l| format!("{l}\n")).collect::<String>().as_bytes());
        }
    }

    /// Drops finished turn dirs older than a day; unfinished ones are left for their worker's own expiry.
    pub fn gc_turns(&self) {
        let day = Duration::from_secs(86400);
        for e in std::fs::read_dir(self.paths.state.join("turns")).into_iter().flatten().flatten() {
            let old = std::fs::metadata(e.path().join("outcome"))
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().unwrap_or_default() > day);
            if old {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}
