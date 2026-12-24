//! The config file, `config.toml`, as the user wrote it. Reading it gives
//! settings or an error, never a panic.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let _ = revu::fuzzing::parse_config(text);
});
