use std::{
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn binary_runs_and_exits_with_code() {
    let exe = env!("CARGO_BIN_EXE_exlibris");
    assert!(Command::new(exe).arg("--help").status().unwrap().success());
    let bad = Command::new(exe).args(["--csv", "/nonexistent.csv", "list"]).status().unwrap();
    assert_eq!(bad.code(), Some(1));
}

#[test]
fn no_command_starts_a_session() {
    let mut p = Command::new(env!("CARGO_BIN_EXE_exlibris"))
        .args(["--csv", "/nonexistent.csv"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    p.stdin.take().unwrap().write_all(b"list\nhelp\n").unwrap();
    let o = p.wait_with_output().unwrap();
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("/nonexistent.csv: "));
    assert!(String::from_utf8_lossy(&o.stdout).contains("unshelve")); // still running after the error
}
