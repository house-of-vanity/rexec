use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
    Engine,
};
use sha2::{Digest, Sha256};
use std::process::{Command, Output};

fn lookup(reason: &str, host: &str, expect_other: bool) -> Output {
    let mut key = b"\0\0\0\x0bssh-ed25519\0\0\0\x20".to_vec();
    key.extend([7; 32]);
    let blob = STANDARD.encode(&key);
    let fingerprint = format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(&key)));
    let expected = if expect_other {
        "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
    } else {
        &fingerprint
    };
    Command::new(env!("CARGO_BIN_EXE_rexec"))
        .args([
            "--rexec-known-hosts",
            "pin",
            expected,
            reason,
            host,
            "ssh-ed25519",
            &blob,
            &fingerprint,
        ])
        .output()
        .unwrap()
}

#[test]
fn pin_only_applies_to_the_presented_key() {
    let matched = lookup("HOSTNAME", "[db.example]:2222", false);
    assert!(matched.status.success());
    assert!(matched
        .stdout
        .starts_with(b"[db.example]:2222 ssh-ed25519 "));
    let rotated = lookup("HOSTNAME", "db.example", true);
    assert!(!rotated.status.success());
    assert!(rotated.stdout.is_empty());
}

#[test]
fn lookup_does_not_authorize_patterns_or_offer_keys_for_algorithm_ordering() {
    assert!(!lookup("HOSTNAME", "*.example.com", false).status.success());
    let ordering = lookup("ORDER", "db.example", true);
    assert!(ordering.status.success());
    assert!(ordering.stdout.is_empty());
}
