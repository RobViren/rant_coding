use crate::app::{App, Outbox};
use crate::config::write_atomic;
use crate::engine::AsrCmd;
use crate::session::SessionCmd;
use soapbox_proto::{Outcome, ServerMsg, TurnId, pcm_f32};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// End's `at` is when it arrived, so Ends queued behind a failed attempt get its outcome instead of retrying.
/// A typed turn is an End with `text` and no chunks.
pub enum TurnCmd {
    Chunk { index: u32, rate: u32, pcm: Vec<u8>, to: Outbox },
    End { chunks: u32, at: Instant, to: Outbox, text: Option<String> },
    Cancel { to: Outbox },
}

const MISFIRE_DBFS: f64 = -70.0;
const DONE_LINGER: Duration = Duration::from_secs(600);

/// Chunks are staged on disk under the state dir, so a turn survives server restarts until it has a final outcome.
/// An Error is not final: the chunks, transcript (`text`) and paste record (`pasted`) stay, and `failed` marks that
/// a resent End may paste again once the jsonl shows the earlier paste never landed.
struct Turn {
    app: Arc<App>,
    id: TurnId,
    project: String,
    dir: PathBuf,
    staged: BTreeSet<u32>,
    rate: u32,
    fed: u32,
    energy: f64,
    samples: u64,
    outcome: Option<Outcome>,
    text: Option<String>,
    failed: Option<(Instant, Outcome)>,
}

pub fn spawn(app: Arc<App>, id: TurnId, project: String) -> mpsc::UnboundedSender<TurnCmd> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(app, id, project, rx));
    tx
}

fn encode(o: &Outcome) -> String {
    match o {
        Outcome::Landed => "landed".into(),
        Outcome::Misfire => "misfire".into(),
        Outcome::Cancelled => "cancelled".into(),
        Outcome::Error(e) => format!("error {e}"),
    }
}

fn decode(s: &str) -> Outcome {
    match s {
        "landed" => Outcome::Landed,
        "misfire" => Outcome::Misfire,
        "cancelled" => Outcome::Cancelled,
        e => Outcome::Error(e.trim_start_matches("error ").into()),
    }
}

async fn run(app: Arc<App>, id: TurnId, project: String, mut rx: mpsc::UnboundedReceiver<TurnCmd>) {
    let dir = app.paths.state.join("turns").join(id.to_string());
    let mut t = Turn {
        app,
        id,
        project,
        dir,
        staged: BTreeSet::new(),
        rate: 0,
        fed: 0,
        energy: 0.0,
        samples: 0,
        outcome: None,
        text: None,
        failed: None,
    };
    if let Err(e) = t.load() {
        log!("turn.err", id = id, err = e);
    }
    let partial = Duration::from_secs(t.app.cfg.partial_turn_hours * 3600);
    loop {
        let idle = if t.outcome.is_some() { DONE_LINGER } else { partial };
        match tokio::time::timeout(idle, rx.recv()).await {
            Ok(Some(cmd)) => t.handle(cmd).await,
            _ if t.app.turn_exit(id, &rx) => break,
            _ => {}
        }
    }
    if t.outcome.is_none() {
        let _ = t.app.engines.asr.send(AsrCmd::Drop { turn: id });
        log!("turn.expire", id = id, project = &t.project, staged = t.staged.len());
        let _ = std::fs::remove_dir_all(&t.dir);
    }
}

impl Turn {
    fn chunk_path(&self, i: u32) -> PathBuf {
        self.dir.join(format!("{i:06}.pcm"))
    }

    fn load(&mut self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        if let Ok(o) = std::fs::read_to_string(self.dir.join("outcome")) {
            self.outcome = Some(decode(&o));
            return Ok(());
        }
        match std::fs::read_to_string(self.dir.join("project")) {
            Ok(p) => self.project = p,
            Err(_) => write_atomic(&self.dir.join("project"), self.project.as_bytes())?,
        }
        self.text = std::fs::read_to_string(self.dir.join("text")).ok();
        self.rate = std::fs::read_to_string(self.dir.join("rate")).ok().and_then(|r| r.parse().ok()).unwrap_or(0);
        for e in std::fs::read_dir(&self.dir)?.flatten() {
            let name = e.file_name();
            if let Some(i) = name.to_str().and_then(|n| n.strip_suffix(".pcm")).and_then(|n| n.parse().ok()) {
                self.staged.insert(i);
            }
        }
        if self.text.is_none() {
            self.feed();
        }
        Ok(())
    }

    fn send(to: &Outbox, msg: ServerMsg) {
        let _ = to.send(Arc::new(msg));
    }

    async fn handle(&mut self, cmd: TurnCmd) {
        let id = self.id;
        if let TurnCmd::End { text: Some(t), .. } = &cmd
            && self.outcome.is_none()
            && self.text.is_none()
        {
            let _ = write_atomic(&self.dir.join("text"), t.trim().as_bytes());
            self.text = Some(t.trim().into());
        }
        match cmd {
            TurnCmd::Chunk { to, .. } if self.outcome == Some(Outcome::Cancelled) => {
                Self::send(&to, ServerMsg::Turn { turn: id, outcome: Outcome::Cancelled })
            }
            TurnCmd::Chunk { index, to, .. } if self.outcome.is_some() || self.text.is_some() => {
                Self::send(&to, ServerMsg::ChunkAck { turn: id, index })
            }
            TurnCmd::Chunk { index, rate, pcm, to } => {
                if self.rate == 0 {
                    self.rate = rate;
                    let _ = write_atomic(&self.dir.join("rate"), rate.to_string().as_bytes());
                }
                if rate != self.rate {
                    return Self::send(&to, ServerMsg::Error { message: format!("turn {id}: rate changed mid turn") });
                }
                if !self.staged.contains(&index) {
                    if let Err(e) = write_atomic(&self.chunk_path(index), &pcm) {
                        return Self::send(
                            &to,
                            ServerMsg::Error { message: format!("turn {id}: staging failed: {e}") },
                        );
                    }
                    self.staged.insert(index);
                }
                Self::send(&to, ServerMsg::ChunkAck { turn: id, index });
                self.feed();
            }
            TurnCmd::End { to, .. } | TurnCmd::Cancel { to } if self.outcome.is_some() => {
                Self::send(&to, ServerMsg::Turn { turn: id, outcome: self.outcome.clone().unwrap() })
            }
            TurnCmd::End { at, to, .. } if self.failed.as_ref().is_some_and(|(t, _)| at < *t) => {
                Self::send(&to, ServerMsg::Turn { turn: id, outcome: self.failed.clone().unwrap().1 })
            }
            TurnCmd::End { chunks, to, .. } => {
                let missing: Vec<u32> = (0..chunks).filter(|i| !self.staged.contains(i)).collect();
                if self.text.is_none() && !missing.is_empty() {
                    return Self::send(&to, ServerMsg::Missing { turn: id, indices: missing });
                }
                let o = self.submit(chunks).await;
                self.finish(o);
            }
            TurnCmd::Cancel { .. } => {
                let _ = self.app.engines.asr.send(AsrCmd::Drop { turn: id });
                log!("turn.cancel", id = id, project = &self.project);
                self.finish(Outcome::Cancelled);
            }
        }
    }

    /// Streams staged chunks to ASR strictly in index order; out of order chunks wait on disk for the gap.
    fn feed(&mut self) {
        while self.staged.contains(&self.fed) {
            let Ok(bytes) = std::fs::read(self.chunk_path(self.fed)) else { return };
            let pcm = pcm_f32(&bytes);
            self.energy += pcm.iter().map(|s| (*s as f64).powi(2)).sum::<f64>();
            self.samples += pcm.len() as u64;
            let _ = self.app.engines.asr.send(AsrCmd::Push { turn: self.id, rate: self.rate, pcm });
            self.fed += 1;
        }
    }

    async fn submit(&mut self, chunks: u32) -> Outcome {
        let t0 = Instant::now();
        let dbfs = 10.0 * (self.energy / self.samples.max(1) as f64 + 1e-12).log10();
        let text = match self.text.clone() {
            Some(text) => text,
            None => {
                let (done, text) = oneshot::channel();
                let _ = self.app.engines.asr.send(AsrCmd::Finish { turn: self.id, done });
                let text = text.await.unwrap_or_default().trim().to_string();
                let _ = write_atomic(&self.dir.join("text"), text.as_bytes());
                self.text = Some(text.clone());
                text
            }
        };
        let asr_ms = t0.elapsed().as_millis();
        let fresh = self.samples > 0;
        let outcome = if fresh && dbfs < MISFIRE_DBFS || chunks > 0 && text.chars().count() < 2 {
            Outcome::Misfire
        } else {
            let (done, wait) = oneshot::channel();
            let mark = self.dir.join("pasted");
            let repaste = self.dir.join("failed").exists();
            let sent = self.app.session(&self.project).send(SessionCmd::Deliver {
                turn: self.id,
                text: text.clone(),
                mark,
                repaste,
                done,
            });
            match sent {
                Ok(()) => wait.await.unwrap_or_else(|_| Outcome::Error("session ended".into())),
                Err(_) => Outcome::Error("session not running".into()),
            }
        };
        let audio_s = self.samples as f64 / self.rate.max(1) as f64;
        log!(
            "turn",
            id = self.id,
            project = &self.project,
            chunks = chunks,
            audio_s = format!("{audio_s:.1}"),
            dbfs = format!("{dbfs:.0}"),
            asr_tail_ms = asr_ms,
            land_ms = t0.elapsed().as_millis() - asr_ms,
            outcome = encode(&outcome),
            words = text.split_whitespace().count()
        );
        outcome
    }

    fn finish(&mut self, o: Outcome) {
        self.app.broadcast(ServerMsg::Turn { turn: self.id, outcome: o.clone() });
        if let Outcome::Error(e) = &o {
            let _ = write_atomic(&self.dir.join("failed"), e.as_bytes());
            self.failed = Some((Instant::now(), o));
            return;
        }
        let _ = write_atomic(&self.dir.join("outcome"), encode(&o).as_bytes());
        let files: Vec<PathBuf> = std::mem::take(&mut self.staged).into_iter().map(|i| self.chunk_path(i)).collect();
        let keep = self.app.cfg.audio_dir.clone();
        if o == Outcome::Landed && !keep.as_os_str().is_empty() && !files.is_empty() {
            let (id, project, rate) = (self.id, self.project.clone(), self.rate);
            tokio::task::spawn_blocking(move || {
                match crate::archive::save(&keep, &project, id, rate, files.clone()) {
                    Ok(path) => log!("turn.audio", id = id, file = path.display()),
                    Err(e) => log!("turn.audio_failed", id = id, error = e),
                }
                files.iter().for_each(|f| drop(std::fs::remove_file(f)));
            });
        } else {
            files.iter().for_each(|f| drop(std::fs::remove_file(f)));
        }
        self.outcome = Some(o);
    }
}
