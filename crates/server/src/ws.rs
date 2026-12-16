use crate::app::{App, Outbox};
use crate::projects;
use crate::session::{self, SessionCmd};
use crate::turn::TurnCmd;
use anyhow::{bail, ensure};
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use soapbox_proto::{Channel, ClientMsg, Mode, Outcome, Responder, ServerMsg, hex};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};

const HISTORY_PAGE: usize = 30;

pub async fn upgrade(ws: WebSocketUpgrade, State(app): State<Arc<App>>) -> Response {
    ws.max_message_size(1 << 20).on_upgrade(move |s| async move {
        if let Err(e) = conn(app, s).await {
            log!("conn.end", err = e);
        }
    })
}

async fn send(ws: &mut WebSocket, ch: &mut Channel, msg: &ServerMsg) -> anyhow::Result<()> {
    for frame in ch.seal(msg)? {
        ws.send(Message::Binary(frame.into())).await?;
    }
    Ok(())
}

async fn conn(app: Arc<App>, mut ws: WebSocket) -> anyhow::Result<()> {
    let first = match tokio::time::timeout(Duration::from_secs(10), ws.recv()).await {
        Ok(Some(Ok(Message::Binary(b)))) => b,
        _ => bail!("no handshake"),
    };
    let r = Responder::read(&app.keys.me, &first, Some(&app.keys.secret()))?;
    let client = hex(&r.remote[..4]);
    match r.mode {
        Mode::Paired => ensure!(app.keys.is_client(&r.remote), "unknown client {client}"),
        Mode::Pairing => app.keys.add_client(r.remote)?,
    }
    let mode = r.mode;
    let (reply, mut ch) = r.accept()?;
    ws.send(Message::Binary(reply.into())).await?;
    let mut events = app.events.subscribe();
    send(&mut ws, &mut ch, &app.snapshot()).await?;
    log!("conn", client = &client, mode = format!("{mode:?}"));
    let (out_tx, mut out_rx) = mpsc::unbounded_channel();
    let (mut chat, mut speech) = (false, false);
    let mut keepalive = tokio::time::interval(Duration::from_secs(15));
    loop {
        tokio::select! {
            m = ws.recv() => match m {
                Some(Ok(Message::Binary(b))) => {
                    if let Some(msg) = ch.open::<ClientMsg>(&b)? {
                        chat |= matches!(msg, ClientMsg::History { .. });
                        speech |= matches!(msg, ClientMsg::Speech { .. });
                        handle(&app, msg, &out_tx).await;
                    }
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => return Ok(()),
                _ => {}
            },
            Some(m) = out_rx.recv() => send(&mut ws, &mut ch, &m).await?,
            e = events.recv() => match e {
                Ok(m) => match *m {
                    ServerMsg::Chat { .. } if !chat => {}
                    ServerMsg::Speech { .. } if !speech => {}
                    _ => send(&mut ws, &mut ch, &m).await?,
                },
                Err(broadcast::error::RecvError::Lagged(n)) => bail!("client {client} lagged {n}, resync"),
                Err(broadcast::error::RecvError::Closed) => return Ok(()),
            },
            _ = keepalive.tick() => send(&mut ws, &mut ch, &ServerMsg::Keepalive).await?,
        }
    }
}

async fn handle(app: &Arc<App>, msg: ClientMsg, to: &Outbox) {
    let root = &app.cfg.projects_dir;
    let reply = |m: ServerMsg| drop(to.send(Arc::new(m)));
    let fail = |e: std::io::Error| reply(ServerMsg::Error { message: e.to_string() });
    match msg {
        ClientMsg::CreateProject { name } => match projects::create(root, &name) {
            Ok(()) => app.project_changed(&name),
            Err(e) => fail(e),
        },
        ClientMsg::ArchiveProject { name, archived } => {
            if archived {
                app.stop_session(&name).await;
            }
            match projects::archive(root, &name, archived) {
                Ok(()) => app.project_changed(&name),
                Err(e) => fail(e),
            }
        }
        ClientMsg::StartSession { project } => match projects::path(root, &project) {
            Ok(_) => drop(app.session(&project)),
            Err(e) => fail(e),
        },
        ClientMsg::StopSession { project } => app.stop_session(&project).await,
        ClientMsg::TurnChunk { turn, project, index, rate, pcm } => {
            app.turn(turn, &project, TurnCmd::Chunk { index, rate, pcm, to: to.clone() })
        }
        ClientMsg::TurnEnd { turn, project, chunks } => {
            app.turn(turn, &project, TurnCmd::End { chunks, at: std::time::Instant::now(), to: to.clone(), text: None })
        }
        ClientMsg::TurnText { turn, project, text } => {
            let text = session::sanitize(&text);
            if text.trim().is_empty() {
                return reply(ServerMsg::Turn { turn, outcome: Outcome::Error("typed turn is empty".into()) });
            }
            let at = std::time::Instant::now();
            app.turn(turn, &project, TurnCmd::End { chunks: 0, at, to: to.clone(), text: Some(text) })
        }
        ClientMsg::History { project, before } => match session::current(app, &project) {
            Ok(file) => {
                let (messages, more) = session::history(&file, before, HISTORY_PAGE);
                let session = session::chat_session(&file, session::compacted_at(&file));
                reply(ServerMsg::History { project, session, before, messages, more })
            }
            Err(e) => fail(e),
        },
        ClientMsg::CancelTurn { turn, project } => app.turn(turn, &project, TurnCmd::Cancel { to: to.clone() }),
        ClientMsg::Replay { reply: id } => app.replay(|r| r == id, to),
        ClientMsg::ReplaySince { after } => app.replay(|r| r > after, to),
        ClientMsg::Log { lines } => app.client_log(&lines),
        ClientMsg::BrowseList { project, path } => match projects::browse_list(root, &project, &path) {
            Ok(entries) => reply(ServerMsg::Entries { project, path, entries }),
            Err(e) => fail(e),
        },
        ClientMsg::BrowseRead { project, path, offset, len } => {
            match projects::browse_read(root, &project, &path, offset, len) {
                Ok((total, data)) => reply(ServerMsg::FileData { project, path, offset, total, data }),
                Err(e) => fail(e),
            }
        }
        ClientMsg::ClearContext { project } => app.session_cmd(&project, SessionCmd::Clear).unwrap_or_else(fail),
        ClientMsg::CompactContext { project } => app.session_cmd(&project, SessionCmd::Compact).unwrap_or_else(fail),
        ClientMsg::SaveGroup { group } => app.save_group(group).unwrap_or_else(fail),
        ClientMsg::DeleteGroup { id } => app.delete_group(id).unwrap_or_else(fail),
        ClientMsg::MoveProject { project, group } => app.move_project(&project, group).unwrap_or_else(fail),
        ClientMsg::Speech { on: Some(on) } => app.set_speech(on).unwrap_or_else(fail),
        ClientMsg::Speech { on: None } => reply(ServerMsg::Speech { on: app.speech() }),
    }
}
