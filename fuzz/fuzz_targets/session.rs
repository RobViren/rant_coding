#![no_main]

use libfuzzer_sys::fuzz_target;
use std::hint::black_box;

#[path = "../../crates/server/src/session/parse.rs"]
mod parse;

fuzz_target!(|data: &[u8]| {
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(data) {
        match parse::classify(&v) {
            parse::Rec::User(t)
            | parse::Rec::Queued(t)
            | parse::Rec::Assistant(t)
            | parse::Rec::Synthetic(t)
            | parse::Rec::ApiError(t) => drop(black_box(t)),
            parse::Rec::TurnEnd | parse::Rec::Other => {}
        }
        black_box(parse::chat(&v));
        black_box((parse::command_output(&v), parse::is_boundary(&v)));
    }
    black_box(parse::Dialog::of(&String::from_utf8_lossy(data)));
});
