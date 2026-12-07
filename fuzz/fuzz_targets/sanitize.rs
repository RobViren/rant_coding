#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../../crates/server/src/session/parse.rs"]
mod parse;

fuzz_target!(|text: &str| {
    let out = parse::sanitize(text);
    assert!(out.chars().all(|c| c == '\n' || c == '\t' || !c.is_control()), "{out:?}");
    assert!(!out.contains('\r'));
    assert_eq!(parse::sanitize(&out), out);
});
