//! Taildrop's name checks, free-name choice, streaming and the receive
//! loop against a fake LocalAPI inbox.

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};

use super::*;

#[test]
fn only_single_plain_components_are_names() {
    for ok in ["a.txt", "photo (1).jpg", ".hidden", "ünï.txt", "no-ext"] {
        assert!(valid_name(ok), "{ok}");
    }
    let long = "x".repeat(300);
    for bad in [
        "",
        ".",
        "..",
        "../x",
        "a/b",
        "/etc/passwd",
        "a\\b",
        "a\nb",
        "a\0b",
        long.as_str(),
    ] {
        assert!(!valid_name(bad), "{bad:?}");
    }
}

#[test]
fn names_are_url_encoded() {
    assert_eq!(encode("a b/ü.txt"), "a%20b%2F%C3%BC.txt");
    assert_eq!(encode("plain-1_2.~x"), "plain-1_2.~x");
}

#[test]
fn numbering_goes_before_the_extension() {
    assert_eq!(numbered("a.txt", 0), "a.txt");
    assert_eq!(numbered("a.txt", 1), "a (1).txt");
    assert_eq!(numbered("a.tar.gz", 2), "a.tar (2).gz");
    assert_eq!(numbered("README", 1), "README (1)");
    assert_eq!(numbered(".bashrc", 1), ".bashrc (1)");
}

#[test]
fn place_picks_a_free_name_and_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "mine").unwrap();
    fs::write(dir.path().join("a (1).txt"), "also mine").unwrap();
    let part = dir.path().join(".a.txt.part");
    fs::write(&part, "new").unwrap();
    assert_eq!(place(dir.path(), &part, "a.txt").unwrap(), "a (2).txt");
    assert!(!part.exists());
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "mine"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("a (2).txt")).unwrap(),
        "new"
    );
}

#[test]
fn a_failed_stream_leaves_no_file() {
    struct Dies(usize);
    impl Read for Dies {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0 == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.0 -= 1;
            buf[..4].copy_from_slice(b"data");
            Ok(4)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let part = dir.path().join(".x.part");
    assert!(stream_to(&mut Dies(3), &part).is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    assert_eq!(stream_to(&mut &b"12345"[..], &part).unwrap(), 5);
}

#[test]
fn notices_collapse_batches() {
    assert_eq!(notice(&[]), None);
    assert_eq!(
        notice(&["a.txt".into()]),
        Some(("Received a.txt".into(), "Saved to Downloads".into()))
    );
    assert_eq!(
        notice(&["a".into(), "b".into()]).unwrap().0,
        "Received 2 files"
    );
}

/// A fake inbox: name, bytes, and whether to send it chunked or cut short.
#[derive(Clone)]
struct Item {
    name: &'static str,
    data: &'static [u8],
    mode: Mode,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Length,
    Chunked,
    Short,
}

fn fake_inbox(path: &Path, items: Vec<Item>) -> Arc<Mutex<Vec<String>>> {
    let listener = UnixListener::bind(path).unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    let inbox = Arc::new(Mutex::new(items));
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let mut buf = [0u8; 4096];
            let n = conn.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let line = head.lines().next().unwrap_or("").to_owned();
            let mut parts = line.split(' ');
            let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            seen.lock().unwrap().push(format!("{method} {target}"));
            let mut inbox = inbox.lock().unwrap();
            let reply: Vec<u8> = if target == "/localapi/v0/files/" {
                let list: Vec<_> = inbox
                    .iter()
                    .map(|i| serde_json::json!({"Name": i.name, "Size": i.data.len()}))
                    .collect();
                let body = serde_json::Value::Array(list).to_string();
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .into_bytes()
            } else if let Some(rest) = target.strip_prefix("/localapi/v0/files/") {
                let name = rest.replace("%20", " ");
                match inbox.iter().position(|i| i.name == name) {
                    None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
                    Some(at) if method == "DELETE" => {
                        inbox.remove(at);
                        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec()
                    }
                    Some(at) => {
                        let item = inbox[at].clone();
                        let mut out = Vec::new();
                        match item.mode {
                            Mode::Length => {
                                out.extend(
                                    format!(
                                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                                        item.data.len()
                                    )
                                    .into_bytes(),
                                );
                                out.extend(item.data);
                            }
                            Mode::Short => {
                                out.extend(
                                    format!(
                                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                                        item.data.len() + 10
                                    )
                                    .into_bytes(),
                                );
                                out.extend(item.data);
                            }
                            Mode::Chunked => {
                                out.extend(
                                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
                                );
                                for piece in item.data.chunks(3) {
                                    out.extend(format!("{:x}\r\n", piece.len()).into_bytes());
                                    out.extend(piece);
                                    out.extend(b"\r\n");
                                }
                                out.extend(b"0\r\n\r\n");
                            }
                        }
                        out
                    }
                }
            } else {
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec()
            };
            let _ = conn.write_all(&reply);
        }
    });
    log
}

#[test]
fn receives_length_and_chunked_files_and_empties_the_inbox() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("t.sock");
    let downloads = dir.path().join("Downloads");
    fs::create_dir(&downloads).unwrap();
    fs::write(downloads.join("one.txt"), "keep me").unwrap();
    let log = fake_inbox(
        &socket,
        vec![
            Item {
                name: "one.txt",
                data: b"hello world",
                mode: Mode::Length,
            },
            Item {
                name: "two words.bin",
                data: b"chunked body!",
                mode: Mode::Chunked,
            },
            Item {
                name: "../escape",
                data: b"x",
                mode: Mode::Length,
            },
        ],
    );
    let saved = receive_all(&socket, &downloads).unwrap();
    assert_eq!(saved, ["one (1).txt", "two words.bin"]);
    assert_eq!(
        fs::read_to_string(downloads.join("one.txt")).unwrap(),
        "keep me"
    );
    assert_eq!(
        fs::read(downloads.join("one (1).txt")).unwrap(),
        b"hello world"
    );
    assert_eq!(
        fs::read(downloads.join("two words.bin")).unwrap(),
        b"chunked body!"
    );
    // Nothing else, no .part, and nothing written above Downloads.
    assert_eq!(fs::read_dir(&downloads).unwrap().count(), 3);
    assert!(!dir.path().join("escape").exists());
    // Saved files were deleted from the inbox; the refused one stays.
    assert_eq!(waiting(&socket).unwrap(), ["../escape"]);
    let log = log.lock().unwrap();
    assert!(log.iter().any(|l| l == "DELETE /localapi/v0/files/one.txt"));
    assert!(!log
        .iter()
        .any(|l| l.contains("escape") && l != "GET /localapi/v0/files/"));
}

#[test]
fn a_short_read_leaves_no_file_and_keeps_the_inbox_copy() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("t.sock");
    let downloads = dir.path().join("Downloads");
    let log = fake_inbox(
        &socket,
        vec![Item {
            name: "cut.bin",
            data: b"half",
            mode: Mode::Short,
        }],
    );
    assert!(receive_all(&socket, &downloads).unwrap().is_empty());
    assert_eq!(fs::read_dir(&downloads).unwrap().count(), 0);
    assert_eq!(waiting(&socket).unwrap(), ["cut.bin"]);
    assert!(!log.lock().unwrap().iter().any(|l| l.starts_with("DELETE")));
}
