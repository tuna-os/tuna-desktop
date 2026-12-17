//! CI exercises the real built helper and installed SVG/font loader. These
//! small intrinsic pixel contracts do not qualify Settings/native/shipping.
use std::io::Write;

fn helper(bytes: &[u8]) -> std::process::Output {
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_tuna-wallpaper-svg"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    child.wait_with_output().unwrap()
}

/// Version 2: the retained size, then the intrinsic size placement uses.
fn rgba_sized(bytes: &[u8], width: u32, height: u32, intrinsic: [u32; 2]) -> Vec<u8> {
    let output = helper(bytes);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(&output.stdout[..8], b"RSVG0002");
    assert_eq!(&output.stdout[8..12], &width.to_le_bytes());
    assert_eq!(&output.stdout[12..16], &height.to_le_bytes());
    assert_eq!(&output.stdout[16..20], &intrinsic[0].to_le_bytes());
    assert_eq!(&output.stdout[20..24], &intrinsic[1].to_le_bytes());
    assert_eq!(
        output.stdout.len(),
        24 + width as usize * height as usize * 4
    );
    output.stdout[24..].to_vec()
}

fn rgba(bytes: &[u8], width: u32, height: u32) -> Vec<u8> {
    rgba_sized(bytes, width, height, [width, height])
}

#[test]
fn actual_svg_loader_intrinsic_viewbox_css_internal_use_and_alpha() {
    for size in ["width='20' height='10'", "viewBox='0 0 20 10'"] {
        let svg = format!("<svg xmlns='http://www.w3.org/2000/svg' {size}><style>.paint {{ fill:rgb(25,87,200) }}</style><defs><rect id='r' width='20' height='10' class='paint'/></defs><use href='#r'/></svg>");
        let pixels = rgba(svg.as_bytes(), 20, 10);
        assert!(pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [25, 87, 200, 255]));
    }
    let pixels = rgba(b"<svg xmlns='http://www.w3.org/2000/svg' width='2' height='1'><rect width='1' height='1' fill='#c80a14' fill-opacity='0.5'/></svg>",2,1);
    assert_eq!(&pixels[4..], &[0, 0, 0, 0]);
    assert!(pixels[3] == 127 || pixels[3] == 128);
    // Cairo's premultiplied storage is converted by the actual loader to
    // straight RGBA. Allow its unavoidable one-byte unpremultiplication error.
    assert!((pixels[0] as i16 - 200).abs() <= 1);
    assert!((pixels[1] as i16 - 10).abs() <= 1);
    assert!((pixels[2] as i16 - 20).abs() <= 1);
}

#[test]
fn actual_svg_loader_text_uses_native_fonts_and_stream_has_no_base_uri() {
    let pixels = rgba(b"<svg xmlns='http://www.w3.org/2000/svg' width='120' height='32'><text x='2' y='24' font-family='sans-serif' font-size='22'>Tuna</text></svg>",120,32);
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] != 0)
            .count()
            > 100
    );
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_tuna-wallpaper-svg"))
        .arg("--identity")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout.len(), 65);
    assert!(output.stdout[..64].iter().all(u8::is_ascii_hexdigit));
}

#[test]
fn actual_svg_stream_accepts_embedded_image_but_has_no_file_base() {
    let directory = tempfile::tempdir().unwrap();
    let png = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 8, 2,
        0, 0, 0, 253, 212, 154, 115, 0, 0, 0, 18, 73, 68, 65, 84, 120, 156, 99, 56, 193, 37, 114,
        130, 75, 132, 1, 66, 1, 0, 28, 6, 3, 153, 27, 167, 232, 225, 0, 0, 0, 0, 73, 69, 78, 68,
        174, 66, 96, 130,
    ];
    let path = directory.path().join("actual-image.png");
    std::fs::write(&path, png).unwrap();
    for href in [
        "actual-image.png".to_owned(),
        format!("file://{}", path.display()),
    ] {
        let svg=format!("<svg xmlns='http://www.w3.org/2000/svg' width='2' height='2'><image href='{href}' width='2' height='2'/></svg>");
        assert!(rgba(svg.as_bytes(), 2, 2).iter().all(|v| *v == 0));
    }
    let svg=b"<svg xmlns='http://www.w3.org/2000/svg' width='2' height='2'><image href='data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEklEQVR4nGM4wSVygkuEAUIBABwGA5kbp+jhAAAAAElFTkSuQmCC' width='2' height='2'/></svg>";
    assert!(rgba(svg, 2, 2)
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| *p == [200, 10, 20, 255]));
}

/// Bluefin's November pictures (11-bluefin-day.svg) are 5652x3000: 68 MB
/// as RGBA8, 4% over the retained budget. GNOME renders them; the helper
/// renders them at the largest size within the budget instead of refusing,
/// and reports the intrinsic size for placement.
#[test]
fn actual_svg_beyond_the_retained_budget_renders_at_the_retained_size() {
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg' width='5652' height='3000'><rect width='5652' height='3000' fill='rgb(42,127,212)'/><rect x='2826' width='2826' height='3000' fill='rgb(212,106,42)'/></svg>";
    // tuna_wallpaper::retained_size(5652, 3000).
    let (w, h) = (5622, 2984);
    let pixels = rgba_sized(svg, w, h, [5652, 3000]);
    let at = |x: u32, y: u32| {
        let i = (y * w + x) as usize * 4;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    };
    assert_eq!(at(10, 10), [42, 127, 212, 255]);
    assert_eq!(at(w - 10, h - 10), [212, 106, 42, 255]);
}

#[test]
fn actual_svg_helper_rejects_malformed_and_excessive_intrinsic_dimensions() {
    for bytes in [
        b"<svg".as_slice(),
        b"<svg xmlns='http://www.w3.org/2000/svg' width='90000' height='90000'/>".as_slice(),
    ] {
        let output = helper(bytes);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
    }
}
