use futures_util::{SinkExt, StreamExt};
use soapbox_proto::{Channel, ClientMsg, Initiator, Keypair, Pairing, ServerMsg, pcm16};
use speako::{Pool, Tts, Voice, Weights};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{LazyLock, Mutex, mpsc};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub const RATE: u32 = speako::SAMPLE_RATE as u32;

/// A server subprocess with its own HOME, XDG dirs and tmux socket under a temp dir, launching the fake claude.
pub struct Server {
    child: Child,
    pub root: PathBuf,
    pub url: String,
    pub pairing: Pairing,
    socket: String,
    name: String,
}

fn launch(root: &Path, name: &str) -> (Child, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_soapbox"));
    for (k, _) in std::env::vars() {
        if k.starts_with("CLAUDE") || k.starts_with("TMUX") {
            cmd.env_remove(k);
        }
    }
    let mut child = cmd
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("COHEARME_MODEL_DIR", &*ASR_WEIGHTS)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let stderr = child.stderr.take().unwrap();
    let tag = name.to_string();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            eprintln!("[{tag}] {line}");
            if let Some(addr) = line.split("listen addr=").nth(1) {
                let _ = tx.send(addr.to_string());
            }
        }
    });
    // Kill before panicking: an orphaned server would hold the test's output pipe open forever.
    let Ok(addr) = rx.recv_timeout(Duration::from_secs(120)) else {
        let _ = child.kill();
        let _ = child.wait();
        panic!("server did not start");
    };
    (child, format!("ws://{addr}/ws"))
}

impl Server {
    pub fn start(name: &str) -> Server {
        let root = std::env::temp_dir().join(format!("soapbox-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let socket = format!("sbtest-{name}-{}", std::process::id());
        let fake = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fake_claude.sh");
        let config = format!(
            "listen = \"127.0.0.1:0\"\nprojects_dir = {:?}\nclaude = {:?}\ntmux_socket = {:?}\nweights_dir = {:?}\nland_timeout_secs = 10\n",
            root.join("projects"),
            fake,
            socket,
            Weights::tts().dir
        );
        std::fs::create_dir_all(root.join("config/soapbox")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::write(root.join("config/soapbox/config.toml"), config).unwrap();
        let (child, url) = launch(&root, name);
        let link = std::fs::read_to_string(root.join("state/soapbox/pair.link")).unwrap();
        let pairing = Pairing::parse(&link).expect("pairing link");
        Server { child, url, root, pairing, socket, name: name.into() }
    }

    /// Kills the server process only; claude keeps running in tmux, as after a crash or service restart.
    pub fn restart(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        (self.child, self.url) = launch(&self.root, &self.name);
    }

    pub fn tmux(&self, args: &[&str]) {
        Command::new("tmux").args(["-L", &self.socket]).args(args).status().unwrap();
    }

    /// Where claude writes the session jsonl files of a project.
    pub fn jsonl_dir(&self, project: &str) -> PathBuf {
        let real = std::fs::canonicalize(self.root.join("projects").join(project)).unwrap();
        let slug: String =
            real.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        self.root.join("home/.claude/projects").join(slug)
    }

    /// Text of every non sidechain user record claude wrote, across all sessions.
    pub fn user_turns(&self) -> Vec<String> {
        let mut out = Vec::new();
        let base = self.root.join("home/.claude/projects");
        for d in std::fs::read_dir(base).into_iter().flatten().flatten() {
            for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
                for line in std::fs::read_to_string(f.path()).unwrap_or_default().lines() {
                    let v: serde_json::Value = serde_json::from_str(line).unwrap();
                    let text = v["message"]["content"].as_str().unwrap_or_default();
                    let local = text.starts_with("<command-name>") || text.starts_with("<local-command");
                    if v["type"] == "user" && !local && v["isCompactSummary"] != true && v["isMeta"] != true {
                        out.push(v["message"]["content"].as_str().unwrap_or_default().to_string());
                    }
                }
            }
        }
        out
    }

    pub async fn pair(&self, kp: &Keypair) -> Client {
        Client::connect(&self.url, &self.pairing.key, kp, Some(&self.pairing.secret)).await
    }

    pub async fn connect(&self, kp: &Keypair) -> Client {
        Client::connect(&self.url, &self.pairing.key, kp, None).await
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = Command::new("tmux").args(["-L", &self.socket, "kill-server"]).stderr(Stdio::null()).status();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub struct Client {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    ch: Channel,
}

impl Client {
    pub async fn connect(url: &str, server: &[u8; 32], kp: &Keypair, secret: Option<&[u8; 32]>) -> Client {
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        let (init, first) = Initiator::start(kp, server, secret).unwrap();
        ws.send(Message::Binary(first.into())).await.unwrap();
        let Some(Ok(Message::Binary(reply))) = ws.next().await else { panic!("no handshake reply") };
        Client { ws, ch: init.finish(&reply).unwrap() }
    }

    pub async fn send(&mut self, m: ClientMsg) {
        for frame in self.ch.seal(&m).unwrap() {
            self.ws.send(Message::Binary(frame.into())).await.unwrap();
        }
    }

    pub async fn recv(&mut self) -> ServerMsg {
        loop {
            match self.ws.next().await {
                Some(Ok(Message::Binary(b))) => {
                    if let Some(m) = self.ch.open(&b).unwrap() {
                        return m;
                    }
                }
                Some(Ok(_)) => {}
                other => panic!("connection ended: {other:?}"),
            }
        }
    }

    /// Reads until `f` picks a message, failing after `secs`.
    pub async fn until<T>(&mut self, secs: u64, mut f: impl FnMut(&ServerMsg) -> Option<T>) -> T {
        let wait = async {
            loop {
                let m = self.recv().await;
                if let Some(t) = f(&m) {
                    return t;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(secs), wait).await.expect("timed out waiting for message")
    }
}

/// Fetched once in the test process, so servers with a temp HOME do not each download into their own hub cache.
static ASR_WEIGHTS: LazyLock<PathBuf> = LazyLock::new(|| cohearme::weights::dir().unwrap());

static TTS: LazyLock<Mutex<Tts>> = LazyLock::new(|| {
    let quiet = speako::Config { log_enabled: false, ..speako::Config::load() };
    Mutex::new(Tts::from_config(&quiet, Pool::new(4)).unwrap())
});

/// Spoken `text` at TTS rate with half a second of silence either side.
pub fn speech(text: &str) -> Vec<f32> {
    let tts = TTS.lock().unwrap();
    let voice = Voice::builtin("am_michael").unwrap();
    let mut pcm = vec![0.0; RATE as usize / 2];
    pcm.extend(tts.speak(text, &voice, 1.0).flatten());
    pcm.extend(vec![0.0; RATE as usize / 2]);
    pcm
}

pub fn chunks(pcm: &[f32], secs: f32) -> Vec<Vec<u8>> {
    pcm.chunks((RATE as f32 * secs) as usize).map(pcm16).collect()
}

pub fn chunk_msg(turn: u64, project: &str, index: usize, pcm: &[u8]) -> ClientMsg {
    ClientMsg::TurnChunk { turn, project: project.into(), index: index as u32, rate: RATE, pcm: pcm.to_vec() }
}
