use tuna_shell_control::{decode_frame, encode_frame};

/// Successful decodes must remain representable as a valid protocol frame.
pub fn check_frame(data: &[u8]) {
    if let Ok(message) = decode_frame(data) {
        let encoded = encode_frame(&message);
        assert!(decode_frame(&encoded).is_ok());
    }
}

/// Exercise both the HTTP response-head parser and the IPP response decoder.
pub fn check_ipp_response(data: &[u8]) {
    let _ = tuna_ipp::decode_response(data);
    let mut offset = 0;
    while let Ok((status, head_len, _content_len)) = tuna_ipp::parse_response_head(&data[offset..])
    {
        offset += head_len;
        if !(100..200).contains(&status) {
            let _ = tuna_ipp::decode_response(&data[offset..]);
            break;
        }
    }
}
