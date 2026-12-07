use std::io;
use std::path::Path;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Env vars that make a spawned claude think it is a nested child, after which it stops writing its jsonl.
pub fn leaked(k: &str) -> bool {
    k == "CLAUDECODE"
        || k.starts_with("CLAUDE_CODE_")
        || matches!(k, "CLAUDE_PID" | "CLAUDE_EFFORT" | "AI_AGENT" | "TMUX" | "TMUX_PANE")
}

/// tmux on a private socket. The tmux server inherits the cleaned env of whichever call starts it. Every target
/// is exact (`=name`): without it tmux falls back to prefix matching and hits another project's session.
#[derive(Clone)]
pub struct Tmux {
    pub socket: String,
}

impl Tmux {
    fn cmd(&self, args: &[&str]) -> Command {
        self.cmd_in(Command::new("tmux"), args)
    }

    fn cmd_in(&self, mut c: Command, args: &[&str]) -> Command {
        c.arg("-L").arg(&self.socket).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for (k, _) in std::env::vars_os() {
            if k.to_str().is_some_and(leaked) {
                c.env_remove(k);
            }
        }
        c
    }

    async fn run(&self, args: &[&str]) -> io::Result<String> {
        let out = self.cmd(args).output().await?;
        if !out.status.success() {
            return Err(io::Error::other(format!("tmux {}: {}", args[0], String::from_utf8_lossy(&out.stderr).trim())));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub async fn has(&self, name: &str) -> bool {
        self.run(&["has-session", "-t", &format!("={name}")]).await.is_ok()
    }

    pub async fn sessions(&self) -> Vec<String> {
        self.run(&["list-sessions", "-F", "#{session_name}"])
            .await
            .map_or_else(|_| Vec::new(), |s| s.lines().map(Into::into).collect())
    }

    pub async fn kill(&self, name: &str) {
        let _ = self.run(&["kill-session", "-t", &format!("={name}")]).await;
    }

    pub async fn new_session(&self, name: &str, dir: &Path, argv: &[String]) -> io::Result<()> {
        let dir = dir.to_string_lossy();
        let mut args = vec!["new-session", "-d", "-s", name, "-x", "200", "-y", "50", "-c", &dir, "--"];
        args.extend(argv.iter().map(String::as_str));
        let out = self.spawner(&args).output().await?;
        if !out.status.success() {
            return Err(io::Error::other(format!("tmux new-session: {}", String::from_utf8_lossy(&out.stderr).trim())));
        }
        Ok(())
    }

    /// Under a systemd service, a tmux server forked from it lives in the service's cgroup and dies with every
    /// restart, taking all claude sessions down. Starting it in its own transient scope lets sessions outlive the
    /// server, which adopts them again on start.
    fn spawner(&self, args: &[&str]) -> Command {
        if std::env::var_os("INVOCATION_ID").is_none() {
            return self.cmd(args);
        }
        let mut c = Command::new("systemd-run");
        c.args(["--user", "--scope", "--quiet", "--collect", "--", "tmux"]);
        self.cmd_in(c, args)
    }

    pub async fn keys(&self, name: &str, keys: &[&str]) -> io::Result<()> {
        let target = format!("={name}:");
        let mut args = vec!["send-keys", "-t", &target];
        args.extend_from_slice(keys);
        self.run(&args).await.map(drop)
    }

    pub async fn literal(&self, name: &str, text: &str) -> io::Result<()> {
        self.run(&["send-keys", "-t", &format!("={name}:"), "-l", text]).await.map(drop)
    }

    /// load-buffer from stdin then a bracketed paste: no argv length limit, unlike send-keys -l.
    pub async fn paste(&self, name: &str, text: &str) -> io::Result<()> {
        let buf = format!("sb-{name}");
        let mut c = self.cmd(&["load-buffer", "-b", &buf, "-"]);
        let mut child = c.stdin(Stdio::piped()).spawn()?;
        child.stdin.take().expect("stdin").write_all(text.as_bytes()).await?;
        if !child.wait().await?.success() {
            return Err(io::Error::other("tmux load-buffer failed"));
        }
        self.run(&["paste-buffer", "-p", "-d", "-b", &buf, "-t", &format!("={name}:")]).await.map(drop)
    }

    pub async fn capture(&self, name: &str) -> String {
        self.run(&["capture-pane", "-p", "-t", &format!("={name}:")]).await.unwrap_or_default()
    }
}
