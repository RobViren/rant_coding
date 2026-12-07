#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use soapbox_proto::{Channel, ClientMsg, FRAGMENT, Initiator, Keypair, Reassembly, Responder, ServerMsg, fragments};
use std::sync::{LazyLock, Mutex};

// Every sealed frame is opened in order, so one channel pair stays in nonce sync across inputs.
static PAIR: LazyLock<Mutex<(Channel, Channel)>> = LazyLock::new(|| {
    let server = Keypair::from_private([7; 32]).unwrap();
    let (init, hello) = Initiator::start(&Keypair::from_private([8; 32]).unwrap(), &server.public, None).unwrap();
    let (reply, s) = Responder::read(&server, &hello, None).unwrap().accept().unwrap();
    Mutex::new((init.finish(&reply).unwrap(), s))
});

#[derive(Arbitrary, Debug)]
struct In {
    client: ClientMsg,
    server: ServerMsg,
    size: u16,
}

fuzz_target!(|i: In| {
    let body = postcard::to_stdvec(&i.client).unwrap();
    let size = i.size as usize % FRAGMENT + 1;
    let parts = fragments(&body, size);
    let (last, init) = parts.split_last().unwrap();
    let mut r = Reassembly::default();
    for p in init {
        assert!(p.len() == size + 1 && p[0] == 1);
        assert_eq!(r.push(p).unwrap(), None);
    }
    assert_eq!(r.push(last).unwrap().as_deref(), Some(&body[..]));
    assert_eq!(postcard::from_bytes::<ClientMsg>(&body).unwrap(), i.client);

    let (client, server) = &mut *PAIR.lock().unwrap();
    let frames = client.seal(&i.client).unwrap();
    let got: Vec<_> = frames.iter().map(|f| server.open::<ClientMsg>(f).unwrap()).collect();
    assert!(got[..got.len() - 1].iter().all(Option::is_none));
    assert_eq!(got.last().unwrap().as_ref(), Some(&i.client));
    let frames = server.seal(&i.server).unwrap();
    let got: Vec<_> = frames.iter().map(|f| client.open::<ServerMsg>(f).unwrap()).collect();
    assert_eq!(got.last().unwrap().as_ref(), Some(&i.server));
});
