use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    pub listen: String,
    /// WebSocket URL the pairing link points the app at; empty means ws://<lan ip>:<port>/ws.
    pub public_url: String,
    pub projects_dir: PathBuf,
    pub claude: String,
    pub claude_args: Vec<String>,
    pub remote_control: bool,
    pub tmux_socket: String,
    pub voice: String,
    /// TTS weights (speako). ASR weights are cohearme's: COHEARME_MODEL_DIR, else the Hugging Face hub cache.
    pub weights_dir: PathBuf,
    pub partial_turn_hours: u64,
    /// How long a pasted turn may take to show in the session jsonl before it fails (time in a menu not counted).
    pub land_timeout_secs: u64,
    /// Appended to claude's system prompt for every session, so replies suit being spoken.
    pub voice_prompt: String,
    /// Where landed turns are kept as FLAC at the recorded rate, named <project>_<turn>.flac; empty keeps none.
    pub audio_dir: PathBuf,
}

pub struct Paths {
    pub config: PathBuf,
    pub data: PathBuf,
    pub state: PathBuf,
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var).filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => home().join(fallback),
    }
    .join("soapbox")
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

impl Paths {
    pub fn from_env() -> Paths {
        Paths {
            config: xdg("XDG_CONFIG_HOME", ".config"),
            data: xdg("XDG_DATA_HOME", ".local/share"),
            state: xdg("XDG_STATE_HOME", ".local/state"),
        }
    }
}

const VOICE_PROMPT: &str = "The user talks to you by voice and your replies are read aloud by text to speech. \
Write for the ear: short plain spoken sentences, no markdown, lists, tables, code, file paths, hashes or URLs. Keep \
replies brief, a few sentences, answer first, and summarize instead of quoting. Turns come from speech recognition \
and may contain misheard words; infer the intent. Act as a dispatcher for the user's intent: hand slow or token \
heavy work such as searches, builds, multi file edits and research to subagents, stay available for the \
conversation, and report back briefly when they finish. The user is often away from their desk but can browse \
this project's directory from their phone app, so to share a file, write it into the project and name it plainly.";

impl Default for Config {
    fn default() -> Config {
        Config {
            listen: "0.0.0.0:7878".into(),
            public_url: String::new(),
            projects_dir: Paths::from_env().data.join("projects"),
            claude: "claude".into(),
            claude_args: Vec::new(),
            remote_control: true,
            tmux_socket: "soapbox".into(),
            voice: "af_heart".into(),
            weights_dir: speako::weights::data_dir(),
            partial_turn_hours: 24,
            land_timeout_secs: 180,
            voice_prompt: VOICE_PROMPT.into(),
            audio_dir: PathBuf::new(),
        }
    }
}

impl Config {
    /// Reads config.toml, writing the defaults there first if it does not exist.
    pub fn load(paths: &Paths) -> anyhow::Result<Config> {
        let file = paths.config.join("config.toml");
        if !file.exists() {
            std::fs::create_dir_all(&paths.config)?;
            std::fs::write(&file, toml::to_string(&Config::default())?)?;
        }
        Ok(toml::from_str(&std::fs::read_to_string(&file)?)?)
    }
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").expect("urandom"), &mut b).expect("urandom");
    b
}

pub fn uuid_v4() -> String {
    let mut b = random::<16>();
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let h = soapbox_proto::hex(&b);
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(tmp, path)
}
