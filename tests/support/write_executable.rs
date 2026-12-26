/// Write an executable script (mode 755) for a test to run.
///
/// A child process does the writing: a descriptor open for writing in this
/// multithreaded test process leaks into a parallel test's fork, and running
/// the file then fails with "Text file busy" (ETXTBSY, #3276).
fn write_executable(path: &std::path::Path, contents: &str) {
    use std::io::Write as _;
    let mut writer = std::process::Command::new("/bin/sh")
        .args(["-c", "cat >\"$1\" && chmod 755 \"$1\"", "write-executable"])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = writer.stdin.take().unwrap();
    stdin.write_all(contents.as_bytes()).unwrap();
    drop(stdin);
    assert!(writer.wait().unwrap().success(), "writing {path:?} failed");
}
