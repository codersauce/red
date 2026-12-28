//! Stand-in programs for tests. Integration tests include this file too.

use std::{
    io::Write as _,
    path::Path,
    process::{Command, Stdio},
};

/// Writes a program that a test starts.
///
/// Linux refuses to start a file that is open for writing ("Text file busy"). If this process
/// wrote it, a child that another test's thread starts at that moment could still hold it
/// open. So a shell writes the file, and this process never has it open for writing.
pub(crate) fn write_program(path: &Path, program: impl AsRef<[u8]>) {
    let mut shell = Command::new("/bin/sh")
        .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = shell.stdin.take().unwrap();
    input.write_all(program.as_ref()).unwrap();
    drop(input);
    assert!(shell.wait().unwrap().success(), "{}", path.display());
}
