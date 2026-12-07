#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use soapbox_proto::Pairing;

#[derive(Arbitrary, Debug)]
struct In {
    link: String,
    url: String,
    key: [u8; 32],
    secret: [u8; 32],
}

fuzz_target!(|i: In| {
    if let Some(p) = Pairing::parse(&i.link) {
        assert_eq!(Pairing::parse(&p.link()), Some(p));
    }
    let p = Pairing { url: i.url, key: i.key, secret: i.secret };
    assert_eq!(Pairing::parse(&p.link()), Some(p));
});
