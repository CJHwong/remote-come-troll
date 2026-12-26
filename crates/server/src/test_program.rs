//! Programs that a test writes and then starts.
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

/// Linux does not start a file that some process still holds open for writing ("Text file
/// busy"). Each process that another test starts holds a copy of our open files for a moment.
/// So a child writes the script, and this process never opens it.
pub(crate) fn write_program(path: &Path, source: &str) {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", r#"cat > "$1" && chmod 700 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = writer.stdin.take().unwrap();
    input.write_all(source.as_bytes()).unwrap();
    drop(input);
    assert!(writer.wait().unwrap().success(), "cannot write {path:?}");
}
