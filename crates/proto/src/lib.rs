//! Wire protocol shared by the server and the app: messages, Noise channel, pairing link.

mod noise;

pub use noise::{Channel, Initiator, Keypair, Mode, Responder};
#[cfg(feature = "fuzz")]
pub use noise::{FRAGMENT, MAX_MESSAGE, Reassembly, fragments};
use serde::{Deserialize, Serialize};

pub type TurnId = u64;
pub type ReplyId = u64;

#[cfg_attr(feature = "fuzz", derive(arbitrary::Arbitrary))]
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Stopped,
    Idle,
    Busy,
    /// A stop was asked for while a turn was in flight; the session ends when it finishes.
    Stopping,
}

#[cfg_attr(feature = "fuzz", derive(arbitrary::Arbitrary))]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Project {
    pub name: String,
    pub archived: bool,
    pub active_ms: u64,
    pub session: SessionState,
    /// Tokens in the session's context window as of its latest main chain assistant record.
    pub context: u64,
    /// Id of the project's group, 0 when ungrouped.
    pub group: GroupId,
}

pub type GroupId = u64;

/// `color` is 0xRRGGBB.
#[cfg_attr(feature = "fuzz", derive(arbitrary::Arbitrary))]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    pub color: u32,
}

#[cfg_attr(feature = "fuzz", derive(arbitrary::Arbitrary))]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PendingTurn {
    pub turn: TurnId,
    pub project: String,
    pub staged: u32,
}

#[cfg_attr(feature = "fuzz", derive(arbitrary::Arbitrary))]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ReplyInfo {
    pub reply: ReplyId,
    pub project: String,
    pub text: String,
}

#[cfg_attr(feature = "fuzz", derive(arbitrary::Arbitrary))]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

/// User or assistant text from the session jsonl; `at` is the record's byte offset in its file, unique per session.
#[cfg_attr(feature = "fuzz", derive(arbitrary::Arbitrary))]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ChatMsg {
    pub at: u64,
    pub user: bool,
    pub text: String,
}

#[cfg_attr(feature = "fuzz", derive(arbitrary::Arbitrary))]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum Outcome {
    Landed,
    Misfire,
    Cancelled,
    Error(String),
}

/// Postcard encodes variants by index and older apps drop the connection on one they cannot decode: only append
/// variants, never change existing ones, and send new ServerMsg variants only to a client that asked for them.
/// Turn audio is mono PCM16 little endian at `rate`; chunk indices start at 0 and are safe to resend.
#[cfg_attr(feature = "fuzz", derive(arbitrary::Arbitrary))]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum ClientMsg {
    CreateProject {
        name: String,
    },
    ArchiveProject {
        name: String,
        archived: bool,
    },
    StartSession {
        project: String,
    },
    StopSession {
        project: String,
    },
    TurnChunk {
        turn: TurnId,
        project: String,
        index: u32,
        rate: u32,
        pcm: Vec<u8>,
    },
    TurnEnd {
        turn: TurnId,
        project: String,
        chunks: u32,
    },
    CancelTurn {
        turn: TurnId,
        project: String,
    },
    Replay {
        reply: ReplyId,
    },
    ReplaySince {
        after: ReplyId,
    },
    Log {
        lines: Vec<String>,
    },
    BrowseList {
        project: String,
        path: String,
    },
    BrowseRead {
        project: String,
        path: String,
        offset: u64,
        len: u32,
    },
    ClearContext {
        project: String,
    },
    /// Creates the group when `id` is new, else renames and recolors it.
    SaveGroup {
        group: Group,
    },
    /// Its projects become ungrouped.
    DeleteGroup {
        id: GroupId,
    },
    /// `group` 0 ungroups.
    MoveProject {
        project: String,
        group: GroupId,
    },
    /// Chat messages of the project's current session that start before byte `before` (u64::MAX for the newest
    /// page). Also opts this connection into live `Chat` messages.
    History {
        project: String,
        before: u64,
    },
    /// A typed turn; same id space, idempotency and outcomes as a spoken one.
    TurnText {
        turn: TurnId,
        project: String,
        text: String,
    },
    /// `Some` turns reply speech on or off server wide, persisted. Either way the server answers with `Speech` and
    /// keeps this connection told of changes.
    Speech {
        on: Option<bool>,
    },
    /// Sends /compact into the running session, which shows busy until the compaction lands in its jsonl.
    CompactContext {
        project: String,
    },
}

/// Reply audio is mono PCM16 little endian at `rate`, one frame per sentence group, `text` set on index 0 only.
#[cfg_attr(feature = "fuzz", derive(arbitrary::Arbitrary))]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum ServerMsg {
    Snapshot {
        projects: Vec<Project>,
        groups: Vec<Group>,
        pending: Vec<PendingTurn>,
        replies: Vec<ReplyInfo>,
    },
    Project(Project),
    Groups(Vec<Group>),
    ChunkAck {
        turn: TurnId,
        index: u32,
    },
    Missing {
        turn: TurnId,
        indices: Vec<u32>,
    },
    Turn {
        turn: TurnId,
        outcome: Outcome,
    },
    ReplyAudio {
        reply: ReplyId,
        project: String,
        index: u32,
        text: String,
        rate: u32,
        pcm: Vec<u8>,
    },
    ReplyDone {
        reply: ReplyId,
        chunks: u32,
    },
    NeedsPermission {
        project: String,
    },
    Entries {
        project: String,
        path: String,
        entries: Vec<Entry>,
    },
    FileData {
        project: String,
        path: String,
        offset: u64,
        total: u64,
        data: Vec<u8>,
    },
    Error {
        message: String,
    },
    Keepalive,
    /// `messages` oldest first; `more` when older ones may exist. `session` changes after a /clear and after a
    /// compaction (`<id>@<offset>`); a compacted session's history starts with a "Compacted" line at that offset.
    History {
        project: String,
        session: String,
        before: u64,
        messages: Vec<ChatMsg>,
        more: bool,
    },
    Chat {
        project: String,
        session: String,
        message: ChatMsg,
    },
    /// Off means replies are not synthesized at all: no `ReplyAudio`, the text only reaches the chat.
    Speech {
        on: bool,
    },
}

pub fn pcm16(samples: &[f32]) -> Vec<u8> {
    samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect()
}

pub fn pcm_f32(bytes: &[u8]) -> Vec<f32> {
    bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect()
}

/// What the pairing QR code carries: `soapbox://pair?u=<ws url>&k=<server key hex>&s=<secret hex>`, with `%` and
/// `&` in the url escaped as `%25` and `%26` so a url with its own query survives.
#[derive(Debug, Clone, PartialEq)]
pub struct Pairing {
    pub url: String,
    pub key: [u8; 32],
    pub secret: [u8; 32],
}

impl Pairing {
    pub fn link(&self) -> String {
        let url = self.url.replace('%', "%25").replace('&', "%26");
        format!("soapbox://pair?u={url}&k={}&s={}", hex(&self.key), hex(&self.secret))
    }

    pub fn parse(link: &str) -> Option<Pairing> {
        let query = link.strip_prefix("soapbox://pair?")?;
        let field = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='));
        let url = field("u")?.replace("%26", "&").replace("%25", "%");
        Some(Pairing { url, key: unhex(field("k")?)?, secret: unhex(field("s")?)? })
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != 2 * N || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_url_with_query_round_trips() {
        let p = Pairing { url: "wss://h/ws?a=1&k=2%26".into(), key: [3; 32], secret: [4; 32] };
        assert_eq!(Pairing::parse(&p.link()), Some(p));
    }

    #[test]
    fn unhex_rejects_signs() {
        assert_eq!(unhex::<1>("+f"), None);
        assert_eq!(unhex::<1>("0F"), Some([15]));
    }
}
