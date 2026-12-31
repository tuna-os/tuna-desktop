use tuna_shell_control::{decode_frame, encode_frame};

pub mod extension_sequences;

/// The shell's lifecycle registry, compiled from its real source. The file is
/// toolkit-free, so the fuzz target exercises the same state machine the
/// shell runs rather than a copy.
#[path = "../../crates/shell-common/src/extensions/registry.rs"]
pub mod extension_registry;

/// The crash-recovery files the registry reads back, also toolkit-free;
/// `registry.rs` names it as `super::crash_guard`.
#[path = "../../crates/shell-common/src/extensions/crash_guard.rs"]
pub mod crash_guard;

/// Successful decodes must remain representable as a valid protocol frame.
pub fn check_frame(data: &[u8]) {
    if let Ok(message) = decode_frame(data) {
        let encoded = encode_frame(&message);
        assert!(decode_frame(&encoded).is_ok());
    }
}

/// CUPS reply bytes: decoded as a bare IPP message, and as an HTTP reply
/// whose body is one, so mutations reach both parsers.
pub fn check_ipp_response(data: &[u8]) {
    let _ = tuna_ipp::decode_response(data);
    if let Ok((_, head_len, _)) = tuna_ipp::parse_response_head(data) {
        // The client slices the reply at this offset.
        let _ = tuna_ipp::decode_response(&data[head_len..]);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ipp_response_seeds_reach_both_parsers() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/seeds/ipp_response");
        let (mut messages, mut heads) = (0, 0);
        for entry in std::fs::read_dir(dir).expect("seeds") {
            let data = std::fs::read(entry.expect("entry").path()).expect("seed");
            super::check_ipp_response(&data);
            messages += usize::from(tuna_ipp::decode_response(&data).is_ok());
            heads += usize::from(tuna_ipp::parse_response_head(&data).is_ok());
        }
        assert!(messages >= 4, "{messages} seeds decode as IPP");
        assert!(heads >= 2, "{heads} seeds parse as HTTP");
    }

    use super::extension_sequences::{check_sequence, FuzzArea, FuzzRequest, Op, SequenceInput};

    #[test]
    fn a_fixed_extension_request_sequence_is_handled_without_panic() {
        check_sequence(SequenceInput {
            ops: vec![
                Op::Request {
                    extension: 0,
                    request: FuzzRequest::SetIndicator {
                        key: "indicator".into(),
                        icon: "network-vpn-symbolic".into(),
                        label: "VPN".into(),
                        tooltip: "Connected".into(),
                        area: FuzzArea::Panel,
                    },
                },
                Op::Request {
                    extension: 0,
                    request: FuzzRequest::Remove {
                        key: "indicator".into(),
                    },
                },
            ],
        });
    }
}
