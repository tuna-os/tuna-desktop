//! Web login's address as `webLogin.js` shows it: as text and as a QR code.

/// webLogin.js `QR_CODE_SIZE`.
const QR_CODE_SIZE: usize = 150;
/// webLogin.js `URL_LABEL_LONG_THRESHOLD`.
pub const URL_LABEL_LONG_THRESHOLD: usize = 45;

/// webLogin.js `_formatURLForDisplay`: no scheme, no trailing slash.
pub fn display_url(url: &str) -> String {
    let url = url.strip_suffix('/').unwrap_or(url);
    url.strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url)
        .to_owned()
}

/// The QR code of `text` as dark modules on light, with a quiet zone,
/// scaled by whole pixels to at least [`QR_CODE_SIZE`]: RGB rows and the
/// side length.
pub fn qr_pixels(text: &str) -> Option<(Vec<u8>, usize)> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    let quiet = 2;
    let modules = width + 2 * quiet;
    let scale = QR_CODE_SIZE.div_ceil(modules);
    let side = modules * scale;
    let mut pixels = vec![255u8; side * side * 3];
    for (index, color) in colors.iter().enumerate() {
        if *color != qrcode::Color::Dark {
            continue;
        }
        let (mx, my) = (index % width + quiet, index / width + quiet);
        for y in my * scale..(my + 1) * scale {
            let row = y * side * 3;
            pixels[row + mx * scale * 3..row + (mx + 1) * scale * 3].fill(0);
        }
    }
    Some((pixels, side))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_show_without_scheme_or_trailing_slash() {
        assert_eq!(
            display_url("https://idp.example/device/"),
            "idp.example/device"
        );
        assert_eq!(display_url("http://a.example"), "a.example");
        assert_eq!(display_url("idp.example/x"), "idp.example/x");
    }

    #[test]
    fn qr_codes_are_whole_pixel_modules_with_a_quiet_zone() {
        let (pixels, side) = qr_pixels("https://idp.example/device").unwrap();
        assert!(side >= QR_CODE_SIZE);
        assert_eq!(pixels.len(), side * side * 3);
        // The quiet zone's corner is light; the finder pattern's is dark.
        assert_eq!(pixels[0], 255);
        let scale = side
            / (qrcode::QrCode::new(b"https://idp.example/device")
                .unwrap()
                .width()
                + 4);
        let finder = (2 * scale * side + 2 * scale) * 3;
        assert_eq!(pixels[finder], 0);
    }
}
