use crate::config::{Config, Paths, random, write_atomic};
use soapbox_proto::{Keypair, Pairing, hex, unhex};
use std::io::IsTerminal;
use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::Mutex;

pub struct Keys {
    pub me: Keypair,
    clients_file: PathBuf,
    link_file: PathBuf,
    url: String,
    clients: Mutex<Vec<[u8; 32]>>,
    secret: Mutex<[u8; 32]>,
}

impl Keys {
    /// Server keypair from the data dir (generated on first run), paired client keys, and a fresh pairing secret.
    pub fn load(cfg: &Config, paths: &Paths, port: u16) -> anyhow::Result<Keys> {
        std::fs::create_dir_all(&paths.data)?;
        std::fs::create_dir_all(&paths.state)?;
        let key_file = paths.data.join("server.key");
        let me = match std::fs::read_to_string(&key_file).ok().and_then(|s| unhex::<32>(s.trim())) {
            Some(private) => Keypair::from_private(private)?,
            None => {
                let kp = Keypair::generate()?;
                write_atomic(&key_file, hex(&kp.private).as_bytes())?;
                std::fs::set_permissions(&key_file, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
                kp
            }
        };
        let clients_file = paths.data.join("clients");
        let clients = std::fs::read_to_string(&clients_file)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| unhex(l.split_whitespace().next()?))
            .collect();
        let url =
            if cfg.public_url.is_empty() { format!("ws://{}:{port}/ws", lan_ip()) } else { cfg.public_url.clone() };
        let keys = Keys {
            me,
            clients_file,
            link_file: paths.state.join("pair.link"),
            url,
            clients: Mutex::new(clients),
            secret: Mutex::new([0; 32]),
        };
        keys.rotate()?;
        Ok(keys)
    }

    pub fn secret(&self) -> [u8; 32] {
        *self.secret.lock().unwrap()
    }

    pub fn is_client(&self, k: &[u8; 32]) -> bool {
        self.clients.lock().unwrap().contains(k)
    }

    pub fn add_client(&self, k: [u8; 32]) -> anyhow::Result<()> {
        let mut c = self.clients.lock().unwrap();
        if !c.contains(&k) {
            c.push(k);
            let text: String = c.iter().map(|k| hex(k) + "\n").collect();
            write_atomic(&self.clients_file, text.as_bytes())?;
        }
        drop(c);
        self.rotate()
    }

    /// New one time secret, written as a link to the state dir. Nothing secret is served over the
    /// network: a fresh setup pairs from the terminal QR, or later by running `soapbox pair` on the server.
    fn rotate(&self) -> anyhow::Result<()> {
        let secret = random::<32>();
        *self.secret.lock().unwrap() = secret;
        let link = Pairing { url: self.url.clone(), key: self.me.public, secret }.link();
        write_atomic(&self.link_file, link.as_bytes())?;
        let qr = qrcode::QrCode::new(&link)?;
        if std::io::stderr().is_terminal() && self.clients.lock().unwrap().is_empty() {
            eprintln!("{}", qr.render::<qrcode::render::unicode::Dense1x2>().quiet_zone(true).build());
        }
        crate::log!("pair", link = self.link_file.display(), url = &self.url);
        Ok(())
    }
}

pub fn lan_ip() -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").and_then(|_| s.local_addr()))
        .map_or_else(|_| "127.0.0.1".into(), |a| a.ip().to_string())
}

/// `soapbox pair`: prints the running server's current pairing link and QR, for adding a phone on a headless box.
pub fn print(paths: &Paths) -> anyhow::Result<()> {
    let link = std::fs::read_to_string(paths.state.join("pair.link"))
        .map_err(|e| anyhow::anyhow!("no pairing link yet, start the server first: {e}"))?;
    let qr = qrcode::QrCode::new(link.trim())?;
    println!("{}\n{}", qr.render::<qrcode::render::unicode::Dense1x2>().quiet_zone(true).build(), link.trim());
    Ok(())
}
