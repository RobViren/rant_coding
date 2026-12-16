mod common;

use common::{Client, Server, chunk_msg, chunks, speech};
use soapbox_proto::{ChatMsg, ClientMsg, Group, Keypair, Outcome, ServerMsg, SessionState};
use std::collections::BTreeSet;

const CONTEXT: u64 = 12 + 20000 + 3000 + 40;
const SPOKEN: &str = "Please add logging to the server and then run the tests.";

fn heard(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("logging") && t.contains("server") && t.contains("test")
}

async fn create(c: &mut Client, name: &str) {
    c.send(ClientMsg::CreateProject { name: name.into() }).await;
    c.until(10, |m| matches!(m, ServerMsg::Project(p) if p.name == name).then_some(())).await;
}

async fn send_all(c: &mut Client, turn: u64, project: &str, parts: &[Vec<u8>], which: &[usize]) {
    for &i in which {
        c.send(chunk_msg(turn, project, i, &parts[i])).await;
    }
    let mut want: BTreeSet<u32> = which.iter().map(|&i| i as u32).collect();
    c.until(30, |m| match m {
        ServerMsg::ChunkAck { turn: t, index } if *t == turn => {
            want.remove(index);
            want.is_empty().then_some(())
        }
        _ => None,
    })
    .await;
}

async fn outcome(c: &mut Client, turn: u64, secs: u64) -> Outcome {
    c.until(secs, |m| match m {
        ServerMsg::Turn { turn: t, outcome } if *t == turn => Some(outcome.clone()),
        _ => None,
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn round_trip_with_reply_audio_replay_and_browse() {
    let s = Server::start("trip");
    let mut c = s.pair(&Keypair::generate().unwrap()).await;
    c.until(10, |m| matches!(m, ServerMsg::Snapshot { .. }).then_some(())).await;
    create(&mut c, "demo").await;
    c.send(ClientMsg::StartSession { project: "demo".into() }).await;
    c.until(20, |m| matches!(m, ServerMsg::Project(p) if p.session == SessionState::Idle).then_some(())).await;

    let parts = chunks(&speech(SPOKEN), 2.5);
    let all: Vec<usize> = (0..parts.len()).collect();
    send_all(&mut c, 1, "demo", &parts, &all).await;
    c.send(ClientMsg::TurnEnd { turn: 1, project: "demo".into(), chunks: parts.len() as u32 }).await;
    assert_eq!(outcome(&mut c, 1, 60).await, Outcome::Landed);
    c.until(10, |m| matches!(m, ServerMsg::Project(p) if p.context == CONTEXT).then_some(())).await;

    let (reply, text) = c
        .until(60, |m| match m {
            ServerMsg::ReplyAudio { reply, project, index: 0, text, rate: 24000, pcm }
                if project == "demo" && pcm.len() > 4800 =>
            {
                Some((*reply, text.clone()))
            }
            _ => None,
        })
        .await;
    assert!(text.contains("logging"), "reply text {text}");
    let chunks = c
        .until(60, |m| match m {
            ServerMsg::ReplyDone { reply: r, chunks } if *r == reply => Some(*chunks),
            _ => None,
        })
        .await;
    assert!(chunks >= 1);
    let turns = s.user_turns();
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert!(heard(&turns[0]), "transcript {:?}", turns[0]);

    c.send(ClientMsg::StopSession { project: "demo".into() }).await;
    c.until(10, |m| matches!(m, ServerMsg::Project(p) if p.session == SessionState::Stopped).then_some(())).await;
    c.send(ClientMsg::StartSession { project: "demo".into() }).await;
    c.until(20, |m| {
        matches!(m, ServerMsg::Project(p) if p.session == SessionState::Idle && p.context == CONTEXT).then_some(())
    })
    .await;

    c.send(ClientMsg::Replay { reply }).await;
    c.until(10, |m| matches!(m, ServerMsg::ReplyDone { reply: r, .. } if *r == reply).then_some(())).await;

    std::fs::write(s.root.join("projects/demo/notes.txt"), "hello browse").unwrap();
    c.send(ClientMsg::BrowseList { project: "demo".into(), path: String::new() }).await;
    c.until(10, |m| {
        matches!(m, ServerMsg::Entries { entries, .. } if entries.iter().any(|e| e.name == "notes.txt")).then_some(())
    })
    .await;
    c.send(ClientMsg::BrowseRead { project: "demo".into(), path: "notes.txt".into(), offset: 6, len: 6 }).await;
    c.until(10, |m| matches!(m, ServerMsg::FileData { data, total: 12, .. } if data == b"browse").then_some(())).await;
    c.send(ClientMsg::BrowseList { project: "demo".into(), path: "../..".into() }).await;
    c.until(10, |m| matches!(m, ServerMsg::Error { .. }).then_some(())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn network_drop_mid_turn_then_resume_missing_chunks() {
    let s = Server::start("drop");
    let kp = Keypair::generate().unwrap();
    let mut c = s.pair(&kp).await;
    create(&mut c, "demo").await;
    let parts = chunks(&speech(SPOKEN), 1.0);
    assert!(parts.len() >= 5);
    send_all(&mut c, 7, "demo", &parts, &[0, 1, 3]).await;
    drop(c);

    let mut c = s.connect(&kp).await;
    let pending = c
        .until(10, |m| match m {
            ServerMsg::Snapshot { pending, .. } => Some(pending.clone()),
            _ => None,
        })
        .await;
    assert!(pending.iter().any(|p| p.turn == 7 && p.staged == 3), "{pending:?}");
    let n = parts.len() as u32;
    c.send(ClientMsg::TurnEnd { turn: 7, project: "demo".into(), chunks: n }).await;
    let missing = c
        .until(10, |m| match m {
            ServerMsg::Missing { turn: 7, indices } => Some(indices.clone()),
            _ => None,
        })
        .await;
    let expect: Vec<u32> = (0..n).filter(|i| ![0, 1, 3].contains(i)).collect();
    assert_eq!(missing, expect);
    let rest: Vec<usize> = missing.iter().map(|&i| i as usize).collect();
    send_all(&mut c, 7, "demo", &parts, &rest).await;
    c.send(ClientMsg::TurnEnd { turn: 7, project: "demo".into(), chunks: n }).await;
    assert_eq!(outcome(&mut c, 7, 60).await, Outcome::Landed);
    let turns = s.user_turns();
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert!(heard(&turns[0]), "transcript {:?}", turns[0]);

    let stranger = Keypair::generate().unwrap();
    let rejected = tokio::spawn({
        let (url, key) = (s.url.clone(), s.pairing.key);
        async move { Client::connect(&url, &key, &stranger, None).await }
    });
    assert!(rejected.await.is_err(), "unpaired key was accepted");
}

#[tokio::test(flavor = "multi_thread")]
async fn duplicate_chunks_and_ends_deliver_once() {
    let s = Server::start("dup");
    let mut c = s.pair(&Keypair::generate().unwrap()).await;
    create(&mut c, "demo").await;
    let parts = chunks(&speech(SPOKEN), 2.5);
    let all: Vec<usize> = (0..parts.len()).collect();
    send_all(&mut c, 9, "demo", &parts, &all).await;
    send_all(&mut c, 9, "demo", &parts, &all).await;
    let end = ClientMsg::TurnEnd { turn: 9, project: "demo".into(), chunks: parts.len() as u32 };
    c.send(end.clone()).await;
    c.send(end.clone()).await;
    assert_eq!(outcome(&mut c, 9, 60).await, Outcome::Landed);
    assert_eq!(outcome(&mut c, 9, 10).await, Outcome::Landed);
    c.send(chunk_msg(9, "demo", 0, &parts[0])).await;
    c.send(end).await;
    assert_eq!(outcome(&mut c, 9, 10).await, Outcome::Landed);
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let turns = s.user_turns();
    assert_eq!(turns.len(), 1, "{turns:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_and_misfire_never_reach_claude() {
    let s = Server::start("cancel");
    let mut c = s.pair(&Keypair::generate().unwrap()).await;
    create(&mut c, "demo").await;
    let parts = chunks(&speech(SPOKEN), 1.0);
    send_all(&mut c, 3, "demo", &parts, &[0, 1]).await;
    c.send(ClientMsg::CancelTurn { turn: 3, project: "demo".into() }).await;
    assert_eq!(outcome(&mut c, 3, 10).await, Outcome::Cancelled);
    c.send(ClientMsg::TurnEnd { turn: 3, project: "demo".into(), chunks: 2 }).await;
    assert_eq!(outcome(&mut c, 3, 10).await, Outcome::Cancelled);

    let silence = chunks(&vec![0.0; 3 * common::RATE as usize], 1.0);
    send_all(&mut c, 4, "demo", &silence, &[0, 1, 2]).await;
    c.send(ClientMsg::TurnEnd { turn: 4, project: "demo".into(), chunks: 3 }).await;
    assert_eq!(outcome(&mut c, 4, 30).await, Outcome::Misfire);
    assert!(s.user_turns().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn groups_sync_and_clear_follows_new_jsonl() {
    let s = Server::start("groups");
    let kp = Keypair::generate().unwrap();
    let mut a = s.pair(&kp).await;
    create(&mut a, "demo").await;
    let mut b = s.connect(&kp).await;
    let group = Group { id: 5, name: "Work".into(), color: 0x4db6ac };
    a.send(ClientMsg::SaveGroup { group: group.clone() }).await;
    b.until(10, |m| matches!(m, ServerMsg::Groups(g) if g == std::slice::from_ref(&group)).then_some(())).await;
    a.send(ClientMsg::MoveProject { project: "demo".into(), group: 5 }).await;
    b.until(10, |m| matches!(m, ServerMsg::Project(p) if p.group == 5).then_some(())).await;
    let mut b2 = s.connect(&kp).await;
    b2.until(10, |m| match m {
        ServerMsg::Snapshot { projects, groups, .. } => {
            (groups.len() == 1 && projects.iter().any(|p| p.name == "demo" && p.group == 5)).then_some(())
        }
        _ => None,
    })
    .await;
    a.send(ClientMsg::DeleteGroup { id: 5 }).await;
    b.until(10, |m| matches!(m, ServerMsg::Project(p) if p.name == "demo" && p.group == 0).then_some(())).await;

    a.send(ClientMsg::ClearContext { project: "demo".into() }).await;
    a.until(10, |m| matches!(m, ServerMsg::Error { .. }).then_some(())).await;
    a.send(ClientMsg::StartSession { project: "demo".into() }).await;
    a.until(20, |m| matches!(m, ServerMsg::Project(p) if p.session == SessionState::Idle).then_some(())).await;
    let jsonl = s.jsonl_dir("demo");
    std::fs::create_dir_all(&jsonl).unwrap();
    let foreign = "{\"type\":\"bridge-session\",\"bridgeSessionId\":\"cse_elsewhere\"}\n\
        {\"type\":\"user\",\"message\":{\"content\":\"<command-name>/clear</command-name>\"}}\n";
    std::fs::write(jsonl.join("foreign-cleared.jsonl"), foreign).unwrap();
    std::fs::write(jsonl.join("foreign-fresh.jsonl"), "{\"type\":\"mode\"}\n").unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    let parts = chunks(&speech(SPOKEN), 2.5);
    let all: Vec<usize> = (0..parts.len()).collect();
    for (turn, clear) in [(10, None), (11, Some(true)), (12, Some(false))] {
        match clear {
            Some(true) => a.send(ClientMsg::ClearContext { project: "demo".into() }).await,
            Some(false) => s.tmux(&["send-keys", "-t", "=sb-demo:", "/clear", "Enter"]),
            None => {}
        }
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        send_all(&mut a, turn, "demo", &parts, &all).await;
        a.send(ClientMsg::TurnEnd { turn, project: "demo".into(), chunks: parts.len() as u32 }).await;
        assert_eq!(outcome(&mut a, turn, 60).await, Outcome::Landed, "turn {turn}");
    }
}

async fn talk(c: &mut Client, turn: u64, project: &str, text: &str) -> Vec<Vec<u8>> {
    let parts = chunks(&speech(text), 2.5);
    let all: Vec<usize> = (0..parts.len()).collect();
    send_all(c, turn, project, &parts, &all).await;
    c.send(ClientMsg::TurnEnd { turn, project: project.into(), chunks: parts.len() as u32 }).await;
    parts
}

async fn started(s: &Server, kp: &Keypair) -> Client {
    let mut c = s.pair(kp).await;
    create(&mut c, "demo").await;
    c.send(ClientMsg::StartSession { project: "demo".into() }).await;
    c.until(20, |m| matches!(m, ServerMsg::Project(p) if p.session == SessionState::Idle).then_some(())).await;
    c
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_turn_is_retried_and_lands_once() {
    let s = Server::start("retry");
    let mut c = started(&s, &Keypair::generate().unwrap()).await;
    let parts = talk(&mut c, 21, "demo", "Drop the old table, then add logging to the server and run the tests.").await;
    assert!(matches!(outcome(&mut c, 21, 60).await, Outcome::Error(_)));
    c.send(ClientMsg::TurnEnd { turn: 21, project: "demo".into(), chunks: parts.len() as u32 }).await;
    assert_eq!(outcome(&mut c, 21, 60).await, Outcome::Landed);
    let turns = s.user_turns();
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert!(heard(&turns[0]), "transcript {:?}", turns[0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_mid_wait_never_pastes_twice() {
    let mut s = Server::start("restart");
    let kp = Keypair::generate().unwrap();
    let mut c = started(&s, &kp).await;
    let parts = talk(&mut c, 22, "demo", "Slowly add logging to the server and then run the tests.").await;
    let pasted = s.root.join("state/soapbox/turns/22/pasted");
    for _ in 0..100 {
        if pasted.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(pasted.exists());
    drop(c);
    s.restart();
    let mut c = s.connect(&kp).await;
    c.send(ClientMsg::TurnEnd { turn: 22, project: "demo".into(), chunks: parts.len() as u32 }).await;
    assert_eq!(outcome(&mut c, 22, 60).await, Outcome::Landed);
    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
    let turns = s.user_turns();
    assert_eq!(turns.len(), 1, "{turns:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_waits_for_the_turn_to_finish() {
    let s = Server::start("stop");
    let mut c = started(&s, &Keypair::generate().unwrap()).await;
    talk(&mut c, 23, "demo", "Slowly add logging to the server and then run the tests.").await;
    assert_eq!(outcome(&mut c, 23, 60).await, Outcome::Landed);
    c.send(ClientMsg::StopSession { project: "demo".into() }).await;
    c.until(10, |m| matches!(m, ServerMsg::Project(p) if p.session == SessionState::Stopping).then_some(())).await;
    c.until(30, |m| matches!(m, ServerMsg::Project(p) if p.session == SessionState::Stopped).then_some(())).await;
    let ended = std::fs::read_dir(s.jsonl_dir("demo"))
        .unwrap()
        .flatten()
        .any(|f| std::fs::read_to_string(f.path()).unwrap().contains("turn_duration"));
    assert!(ended, "session was killed before the turn finished");
}

#[tokio::test(flavor = "multi_thread")]
async fn permission_prompt_holds_turns_and_is_announced_each_time() {
    let s = Server::start("perm");
    let mut c = started(&s, &Keypair::generate().unwrap()).await;
    let ask = "Ask my permission, then add logging to the server.";
    talk(&mut c, 24, "demo", ask).await;
    assert_eq!(outcome(&mut c, 24, 60).await, Outcome::Landed);
    c.until(20, |m| matches!(m, ServerMsg::NeedsPermission { .. }).then_some(())).await;
    talk(&mut c, 25, "demo", SPOKEN).await;
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    assert_eq!(s.user_turns().len(), 1, "turn pasted into the permission menu");
    s.tmux(&["send-keys", "-t", "=sb-demo:", "1", "Enter"]);
    assert_eq!(outcome(&mut c, 25, 60).await, Outcome::Landed);
    talk(&mut c, 26, "demo", ask).await;
    assert_eq!(outcome(&mut c, 26, 60).await, Outcome::Landed);
    c.until(20, |m| matches!(m, ServerMsg::NeedsPermission { .. }).then_some(())).await;
    let turns = s.user_turns();
    assert_eq!(turns.len(), 3, "{turns:?}");
    assert!(heard(&turns[1]), "transcript {:?}", turns[1]);
}

/// Anything `c` receives within `secs` of quiet.
async fn drain(c: &mut Client, secs: u64) -> Vec<ServerMsg> {
    let mut out = Vec::new();
    while let Ok(m) = tokio::time::timeout(std::time::Duration::from_secs(secs), c.recv()).await {
        out.push(m);
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn typed_turns_land_once_and_chat_pages_live() {
    let s = Server::start("chat");
    let kp = Keypair::generate().unwrap();
    let mut old = s.pair(&kp).await;
    let mut c = s.connect(&kp).await;
    create(&mut c, "demo").await;
    c.send(ClientMsg::History { project: "demo".into(), before: u64::MAX }).await;
    let empty = c.until(10, |m| matches!(m, ServerMsg::History { messages, .. } if messages.is_empty()).then_some(()));
    empty.await;

    let typed = |turn: u64, text: &str| ClientMsg::TurnText { turn, project: "demo".into(), text: text.into() };
    c.send(typed(40, "Turn 0: add logging to the server.")).await;
    c.send(typed(40, "Turn 0: add logging to the server.")).await;
    let (mut landed, mut chat) = (0, Vec::new());
    c.until(60, |m| {
        match m {
            ServerMsg::Turn { turn: 40, outcome } => landed += (*outcome == Outcome::Landed) as u32,
            ServerMsg::Chat { project, session, message } if project == "demo" => {
                chat.push((session.clone(), message.clone()))
            }
            _ => {}
        }
        (landed == 2 && chat.len() == 2).then_some(())
    })
    .await;
    let (session, first) = chat[0].clone();
    assert!(first.user && first.text == "Turn 0: add logging to the server.");
    assert!(!chat[1].1.user && chat[1].1.text.contains("heard") && chat[1].0 == session);
    for turn in 41..56 {
        c.send(typed(turn, &format!("Turn {}: run the tests.", turn - 40))).await;
        assert_eq!(outcome(&mut c, turn, 60).await, Outcome::Landed);
    }
    assert_eq!(s.user_turns().len(), 16);
    c.until(10, |m| matches!(m, ServerMsg::Chat { message, .. } if !message.user).then_some(())).await;

    c.send(ClientMsg::History { project: "demo".into(), before: u64::MAX }).await;
    let (sess, newest, more) = c
        .until(10, |m| match m {
            ServerMsg::History { session, messages, more, .. } => Some((session.clone(), messages.clone(), *more)),
            _ => None,
        })
        .await;
    assert_eq!(sess, session);
    assert!(more && newest.len() == 30);
    assert!(!newest.last().unwrap().user && newest[newest.len() - 2].text == "Turn 15: run the tests.");
    c.send(ClientMsg::History { project: "demo".into(), before: newest[0].at }).await;
    let (older, more) = c
        .until(10, |m| match m {
            ServerMsg::History { messages, more, .. } => Some((messages.clone(), *more)),
            _ => None,
        })
        .await;
    assert!(!more);
    let all: Vec<_> = older.into_iter().chain(newest).collect();
    assert_eq!(all.len(), 32);
    assert_eq!(all[0], first);
    assert!(all.windows(2).all(|w| w[0].at < w[1].at && w[0].user != w[1].user));
    assert!(all.iter().all(|m| !m.text.contains("Sidechain")));

    let seen = drain(&mut old, 2).await;
    assert!(seen.iter().any(|m| matches!(m, ServerMsg::Turn { turn: 55, outcome: Outcome::Landed })));
    assert!(
        !seen.iter().any(|m| matches!(m, ServerMsg::Chat { .. } | ServerMsg::History { .. })),
        "old client got new variants"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn speech_off_lands_voice_turns_without_reply_audio_and_persists() {
    let mut s = Server::start("speech");
    let kp = Keypair::generate().unwrap();
    let mut c = started(&s, &kp).await;
    let mut old = s.connect(&kp).await;
    c.send(ClientMsg::Speech { on: None }).await;
    c.until(10, |m| matches!(m, ServerMsg::Speech { on: true }).then_some(())).await;
    c.send(ClientMsg::Speech { on: Some(false) }).await;
    c.until(10, |m| matches!(m, ServerMsg::Speech { on: false }).then_some(())).await;
    c.send(ClientMsg::History { project: "demo".into(), before: u64::MAX }).await;

    talk(&mut c, 60, "demo", SPOKEN).await;
    assert_eq!(outcome(&mut c, 60, 60).await, Outcome::Landed);
    c.until(20, |m| matches!(m, ServerMsg::Chat { message, .. } if !message.user).then_some(())).await;
    let after = drain(&mut c, 3).await;
    assert!(!after.iter().any(|m| matches!(m, ServerMsg::ReplyAudio { .. } | ServerMsg::ReplyDone { .. })));
    assert!(heard(&s.user_turns()[0]));
    let seen = drain(&mut old, 1).await;
    assert!(!seen.iter().any(|m| matches!(m, ServerMsg::Speech { .. })), "old client got Speech");

    drop((c, old));
    s.restart();
    let mut c = s.connect(&kp).await;
    c.send(ClientMsg::Speech { on: None }).await;
    c.until(10, |m| matches!(m, ServerMsg::Speech { on: false }).then_some(())).await;
}

async fn said(c: &mut Client, text: &str) {
    c.until(20, |m| matches!(m, ServerMsg::Chat { message, .. } if message.text.contains(text)).then_some(())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn synthetic_replies_never_leave_a_session_busy() {
    let s = Server::start("synthetic");
    let mut c = started(&s, &Keypair::generate().unwrap()).await;
    c.send(ClientMsg::History { project: "demo".into(), before: u64::MAX }).await;
    c.send(ClientMsg::TurnText {
        turn: 70,
        project: "demo".into(),
        text: "Add logging until we hit the limit.".into(),
    })
    .await;
    let (mut landed, mut limit) = (false, false);
    c.until(60, |m| {
        match m {
            ServerMsg::Turn { turn: 70, outcome } => landed = *outcome == Outcome::Landed,
            ServerMsg::Chat { message, .. } => limit |= message.text.contains("hit your limit"),
            _ => {}
        }
        (landed && limit).then_some(())
    })
    .await;
    let stopped =
        |m: &ServerMsg| matches!(m, ServerMsg::Project(p) if p.session == SessionState::Stopped).then_some(());
    c.send(ClientMsg::StopSession { project: "demo".into() }).await;
    c.until(20, stopped).await;

    for f in std::fs::read_dir(s.jsonl_dir("demo")).unwrap().flatten() {
        let text = std::fs::read_to_string(f.path()).unwrap();
        let kept: String = text.lines().filter(|l| l.contains("bridge-session")).map(|l| format!("{l}\n")).collect();
        std::fs::write(f.path(), kept).unwrap();
    }
    c.send(ClientMsg::StartSession { project: "demo".into() }).await;
    said(&mut c, "No response requested.").await;
    c.send(ClientMsg::StopSession { project: "demo".into() }).await;
    c.until(20, stopped).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_popup_holds_turn_untouched_until_cleared() {
    let s = Server::start("popup");
    let mut c = started(&s, &Keypair::generate().unwrap()).await;
    let typed = |turn, text: &str| ClientMsg::TurnText { turn, project: "demo".into(), text: text.into() };
    c.send(typed(80, "Show the popup, then add logging.")).await;
    assert_eq!(outcome(&mut c, 80, 30).await, Outcome::Landed);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    c.send(typed(81, "Add logging to the server and run the tests.")).await;
    c.until(20, |m| matches!(m, ServerMsg::Error { message } if message.contains("popup")).then_some(())).await;
    // Past land_timeout_secs: a held turn must not time out.
    let early = drain(&mut c, 12).await;
    assert!(!early.iter().any(|m| matches!(m, ServerMsg::Turn { turn: 81, .. })), "{early:?}");
    assert_eq!(s.user_turns().len(), 1, "turn pasted into the popup");
    std::fs::write(s.jsonl_dir("demo").join("popup_clear"), "").unwrap();
    assert_eq!(outcome(&mut c, 81, 30).await, Outcome::Landed);
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    assert!(!s.jsonl_dir("demo").join("typed_into_popup").exists(), "keys sent to the popup");
    let turns = s.user_turns();
    assert_eq!(turns.len(), 2, "{turns:?}");
    assert!(heard(&turns[1]), "{turns:?}");
}

async fn newest(c: &mut Client) -> (String, Vec<ChatMsg>, bool) {
    c.send(ClientMsg::History { project: "demo".into(), before: u64::MAX }).await;
    c.until(10, |m| match m {
        ServerMsg::History { session, messages, more, .. } => Some((session.clone(), messages.clone(), *more)),
        _ => None,
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_restarts_the_chat_from_its_boundary_whoever_runs_it() {
    let s = Server::start("compact");
    let mut c = started(&s, &Keypair::generate().unwrap()).await;
    c.send(ClientMsg::History { project: "demo".into(), before: u64::MAX }).await;
    let typed = |turn, text: &str| ClientMsg::TurnText { turn, project: "demo".into(), text: text.into() };
    for turn in 90..92 {
        c.send(typed(turn, &format!("Turn {turn}: add logging."))).await;
        assert_eq!(outcome(&mut c, turn, 30).await, Outcome::Landed);
        said(&mut c, "heard").await;
    }
    let (before, lines, _) = newest(&mut c).await;
    assert_eq!(lines.len(), 4);
    let id = before.clone();

    c.send(ClientMsg::CompactContext { project: "demo".into() }).await;
    c.until(10, |m| matches!(m, ServerMsg::Project(p) if p.session == SessionState::Busy).then_some(())).await;
    let (session, mark) = c
        .until(20, |m| match m {
            ServerMsg::Chat { session, message, .. } => Some((session.clone(), message.clone())),
            _ => None,
        })
        .await;
    assert!(session.starts_with(&format!("{id}@")) && !mark.user && mark.text == "Compacted", "{session} {mark:?}");
    c.until(10, |m| {
        matches!(m, ServerMsg::Project(p) if p.session == SessionState::Idle && p.context == 4100).then_some(())
    })
    .await;
    assert_eq!(newest(&mut c).await, (session.clone(), vec![mark.clone()], false));

    c.send(typed(92, "Turn 92: run the tests.")).await;
    assert_eq!(outcome(&mut c, 92, 30).await, Outcome::Landed);
    said(&mut c, "heard").await;
    let (now, lines, more) = newest(&mut c).await;
    assert!(now == session && !more && lines.len() == 3 && lines[0] == mark, "{lines:?}");
    assert_eq!(s.user_turns().len(), 3);

    s.tmux(&["send-keys", "-t", "=sb-demo:", "/compact", "Enter"]);
    let typed_mark = c
        .until(20, |m| match m {
            ServerMsg::Chat { session: t, message, .. } if *t != session && message.text == "Compacted" => {
                Some(message.clone())
            }
            _ => None,
        })
        .await;
    let (latest, lines, _) = newest(&mut c).await;
    assert!(latest.starts_with(&format!("{id}@")) && lines == vec![typed_mark]);

    std::fs::write(s.jsonl_dir("demo").join("compact_fail"), "").unwrap();
    c.send(ClientMsg::CompactContext { project: "demo".into() }).await;
    c.until(20, |m| matches!(m, ServerMsg::Error { message } if message.contains("Not enough messages")).then_some(()))
        .await;
    c.until(10, |m| matches!(m, ServerMsg::Project(p) if p.session == SessionState::Idle).then_some(())).await;

    let stopped =
        |m: &ServerMsg| matches!(m, ServerMsg::Project(p) if p.session == SessionState::Stopped).then_some(());
    c.send(ClientMsg::StopSession { project: "demo".into() }).await;
    c.until(20, stopped).await;
    c.send(ClientMsg::StartSession { project: "demo".into() }).await;
    c.until(20, |m| {
        matches!(m, ServerMsg::Project(p) if p.session == SessionState::Idle && p.context == 4100).then_some(())
    })
    .await;
    assert_eq!(newest(&mut c).await.0, latest, "resume picked another session");
}

#[tokio::test(flavor = "multi_thread")]
async fn archive_is_a_flag_and_old_archive_dir_migrates_back() {
    let mut s = Server::start("archive");
    let kp = Keypair::generate().unwrap();
    let mut c = s.pair(&kp).await;
    create(&mut c, "demo").await;
    let projects = s.root.join("projects");
    std::fs::write(projects.join("demo/notes.txt"), "hi").unwrap();
    c.send(ClientMsg::ArchiveProject { name: "demo".into(), archived: true }).await;
    c.until(10, |m| matches!(m, ServerMsg::Project(p) if p.name == "demo" && p.archived).then_some(())).await;
    assert!(projects.join("demo/notes.txt").exists());
    assert!(!projects.join(".archive").exists());
    c.send(ClientMsg::BrowseList { project: "demo".into(), path: String::new() }).await;
    c.until(10, |m| {
        matches!(m, ServerMsg::Entries { entries, .. } if entries.iter().any(|e| e.name == "notes.txt")).then_some(())
    })
    .await;
    c.send(ClientMsg::CreateProject { name: "demo".into() }).await;
    c.until(10, |m| matches!(m, ServerMsg::Error { .. }).then_some(())).await;
    c.send(ClientMsg::ArchiveProject { name: "demo".into(), archived: false }).await;
    c.until(10, |m| matches!(m, ServerMsg::Project(p) if p.name == "demo" && !p.archived).then_some(())).await;
    assert!(projects.join("demo/notes.txt").exists());
    c.send(ClientMsg::ArchiveProject { name: "demo".into(), archived: true }).await;
    c.until(10, |m| matches!(m, ServerMsg::Project(p) if p.name == "demo" && p.archived).then_some(())).await;
    drop(c);

    for d in [".archive/old/src", ".archive/dup/inner", "dup"] {
        std::fs::create_dir_all(projects.join(d)).unwrap();
    }
    s.restart();
    assert!(projects.join("old/src").is_dir());
    assert!(projects.join(".archive/dup/inner").is_dir());
    assert!(!projects.join("dup/inner").exists());
    let mut c = s.connect(&kp).await;
    let listed = c
        .until(10, |m| match m {
            ServerMsg::Snapshot { projects, .. } => {
                let mut v: Vec<(String, bool)> = projects.iter().map(|p| (p.name.clone(), p.archived)).collect();
                v.sort();
                Some(v)
            }
            _ => None,
        })
        .await;
    assert_eq!(listed, [("demo".into(), true), ("dup".into(), false), ("old".into(), true)]);
}
