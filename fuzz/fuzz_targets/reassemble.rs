#![no_main]

use libfuzzer_sys::fuzz_target;
use soapbox_proto::{ClientMsg, MAX_MESSAGE, Reassembly};

// Records of flag byte, u16 length, payload (zero padded when the input runs out), so a small input can still
// push a reassembly past MAX_MESSAGE.
fuzz_target!(|data: &[u8]| {
    let mut r = Reassembly::default();
    let mut rest = data;
    while let [flag, a, b, tail @ ..] = rest {
        let len = u16::from_le_bytes([*a, *b]) as usize;
        let take = len.min(tail.len());
        let mut plain = vec![*flag];
        plain.extend_from_slice(&tail[..take]);
        plain.resize(len + 1, 0);
        rest = &tail[take..];
        if let Ok(Some(body)) = r.push(&plain) {
            assert!(body.len() <= MAX_MESSAGE);
            let _ = postcard::from_bytes::<ClientMsg>(&body);
        }
    }
    assert!(r.push(&[]).is_err());
});
