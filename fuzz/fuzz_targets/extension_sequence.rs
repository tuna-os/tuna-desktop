#![no_main]
use libfuzzer_sys::fuzz_target;
use tuna_control_fuzz::extension_sequences::{check_sequence, SequenceInput};

fuzz_target!(|input: SequenceInput| {
    check_sequence(input);
});
