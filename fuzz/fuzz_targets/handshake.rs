#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use soapbox_proto::{ClientMsg, Initiator, Keypair, Responder};
use std::sync::LazyLock;

static SERVER: LazyLock<Keypair> = LazyLock::new(|| Keypair::from_private([7; 32]).unwrap());
const SECRET: [u8; 32] = [9; 32];

/// The server's first frame handling: any bytes, or a real client hello with optional corruption.
#[derive(Arbitrary, Debug)]
enum In {
    Raw(Vec<u8>),
    Client { private: [u8; 32], pairing: bool, right_secret: bool, flips: Vec<(u16, u8)>, cut: Option<u16> },
}

fuzz_target!(|i: In| {
    let (frame, client) = match i {
        In::Raw(b) => (b, None),
        In::Client { private, pairing, right_secret, flips, cut } => {
            let me = Keypair::from_private(private).unwrap();
            let secret = if right_secret { SECRET } else { [1; 32] };
            let (init, hello) = Initiator::start(&me, &SERVER.public, pairing.then_some(&secret)).unwrap();
            let mut f = hello.clone();
            for (at, x) in flips {
                let n = f.len();
                f[at as usize % n] ^= x;
            }
            if let Some(c) = cut {
                f.truncate(c as usize);
            }
            let clean = f == hello;
            (f, Some((init, me.public, pairing, right_secret, clean)))
        }
    };
    let read = Responder::read(&SERVER, &frame, Some(&SECRET));
    if let Some((_, _, pairing, right, clean)) = &client {
        assert_eq!(read.is_ok(), *clean && (!pairing || *right), "{read:?}", read = read.as_ref().err());
    }
    let Ok(r) = read else { return };
    let remote = r.remote;
    let (reply, mut server) = r.accept().unwrap();
    let Some((init, public, ..)) = client else { return };
    assert_eq!(remote, public);
    let mut ch = init.finish(&reply).unwrap();
    let msg = ClientMsg::Replay { reply: 1 };
    let frames = ch.seal(&msg).unwrap();
    assert_eq!(server.open::<ClientMsg>(&frames[0]).unwrap(), Some(msg));
});
