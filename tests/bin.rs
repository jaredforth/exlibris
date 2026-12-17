use std::process::Command;

#[test]
fn binary_runs_and_exits_with_code() {
    let exe = env!("CARGO_BIN_EXE_exlibris");
    assert!(Command::new(exe).arg("--help").status().unwrap().success());
    let bad = Command::new(exe).args(["--csv", "/nonexistent.csv", "list"]).status().unwrap();
    assert_eq!(bad.code(), Some(1));
}
