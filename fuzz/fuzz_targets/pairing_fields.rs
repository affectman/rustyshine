#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| rustyshine_protocol::fuzzing::pairing_fields(data));
