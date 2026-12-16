use std::sync::LazyLock;
use std::time::Instant;

pub static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// One stderr line per event: delta seconds, tag, key=value pairs.
#[macro_export]
macro_rules! log {
    ($tag:literal $(, $k:ident = $v:expr)* $(,)?) => {
        eprintln!(concat!("{:.2} ", $tag $(, " ", stringify!($k), "={}")*), $crate::START.elapsed().as_secs_f64() $(, $v)*)
    };
}

mod app;
mod archive;
mod config;
mod engine;
mod groups;
mod pair;
mod projects;
mod session;
mod tmux;
mod turn;
mod ws;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    LazyLock::force(&START);
    let paths = config::Paths::from_env();
    if std::env::args().nth(1).as_deref() == Some("pair") {
        return pair::print(&paths);
    }
    let cfg = config::Config::load(&paths)?;
    std::fs::create_dir_all(&cfg.projects_dir)?;
    std::fs::create_dir_all(paths.state.join("turns"))?;
    let listener = tokio::net::TcpListener::bind(&cfg.listen).await?;
    let addr = listener.local_addr()?;
    let keys = pair::Keys::load(&cfg, &paths, addr.port())?;
    let (tts_tx, tts_rx) = tokio::sync::mpsc::unbounded_channel();
    let engines = engine::start(&cfg, tts_tx)?;
    log!(
        "config",
        file = paths.config.join("config.toml").display(),
        projects = cfg.projects_dir.display(),
        tmux = &cfg.tmux_socket
    );
    let app = app::App::new(cfg, paths, keys, engines);
    app.gc_turns();
    app.migrate_old_archive()?;
    tokio::spawn(app.clone().forward_tts(tts_rx));
    app.adopt_sessions().await;
    tokio::spawn(app.clone().watch_projects());
    let router = axum::Router::new().route("/ws", axum::routing::get(ws::upgrade)).with_state(app);
    log!("listen", addr = addr);
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    // Claude sessions live in tmux and outlive the server; open WebSockets would block a graceful shutdown.
    tokio::select! {
        r = axum::serve(listener, router) => r?,
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
    log!("exit");
    Ok(())
}
