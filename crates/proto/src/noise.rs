//! Noise IK over WebSocket binary frames. The client pins the server key from pairing. The first client frame
//! is a mode byte then the Noise message: Paired runs plain IK and the server checks the client key against its
//! paired list; Pairing runs IKpsk1 with the one time secret as psk (mixed into the first message, so the server verifies it on read) and then records the client key.
//! After the handshake every frame is one Noise transport message whose plaintext is a continuation flag byte
//! plus a fragment of a postcard encoded message.

use serde::Serialize;
use serde::de::DeserializeOwned;
use snow::params::DHChoice;
use snow::resolvers::{CryptoResolver, DefaultResolver};
use snow::{Builder, HandshakeState, TransportState};
use std::io;

const IK: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";
const IK_PSK: &str = "Noise_IKpsk1_25519_ChaChaPoly_BLAKE2s";
const MAX_NOISE: usize = 65535;
pub const FRAGMENT: usize = 65000;
/// Largest reassembled message. Real ones stay near 1 MB; past this the peer is broken or hostile.
pub const MAX_MESSAGE: usize = 16 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Paired = 0,
    Pairing = 1,
}

#[derive(Clone)]
pub struct Keypair {
    pub public: [u8; 32],
    pub private: [u8; 32],
}

fn bad(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

fn key(v: &[u8]) -> io::Result<[u8; 32]> {
    v.try_into().map_err(bad)
}

impl Keypair {
    pub fn generate() -> io::Result<Keypair> {
        let kp = Builder::new(IK.parse().map_err(bad)?).generate_keypair().map_err(bad)?;
        Ok(Keypair { public: key(&kp.public)?, private: key(&kp.private)? })
    }

    pub fn from_private(private: [u8; 32]) -> io::Result<Keypair> {
        let mut dh = DefaultResolver.resolve_dh(&DHChoice::Curve25519).ok_or_else(|| bad("no curve25519"))?;
        dh.set(&private);
        Ok(Keypair { public: key(dh.pubkey())?, private })
    }
}

fn builder<'a>(mode: Mode, me: &'a Keypair, psk: Option<&'a [u8; 32]>) -> io::Result<Builder<'a>> {
    let b = Builder::new(if mode == Mode::Pairing { IK_PSK } else { IK }.parse().map_err(bad)?);
    let b = b.local_private_key(&me.private).map_err(bad)?;
    match (mode, psk) {
        (Mode::Pairing, Some(p)) => b.psk(1, p).map_err(bad),
        (Mode::Pairing, None) => Err(bad("pairing needs a secret")),
        (Mode::Paired, _) => Ok(b),
    }
}

pub struct Initiator(HandshakeState);

impl Initiator {
    /// Returns the first frame to send. A pairing secret selects Pairing mode.
    pub fn start(me: &Keypair, server: &[u8; 32], secret: Option<&[u8; 32]>) -> io::Result<(Initiator, Vec<u8>)> {
        let mode = if secret.is_some() { Mode::Pairing } else { Mode::Paired };
        let mut hs =
            builder(mode, me, secret)?.remote_public_key(server).map_err(bad)?.build_initiator().map_err(bad)?;
        let mut buf = vec![0; MAX_NOISE];
        let n = hs.write_message(&[], &mut buf).map_err(bad)?;
        let mut frame = vec![mode as u8];
        frame.extend_from_slice(&buf[..n]);
        Ok((Initiator(hs), frame))
    }

    pub fn finish(mut self, frame: &[u8]) -> io::Result<Channel> {
        self.0.read_message(frame, &mut vec![0; MAX_NOISE]).map_err(bad)?;
        Channel::new(self.0)
    }
}

pub struct Responder {
    hs: HandshakeState,
    pub mode: Mode,
    pub remote: [u8; 32],
}

impl Responder {
    /// Reads the client's first frame. `secret` is the current pairing secret, used only in Pairing mode, where a
    /// wrong secret fails decryption. The caller checks `remote` against its paired keys in Paired mode.
    pub fn read(me: &Keypair, frame: &[u8], secret: Option<&[u8; 32]>) -> io::Result<Responder> {
        let (&m, msg) = frame.split_first().ok_or_else(|| bad("empty handshake"))?;
        let mode = match m {
            0 => Mode::Paired,
            1 => Mode::Pairing,
            _ => return Err(bad("unknown mode")),
        };
        let mut hs = builder(mode, me, secret)?.build_responder().map_err(bad)?;
        hs.read_message(msg, &mut vec![0; MAX_NOISE]).map_err(bad)?;
        let remote = key(hs.get_remote_static().ok_or_else(|| bad("no remote key"))?)?;
        Ok(Responder { hs, mode, remote })
    }

    pub fn accept(mut self) -> io::Result<(Vec<u8>, Channel)> {
        let mut buf = vec![0; MAX_NOISE];
        let n = self.hs.write_message(&[], &mut buf).map_err(bad)?;
        buf.truncate(n);
        Ok((buf, Channel::new(self.hs)?))
    }
}

pub struct Channel {
    t: TransportState,
    inbox: Reassembly,
    buf: Vec<u8>,
}

impl Channel {
    fn new(hs: HandshakeState) -> io::Result<Channel> {
        Ok(Channel { t: hs.into_transport_mode().map_err(bad)?, inbox: Reassembly::default(), buf: vec![0; MAX_NOISE] })
    }

    /// Encrypted frames for one message, to be sent in order.
    pub fn seal<T: Serialize>(&mut self, msg: &T) -> io::Result<Vec<Vec<u8>>> {
        let body = postcard::to_stdvec(msg).map_err(bad)?;
        fragments(&body, FRAGMENT)
            .iter()
            .map(|plain| {
                let n = self.t.write_message(plain, &mut self.buf).map_err(bad)?;
                Ok(self.buf[..n].to_vec())
            })
            .collect()
    }

    /// Decrypts one frame; returns the message once its last fragment arrives.
    pub fn open<T: DeserializeOwned>(&mut self, frame: &[u8]) -> io::Result<Option<T>> {
        let n = self.t.read_message(frame, &mut self.buf).map_err(bad)?;
        let Some(body) = self.inbox.push(&self.buf[..n])? else { return Ok(None) };
        postcard::from_bytes(&body).map(Some).map_err(bad)
    }
}

/// Plaintexts for one encoded message: each is a continuation flag byte then at most `size` (nonzero) bytes.
pub fn fragments(body: &[u8], size: usize) -> Vec<Vec<u8>> {
    let parts: Vec<&[u8]> = if body.is_empty() { vec![&[]] } else { body.chunks(size).collect() };
    let last = parts.len() - 1;
    parts.iter().enumerate().map(|(i, part)| [&[(i < last) as u8][..], part].concat()).collect()
}

#[derive(Default)]
pub struct Reassembly(Vec<u8>);

impl Reassembly {
    /// Takes one decrypted plaintext; returns the whole body once its last fragment arrives.
    pub fn push(&mut self, plain: &[u8]) -> io::Result<Option<Vec<u8>>> {
        let (&more, part) = plain.split_first().ok_or_else(|| bad("empty frame"))?;
        if self.0.len() + part.len() > MAX_MESSAGE {
            self.0 = Vec::new();
            return Err(bad("message too large"));
        }
        self.0.extend_from_slice(part);
        Ok((more == 0).then(|| std::mem::take(&mut self.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reassembly_is_capped() {
        let mut r = Reassembly::default();
        let more = [&[1][..], &[0; FRAGMENT]].concat();
        let err = (0..=MAX_MESSAGE / FRAGMENT).map(|_| r.push(&more)).find_map(Result::err);
        assert!(err.is_some());
        assert_eq!(r.push(&[0, 5]).unwrap(), Some(vec![5]));
    }
}
