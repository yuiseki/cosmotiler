#![no_main]

#[path = "../../tests/feed/mod.rs"]
mod feed;

libfuzzer_sys::fuzz_target!(|bytes: &[u8]| feed::geotiff(bytes));
