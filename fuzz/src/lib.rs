use tuna_shell_control::{decode_frame, encode_frame};

pub mod extension_sequences;

/// The shell's lifecycle registry, compiled from its real source. The file is
/// toolkit-free, so the fuzz target exercises the same state machine the
/// shell runs rather than a copy.
#[path = "../../crates/shell-gtk/src/extensions/registry.rs"]
pub mod extension_registry;

/// The crash-recovery files the registry reads back, also toolkit-free;
/// `registry.rs` names it as `super::crash_guard`.
#[path = "../../crates/shell-gtk/src/extensions/crash_guard.rs"]
pub mod crash_guard;

/// Successful decodes must remain representable as a valid protocol frame.
pub fn check_frame(data: &[u8]) {
    if let Ok(message) = decode_frame(data) {
        let encoded = encode_frame(&message);
        assert!(decode_frame(&encoded).is_ok());
    }
}

#[cfg(test)]
mod tests {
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
