use crate::Host;
use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
    Engine,
};
use sha2::{Digest, Sha256};
use ssh_key::{Certificate, HashAlg, PublicKey};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    thread,
    time::{Duration, Instant},
};

pub const KEY_TIMEOUT: Duration = Duration::from_secs(10);

struct Probe(Child);

impl Probe {
    fn start(cmd: &mut Command) -> io::Result<Self> {
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(cmd, 0);
        cmd.spawn().map(Self)
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            #[cfg(unix)]
            // This child leads its own group, including any SSH proxy process.
            unsafe {
                libc::kill(-(self.0.id() as libc::pid_t), libc::SIGKILL);
            }
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn check_deadline(cancel: &AtomicBool, deadline: Instant) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::other("cancelled"));
    }
    if Instant::now() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("SSH key check timed out after {}s", KEY_TIMEOUT.as_secs()),
        ));
    }
    Ok(())
}

pub enum Trust {
    Known,
    Review {
        changed: bool,
        description: String,
        pin: String,
    },
}

pub fn ssh(host: &Host, user: &str) -> Command {
    let mut cmd = Command::new("ssh");
    for option in [
        "StrictHostKeyChecking=yes",
        "BatchMode=yes",
        "ControlPath=none",
        "NoHostAuthenticationForLocalhost=no",
        "FingerprintHash=sha256",
        "UpdateHostKeys=no",
    ] {
        cmd.arg("-o").arg(option);
    }
    if let Some(port) = host.port {
        cmd.arg("-p").arg(port.to_string());
    }
    cmd.args(["-l", user]);
    cmd
}

fn valid_fingerprint(s: &str) -> bool {
    s.strip_prefix("SHA256:").is_some_and(|s| {
        s.len() == 43
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/'))
    })
}

#[derive(Default)]
struct Exchange {
    offered: Option<(String, String)>,
    changed: Option<bool>,
    certificate: bool,
    refused: bool,
    denied: bool,
    last: String,
}

impl Exchange {
    fn observe(&mut self, line: &str) -> bool {
        if line == "debug1: SSH2_MSG_NEWKEYS received" {
            return true;
        }
        if let Some(key) = line.strip_prefix("debug1: Server host key: ") {
            if let Some((kind, fp)) = key.split_once(' ') {
                if valid_fingerprint(fp) {
                    self.offered = Some((kind.into(), fp.into()));
                }
            }
        }
        if let Some(cert) = line.strip_prefix("debug1: Server host certificate: ") {
            self.certificate = true;
            if let Some((kind, fp)) = cert.split_once(' ') {
                let fp = fp.split(',').next().unwrap_or("");
                if valid_fingerprint(fp) {
                    self.offered = Some((kind.into(), fp.into()));
                }
            }
        }
        if self.certificate && line == "debug1: No matching CA found. Retry with plain key" {
            self.refused = true;
            self.changed.get_or_insert(false);
        }
        if line.starts_with("No ")
            && line.contains(" host key is known for ")
            && line.ends_with("and you have requested strict checking.")
        {
            self.changed = Some(false);
        } else if line.starts_with("Host key for ")
            && line.ends_with(" has changed and you have requested strict checking.")
        {
            self.changed = Some(true);
        }
        if line.starts_with("Certificate invalid:")
            || line.contains(" was revoked")
            || line.contains("REVOKED HOST KEY")
        {
            self.denied = true;
        }
        if line == "Host key verification failed." {
            self.refused = true;
        } else if !line.is_empty() && !line.starts_with("debug") {
            self.last = line.into();
        }
        false
    }
}

fn probe(host: &Host, user: &str) -> Command {
    let mut cmd = ssh(host, user);
    cmd.args([
        "-NT",
        "-o",
        "PreferredAuthentications=none",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "PermitLocalCommand=no",
    ])
    .env("LC_ALL", "C")
    .stdin(Stdio::null())
    .stdout(Stdio::null());
    cmd
}

pub fn inspect(host: &Host, user: &str) -> io::Result<Trust> {
    inspect_until(host, user, &AtomicBool::new(false))
}

pub fn inspect_until(host: &Host, user: &str, cancel: &AtomicBool) -> io::Result<Trust> {
    let deadline = Instant::now() + KEY_TIMEOUT;
    let (trusted, exchange) = read_exchange(probe(host, user), &host.name, cancel, deadline)?;
    if trusted && !exchange.denied {
        return Ok(Trust::Known);
    }
    if exchange.refused && !exchange.denied {
        if let (Some(changed), Some((key, fp))) = (exchange.changed, exchange.offered) {
            let (description, pin) = if exchange.certificate {
                inspect_cert(host, user, &fp, cancel, deadline)?
            } else {
                (format!("{key} {fp}"), fp)
            };
            return Ok(Trust::Review {
                changed,
                description,
                pin,
            });
        }
    }
    Err(io::Error::other(if exchange.last.is_empty() {
        "SSH key check failed".into()
    } else {
        exchange.last
    }))
}

fn read_exchange(
    mut cmd: Command,
    name: &str,
    cancel: &AtomicBool,
    deadline: Instant,
) -> io::Result<(bool, Exchange)> {
    // -E isolates this client's diagnostics from ProxyJump and ProxyCommand.
    let log = tempfile::NamedTempFile::new()?;
    let mut reader = BufReader::new(log.as_file());
    let mut early = tempfile::tempfile()?;
    let mut child = Probe::start(
        cmd.arg("-v")
            .arg("-E")
            .arg(log.path())
            .args(["--", name])
            .stderr(early.try_clone()?),
    )?;
    let mut exchange = Exchange::default();
    let mut line = Vec::new();
    let mut exited = false;
    let trusted = loop {
        check_deadline(cancel, deadline)?;
        match reader.read_until(b'\n', &mut line) {
            Ok(0) if exited => break false,
            Ok(0) => {
                exited = child.0.try_wait()?.is_some();
                if !exited {
                    thread::sleep(Duration::from_millis(20));
                }
            }
            Ok(_) if line.ends_with(b"\n") => {
                if exchange.observe(String::from_utf8_lossy(&line).trim()) {
                    break true;
                }
                line.clear();
            }
            Ok(_) => {}
            Err(_) => break false,
        }
    };
    drop(child);
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::other("cancelled"));
    }
    if !trusted && exchange.last.is_empty() {
        early.rewind()?;
        let mut bytes = Vec::new();
        early.take(2048).read_to_end(&mut bytes)?;
        exchange.last = String::from_utf8_lossy(&bytes).into_owned();
    }
    Ok((trusted, exchange))
}

fn argument(s: &str) -> String {
    format!(
        "\"{}\"",
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
    )
}

fn hook(cmd: &mut Command, mode: &str, value: &str, provider: Option<&str>) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let exe = exe
        .to_str()
        .ok_or_else(|| io::Error::other("Invalid executable path"))?;
    let mut hook = format!(
        "KnownHostsCommand={} --rexec-known-hosts {mode} {} %I %H %t %K %f",
        argument(exe),
        argument(value)
    );
    if let Some(provider) = provider {
        hook.push(' ');
        hook.push_str(provider);
    }
    cmd.arg("-o").arg(hook);
    Ok(())
}

pub fn pin(cmd: &mut Command, host: &Host, user: &str, pin: &str) -> io::Result<()> {
    // A DNS match must not short-circuit the per-connection pin.
    cmd.args(["-o", "VerifyHostKeyDNS=no"]);
    let config = ssh(host, user).args(["-G", "--", &host.name]).output()?;
    if !config.status.success() {
        return Err(io::Error::other("Could not read SSH configuration"));
    }
    let config = String::from_utf8_lossy(&config.stdout);
    let provider = config
        .lines()
        .find_map(|s| s.strip_prefix("knownhostscommand "))
        .filter(|s| !s.eq_ignore_ascii_case("none"));
    hook(cmd, "pin", pin, provider)
}

fn cert_pin(bytes: &[u8]) -> String {
    format!(
        "cert-SHA256:{}",
        STANDARD_NO_PAD.encode(Sha256::digest(bytes))
    )
}

// Capture the complete certificate. OpenSSH's usual fingerprint covers only its public key.
fn inspect_cert(
    host: &Host,
    user: &str,
    offered: &str,
    cancel: &AtomicBool,
    deadline: Instant,
) -> io::Result<(String, String)> {
    let mut capture = tempfile::NamedTempFile::new()?;
    let mut cmd = probe(host, user);
    cmd.args(["-o", "VerifyHostKeyDNS=no"]);
    let path = capture
        .path()
        .to_str()
        .ok_or_else(|| io::Error::other("Invalid temporary path"))?;
    hook(&mut cmd, "capture", path, None)?;
    let mut child = Probe::start(cmd.args(["--", &host.name]).stderr(Stdio::null()))?;
    while child.0.try_wait()?.is_none() {
        check_deadline(cancel, deadline)?;
        thread::sleep(Duration::from_millis(20));
    }
    let mut bytes = Vec::new();
    capture.read_to_end(&mut bytes)?;
    let cert = Certificate::from_bytes(&bytes)
        .map_err(|_| io::Error::other("Could not read SSH certificate"))?;
    let leaf = cert.public_key().fingerprint(HashAlg::Sha256).to_string();
    if !cert.cert_type().is_host() || leaf != offered {
        return Err(io::Error::other("Certificate changed during lookup"));
    }
    let ca = cert.signature_key().fingerprint(HashAlg::Sha256);
    let pin = cert_pin(&bytes);
    Ok((format!("CERT {}  CA {ca}", &pin[5..]), pin))
}

fn invalid_key(e: ssh_key::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

pub fn provide(args: &[String]) -> io::Result<bool> {
    let [mode, expected, reason, name, key, blob, fingerprint, provider @ ..] = args else {
        return Err(io::Error::other("Invalid key lookup"));
    };
    if let Some((exe, args)) = provider.split_first() {
        if !Command::new(exe).args(args).status()?.success() {
            return Ok(false);
        }
    }
    if reason == "ORDER" {
        return Ok(true);
    }
    if !matches!(reason.as_str(), "HOSTNAME" | "ADDRESS") {
        return Ok(false);
    }
    if mode == "capture" {
        if key.contains("-cert-") {
            let bytes = STANDARD.decode(blob).map_err(io::Error::other)?;
            std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(expected)?
                .write_all(&bytes)?;
        }
        return Ok(false); // End the probe before authentication.
    }
    if mode != "pin"
        || name.is_empty()
        || name.starts_with(['@', '!', '|', '#'])
        || name.contains([',', '*', '?'])
        || name.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Ok(false);
    }
    let bytes = STANDARD.decode(blob).map_err(io::Error::other)?;
    if expected.starts_with("cert-") {
        if expected != &cert_pin(&bytes) {
            return Ok(false);
        }
        let cert = Certificate::from_bytes(&bytes).map_err(invalid_key)?;
        let ca = PublicKey::new(cert.signature_key().clone(), "")
            .to_openssh()
            .map_err(invalid_key)?;
        println!("@cert-authority {name} {ca}");
    } else {
        let public = PublicKey::from_bytes(&bytes).map_err(invalid_key)?;
        if !valid_fingerprint(expected)
            || expected != fingerprint
            || public.fingerprint(HashAlg::Sha256).to_string() != *expected
        {
            return Ok(false);
        }
        println!("{name} {}", public.to_openssh().map_err(invalid_key)?);
    }
    Ok(true)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn stalled_key_exchange_obeys_the_deadline() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exec sleep 30", "test"]);
        let start = Instant::now();
        let err = read_exchange(
            cmd,
            "unused",
            &AtomicBool::new(false),
            start + Duration::from_millis(80),
        )
        .err()
        .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}
