#![no_main]

use libfuzzer_sys::fuzz_target;
use serde::Serialize;
use serde::de::DeserializeOwned;
use soapbox_proto::{ClientMsg, ServerMsg};
use std::fmt::Debug;

fn check<T: Serialize + DeserializeOwned + PartialEq + Debug>(data: &[u8]) {
    if let Ok(m) = postcard::from_bytes::<T>(data) {
        assert_eq!(postcard::from_bytes::<T>(&postcard::to_stdvec(&m).unwrap()).unwrap(), m);
    }
}

fuzz_target!(|data: &[u8]| {
    check::<ClientMsg>(data);
    check::<ServerMsg>(data);
});
