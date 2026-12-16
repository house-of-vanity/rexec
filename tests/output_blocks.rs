#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

#[test]
fn remote_results_have_host_borders_and_distinct_exit_codes() {
    let dir = tempfile::tempdir().unwrap();
    let ssh = dir.path().join("ssh");
    fs::write(
        &ssh,
        r#"#!/bin/sh
case "$*" in
    *127.0.0.2*)
        echo denied >&2
        exit 7
        ;;
    *)
        printf 'one\ntwo\n'
        ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();

    let run = |extra: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_rexec"))
            .args(["-f", "-p", "1", "-e", "127.0.0.[1:2]", "-c", "test"])
            .args(extra)
            .env("PATH", dir.path())
            .env("NO_COLOR", "1")
            .env_remove("CLICOLOR_FORCE")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        String::from_utf8(output.stdout).unwrap()
    };

    let blocks = run(&[]);
    assert!(blocks.contains("┌── 127.0.0.1 ──\n│  one\n│  two\n└── OK · exit 0\n"));
    assert!(blocks.contains("┌── 127.0.0.2 ──\n│ stderr  denied\n└── FAILED · exit 7\n"));
    let codes = run(&["--code"]);
    let mut codes: Vec<_> = codes.lines().collect();
    codes.sort_unstable();
    assert_eq!(codes, ["127.0.0.1: [0]", "127.0.0.2: [7]"]);
}
