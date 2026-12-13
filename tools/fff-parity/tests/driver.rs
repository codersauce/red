use std::process::Command;

#[test]
fn red_driver_reports_readiness_and_exits_on_eof() {
    let output = Command::new(env!("CARGO_BIN_EXE_red-fff-parity"))
        .args([".", "--red"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let ready: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(ready["ready_us"].is_u64());
}
