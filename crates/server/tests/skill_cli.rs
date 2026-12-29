use std::process::Command;
use tempfile::tempdir;
#[test]
fn explicit_cli_skill_import_and_list() {
    let t = tempdir().unwrap();
    let data = t.path().join("data");
    let path = t.path().join("example.md");
    std::fs::write(&path, "# Example\nTrusted text only.").unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_atm-server"))
            .arg("--data-dir")
            .arg(&data)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(
        !invoke(&["skill", "import", path.to_str().unwrap()])
            .status
            .success()
    );
    let result = invoke(&["skill", "import", path.to_str().unwrap(), "--trust"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let imported: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(imported["name"], "example");
    let listed = invoke(&["skill", "list"]);
    assert!(listed.status.success());
    let list: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(list[0], imported);
    assert!(!String::from_utf8_lossy(&listed.stdout).contains("Trusted text only."));
}
