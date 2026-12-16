#![cfg(unix)]
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
};

#[test]
fn replies_only_reach_the_matching_live_helper() {
    let source = include_str!("../src/sudo_control.sh")
        .replace("@HELPER@", include_str!("../src/askpass.sh"));
    let parent = tempfile::tempdir().unwrap();
    let mut broker = Command::new("sh")
        .args(["-c", &source])
        .env("TMPDIR", parent.path())
        .env("HOME", parent.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut frames = BufReader::new(broker.stdout.take().unwrap()).lines();
    let ready = frames.next().unwrap().unwrap();
    let path = String::from_utf8(
        STANDARD
            .decode(ready.strip_prefix("ready ").unwrap())
            .unwrap(),
    )
    .unwrap();
    let launch = || {
        Command::new(&path)
            .arg("Test challenge:")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let one = launch();
    let frame = frames.next().unwrap().unwrap();
    let id1 = frame.split_whitespace().nth(1).unwrap().to_string();
    assert!(frame.contains(" single "));
    let two = launch();
    let frame = frames.next().unwrap().unwrap();
    let id2 = frame.split_whitespace().nth(1).unwrap().to_string();
    assert_ne!(id1, id2);
    let input = broker.stdin.as_mut().unwrap();
    writeln!(input, "q.unknown +discarded\n{id2} +second ").unwrap();
    assert_eq!(two.wait_with_output().unwrap().stdout, b"second \n");
    writeln!(input, "{id2} +stale\n{id1} +first'\\ value").unwrap();
    assert_eq!(one.wait_with_output().unwrap().stdout, b"first'\\ value\n");
    drop(broker.stdin.take());
    assert!(broker.wait().unwrap().success());
    assert!(!Path::new(&path).exists());
}

#[test]
fn plain_sessions_prepare_no_askpass_program() {
    let source = include_str!("../src/sudo_control.sh").replace("@HELPER@", "");
    let parent = tempfile::tempdir().unwrap();
    let mut broker = Command::new("sh")
        .args(["-c", &source, "sh", "plain"])
        .env("TMPDIR", parent.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let ready = BufReader::new(broker.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    let path = String::from_utf8(
        STANDARD
            .decode(ready.strip_prefix("ready ").unwrap())
            .unwrap(),
    )
    .unwrap();
    assert!(Path::new(&path).is_dir());
    assert!(!Path::new(&path).join("askpass").exists());
    drop(broker.stdin.take());
    assert!(broker.wait().unwrap().success());
    assert!(!Path::new(&path).exists());
}
