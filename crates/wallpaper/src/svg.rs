//! Bounded transport to the separately packaged GNOME image loader helper
//! (Glycin, as GNOME 51 loads wallpapers): SVG/SVGZ, and the formats no
//! in-process codec reads, such as AVIF and HEIF. Call only from decoding
//! workers; FontConfig and all filesystem work stay in the helper process.
//! No GdkPixbuf/GTK dependency enters the compositor.
//! Rendered SVGs depend on the native loader and fonts, so callers must not
//! persist them in caches keyed only by the source file (see
//! [`crate::is_raster`]).
use std::{
    io::{Read, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const MAX_INPUT: usize = 64 * 1024 * 1024;
const HEADER: usize = 24;
const TIMEOUT: Duration = Duration::from_secs(5);
/// How often a picture's helper is run before the decode is given up. The
/// compositor draws the background colour over the output for a picture that
/// did not decode, and keeps that frame until the picture changes, so one
/// helper that overran [`TIMEOUT`] on a loaded host (a first Glycin start
/// beside another one, for two outputs) must not decide it.
const ATTEMPTS: u32 = 3;

fn helper_path() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    Some(executable.parent()?.join("tuna-wallpaper-svg"))
}

/// The rendered picture and its intrinsic size. A picture larger than
/// the retained budget comes back smaller: an SVG rendered at that
/// size (lossless for a vector picture), an AVIF/HEIF shrunk.
pub fn decode(bytes: &[u8]) -> Option<(image::DynamicImage, [u32; 2])> {
    decode_with(&helper_path()?, bytes)
}

fn decode_with(helper: &Path, bytes: &[u8]) -> Option<(image::DynamicImage, [u32; 2])> {
    let output = exchange(
        helper,
        &[],
        bytes,
        crate::MAX_DECODED_BYTES + HEADER,
        ATTEMPTS,
    )?;
    parse_output(output)
}

/// One exchange with the helper in another of its modes (`--cursor`):
/// `bytes` on its stdin, at most `maximum` bytes of its stdout back, under
/// the same wall-time bound and process-group cleanup as [`decode`].
/// Blocks; call only from a worker thread.
pub fn exchange_mode(mode: &str, bytes: &[u8], maximum: usize) -> Option<Vec<u8>> {
    exchange(&helper_path()?, &[mode], bytes, maximum, 1)
}

/// Accept only the exact header, an admitted source (intrinsic) size, and
/// straight RGBA8 rows of admitted retained dimensions (the same
/// admissions as raster decodes).
fn parse_output(mut output: Vec<u8>) -> Option<(image::DynamicImage, [u32; 2])> {
    if output.get(..8)? != b"RSVG0002" {
        return None;
    }
    let word = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(output.get(at..at + 4)?.try_into().ok()?))
    };
    let (w, h, iw, ih) = (word(8)?, word(12)?, word(16)?, word(20)?);
    let bytes = crate::admit_dimensions(w, h)?;
    crate::admit_source(iw, ih)?;
    if output.len() != HEADER + bytes {
        return None;
    }
    output.drain(..HEADER);
    let image = image::RgbaImage::from_raw(w, h, output).map(image::DynamicImage::ImageRgba8)?;
    Some((image, [iw, ih]))
}

fn nonblocking(fd: &impl std::os::fd::AsFd) -> Option<()> {
    let flags = rustix::fs::fcntl_getfl(fd).ok()?;
    rustix::fs::fcntl_setfl(fd, flags | rustix::fs::OFlags::NONBLOCK).ok()
}

/// [`exchange_once`], again while the helper itself fails (it overran the
/// wall time, or exited unsuccessfully) and `attempts` remain. A helper that
/// does not start, or an output over its bound, is not a failure to retry.
fn exchange(
    helper: &Path,
    args: &[&str],
    bytes: &[u8],
    maximum: usize,
    attempts: u32,
) -> Option<Vec<u8>> {
    for attempt in 1..=attempts {
        let mut failed = false;
        let output = exchange_once(helper, args, bytes, maximum, &mut failed);
        if output.is_some() || !failed {
            return output;
        }
        if attempt < attempts {
            eprintln!(
                "tuna-wallpaper: GNOME image helper failed, run {attempt} of {attempts}; again"
            );
        }
    }
    None
}

/// One run of the helper. `failed` is set when the helper ran and did not
/// finish its work.
fn exchange_once(
    helper: &Path,
    args: &[&str],
    bytes: &[u8],
    maximum: usize,
    failed: &mut bool,
) -> Option<Vec<u8>> {
    if bytes.len() > MAX_INPUT {
        return None;
    }
    let mut command = Command::new(helper);
    command
        .args(args)
        .process_group(0)
        // Two glibc arenas keep the helper's address space proportionate to
        // its use under its 1 GiB RLIMIT_AS (tuna-wallpaper-svg's limits).
        .env("MALLOC_ARENA_MAX", "2")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("tuna-wallpaper: GNOME image helper unavailable: {error}");
            return None;
        }
    };
    // On every exit (including pipe/setup errors), kill and reap the helper.
    // Nonblocking pipes enforce the wall timeout during BOTH input and output,
    // without accumulating extra blocking transport threads behind old jobs.
    let mut reaped = false;
    let result = (|| {
        let mut input = Some(child.stdin.take()?);
        let mut output = child.stdout.take()?;
        nonblocking(input.as_ref()?)?;
        nonblocking(&output)?;
        let started = Instant::now();
        let mut sent = 0;
        let mut received = Vec::new();
        let mut eof = false;
        let mut buffer = [0; 65536];
        loop {
            if started.elapsed() >= TIMEOUT {
                eprintln!("tuna-wallpaper: GNOME image helper wall-time bound exceeded");
                *failed = true;
                return None;
            }
            if let Some(pipe) = input.as_mut() {
                if sent == bytes.len() {
                    input.take();
                } else {
                    match pipe.write(&bytes[sent..]) {
                        Ok(0) => return None,
                        Ok(count) => sent += count,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => return None,
                    }
                }
            }
            // Read available output each iteration so a full pipe cannot
            // deadlock a completed decoder. Check the bound before allocation.
            loop {
                match output.read(&mut buffer) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(count) => {
                        if received.len().checked_add(count)? > maximum {
                            return None;
                        }
                        received.extend_from_slice(&buffer[..count]);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => return None,
                }
            }
            if let Some(status) = child.try_wait().ok()? {
                reaped = true;
                if !status.success() {
                    eprintln!("tuna-wallpaper: GNOME image helper rejected input ({status})");
                    *failed = true;
                    return None;
                }
                if eof && sent == bytes.len() {
                    return Some(received);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    })();
    // This owned group supplements actual Glycin/bwrap's parent-death chain
    // and PID-namespace cleanup. Never kill unrelated processes by UID.
    // A reaped PID/group number may be reused: only signal while this owned
    // child still reserves its identity. Normal exit uses the native parent-
    // death chain for descendants, whose actual cleanup the receipt checks.
    if !reaped {
        unsafe {
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
        let _ = child.kill();
    }
    let _ = child.wait();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protocol_requires_exact_bounded_rgba_and_intrinsic_size() {
        let mut output = b"RSVG0002".to_vec();
        for word in [2u32, 1, 5652, 3000] {
            output.extend_from_slice(&word.to_le_bytes());
        }
        output.extend_from_slice(&[25, 87, 200, 255, 200, 10, 20, 128]);
        let (image, intrinsic) = parse_output(output.clone()).unwrap();
        let image = image.to_rgba8();
        assert_eq!(image.dimensions(), (2, 1));
        assert_eq!(intrinsic, [5652, 3000]);
        assert_eq!(image.as_raw(), &output[HEADER..]);
        assert!(parse_output(output[..output.len() - 1].to_vec()).is_none());
        output.push(0);
        assert!(parse_output(output.clone()).is_none());
        output.pop();
        // The version-1 header (no intrinsic size) is refused.
        let mut v1 = output.clone();
        v1[..8].copy_from_slice(b"RSVG0001");
        assert!(parse_output(v1).is_none());
        // Intrinsic sizes outside the source admission are refused.
        for (at, bad) in [(16, 0u32), (20, 0), (16, crate::MAX_SOURCE_SIDE + 1)] {
            let mut wrong = output.clone();
            wrong[at..at + 4].copy_from_slice(&bad.to_le_bytes());
            assert!(parse_output(wrong).is_none());
        }
        output[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_output(output.clone()).is_none());
        output[8..12].copy_from_slice(&0u32.to_le_bytes());
        assert!(parse_output(output.clone()).is_none());
        // Within the area bound yet beyond the raster geometry cap.
        output[8..12].copy_from_slice(&7681u32.to_le_bytes());
        assert!(parse_output(output).is_none());
    }

    /// A helper script that fails `failures` times, then renders one
    /// opaque magenta pixel, counting its runs in `runs`.
    fn flaky_helper(dir: &Path, failures: u32) -> PathBuf {
        let path = dir.join("helper");
        let script = format!(
            "#!/bin/sh\ncat >/dev/null\nruns=$(cat '{runs}' 2>/dev/null || echo 0)\nruns=$((runs + 1))\n\
             echo $runs >'{runs}'\n[ $runs -le {failures} ] && exit 1\n\
             printf 'RSVG0002\\1\\0\\0\\0\\1\\0\\0\\0\\1\\0\\0\\0\\1\\0\\0\\0\\377\\0\\377\\377'\n",
            runs = dir.join("runs").display(),
        );
        // Only `sh` opens the script for writing. If this process did, a fork
        // in another test's thread could keep it open, and running it would
        // fail with ETXTBSY.
        let mut writer = Command::new("/bin/sh")
            .args(["-c", "cat >\"$1\" && chmod 755 \"$1\"", "write-helper"])
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = writer.stdin.take().unwrap();
        input.write_all(script.as_bytes()).unwrap();
        drop(input);
        assert!(writer.wait().unwrap().success());
        path
    }

    fn runs(dir: &Path) -> u32 {
        std::fs::read_to_string(dir.join("runs"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    /// The helper failing once (a wall-time overrun on a loaded host, a
    /// loader that did not start) must not leave a picture undecoded: the
    /// compositor keeps the result of a decode as the picture it draws, and
    /// a failure drew the background colour over the whole output until
    /// the picture changed.
    #[test]
    fn a_helper_that_fails_once_is_run_again() {
        let dir = tempfile::tempdir().unwrap();
        let helper = flaky_helper(dir.path(), 1);
        let (image, intrinsic) = decode_with(&helper, b"<svg/>").expect("the second run decodes");
        assert_eq!(intrinsic, [1, 1]);
        assert_eq!(image.to_rgba8().as_raw(), &[255, 0, 255, 255]);
        assert_eq!(runs(dir.path()), 2);
    }

    #[test]
    fn a_helper_that_keeps_failing_is_run_a_bounded_number_of_times() {
        let dir = tempfile::tempdir().unwrap();
        let helper = flaky_helper(dir.path(), u32::MAX);
        assert!(decode_with(&helper, b"<svg/>").is_none());
        assert_eq!(runs(dir.path()), ATTEMPTS);
    }

    #[test]
    fn a_missing_helper_is_not_run_again() {
        let dir = tempfile::tempdir().unwrap();
        assert!(decode_with(&dir.path().join("absent"), b"<svg/>").is_none());
    }
}
