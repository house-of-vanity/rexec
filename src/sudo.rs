use crate::terminal::{self, Display};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn command(source: &str, path: &str, forward: bool) -> String {
    let launch = r#"base=$1
if [ "$3" = sudo ]; then
    [ -x "$1" ] || { echo 'SSH sessions reached different hosts' >&2; exit 1; }
    base=${1%/*}
    export SUDO_ASKPASS="$1" SUDO_PROMPT='sudo password for %p: ' DISPLAY="${DISPLAY-}"
fi
[ -d "$base" ] || exit 1
job=$base/job
printf '%s\n' "$$" > "$job.tmp" && mv "$job.tmp" "$job" || exit 1
trap 'rm -f "$job"' EXIT
trap 'exit 143' HUP TERM
[ -d "$base" ] && [ ! -e "$base/stopping" ] || exit 1
"${SHELL:-/bin/sh}" -c "$2""#;
    format!(
        "exec sh -c {} sh {} {} {}",
        quote(launch),
        quote(path),
        quote(source),
        if forward { "sudo" } else { "plain" }
    )
}

type Input = Arc<Mutex<Option<mpsc::Sender<Zeroizing<String>>>>>;

pub struct Request {
    pub host: String,
    id: String,
    pub password: bool,
    pub prompt: String,
    open: Arc<AtomicBool>,
    input: Input,
}

impl Request {
    pub fn active(&self) -> bool {
        self.open.load(Ordering::Acquire)
    }

    pub fn reply(&self, answer: Option<&str>) {
        if self.open.swap(false, Ordering::AcqRel) {
            if let Some(input) = self.input.lock().unwrap().as_ref() {
                let mut packet = Zeroizing::new(format!("{} ", self.id));
                if let Some(s) = answer.filter(|s| !s.contains(['\n', '\r', '\0'])) {
                    packet.push('+');
                    packet.push_str(s);
                } else {
                    packet.push('-');
                }
                let _ = input.send(packet);
            }
        }
    }
}

fn decode(value: &str) -> io::Result<String> {
    String::from_utf8(STANDARD.decode(value).map_err(io::Error::other)?).map_err(io::Error::other)
}

fn control_messages(
    mut reader: impl BufRead,
    host: &str,
    forward: bool,
    input: Input,
    ready: &mpsc::Sender<io::Result<String>>,
    ask: impl Fn(Request),
) -> io::Result<()> {
    let mut pending = HashMap::<String, Arc<AtomicBool>>::new();
    let result = (|| {
        let mut started = false;
        let mut line = String::new();
        loop {
            line.clear();
            if reader.by_ref().take(16384).read_line(&mut line)? == 0 {
                break;
            }
            if !line.ends_with('\n') {
                return Err(io::Error::other("Invalid sudo control frame"));
            }
            let line = line.trim_end_matches(['\r', '\n']);
            if !started {
                if let Some(reason) = line.strip_prefix("error ") {
                    return Err(io::Error::other(reason.to_owned()));
                }
                if let Some(path) = line.strip_prefix("ready ") {
                    let path = decode(path)?;
                    if !path.starts_with('/') || path.contains('\0') {
                        return Err(io::Error::other("Invalid SSH session path"));
                    }
                    let _ = ready.send(Ok(path));
                    started = true;
                }
                continue;
            }
            let mut fields = line.splitn(4, ' ');
            let op = fields.next();
            let id = fields.next().unwrap_or("");
            if !id.strip_prefix("q.").is_some_and(|s| {
                !s.is_empty() && s.len() <= 32 && s.bytes().all(|c| c.is_ascii_alphanumeric())
            }) {
                return Err(io::Error::other("Invalid sudo request"));
            }
            match op {
                Some("ask") if forward => {
                    let password = fields.next() == Some("password");
                    let prompt = terminal::clean(&decode(fields.next().unwrap_or(""))?);
                    let open = Arc::new(AtomicBool::new(true));
                    if pending.insert(id.into(), open.clone()).is_some() {
                        return Err(io::Error::other("Duplicate sudo request"));
                    }
                    ask(Request {
                        host: host.into(),
                        id: id.into(),
                        password,
                        prompt,
                        open,
                        input: input.clone(),
                    });
                }
                Some("closed") => {
                    if let Some(open) = pending.remove(id) {
                        open.store(false, Ordering::Release)
                    }
                }
                _ => return Err(io::Error::other("Invalid sudo message")),
            }
        }
        Ok(())
    })();
    for open in pending.values() {
        open.store(false, Ordering::Release);
    }
    result
}

pub fn with_control(
    mut ssh: Command,
    host: &str,
    forward: bool,
    stop: &AtomicBool,
    ask: impl Fn(Request) + Sync + Send,
    diagnostic: impl Fn(String) + Sync,
    run: impl FnOnce(&str, &AtomicBool) -> io::Result<i32> + Send,
) -> io::Result<i32> {
    let script = include_str!("sudo_control.sh").replace(
        "@HELPER@",
        if forward {
            include_str!("askpass.sh")
        } else {
            ""
        },
    );
    let mut child = ssh
        .arg(format!(
            "exec sh -c {} sh {}",
            quote(&script),
            if forward { "sudo" } else { "plain" }
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdin.take().unwrap();
    let (writer, replies) = mpsc::channel::<Zeroizing<String>>();
    let input = Arc::new(Mutex::new(Some(writer)));
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let lost = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(move || {
            for packet in replies {
                if writeln!(pipe, "{}", packet.as_str())
                    .and_then(|_| pipe.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        let (tx, rx) = mpsc::channel();
        let transport = input.clone();
        let disconnected = &lost;
        let control = scope.spawn(move || {
            let result =
                control_messages(BufReader::new(stdout), host, forward, transport, &tx, ask);
            disconnected.store(true, Ordering::Release);
            if let Err(e) = &result {
                let _ = tx.send(Err(io::Error::other(e.to_string())));
            }
            result
        });
        scope.spawn(|| {
            for msg in BufReader::new(stderr).lines().map_while(Result::ok) {
                diagnostic(msg);
            }
        });
        let mut no_handshake = false;
        let result = loop {
            if stop.load(Ordering::Acquire) {
                break Err(io::Error::other("cancelled"));
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Ok(helper)) => {
                    let disconnected = &lost;
                    let work = scope.spawn(move || run(&helper, disconnected));
                    let mut stopping = None;
                    while !work.is_finished() {
                        if stop.load(Ordering::Acquire) || disconnected.load(Ordering::Acquire) {
                            input.lock().unwrap().take();
                            if stopping.get_or_insert_with(Instant::now).elapsed()
                                >= Duration::from_secs(2)
                            {
                                let _ = child.kill();
                            }
                        }
                        thread::sleep(Duration::from_millis(20));
                    }
                    break work
                        .join()
                        .map_err(|_| io::Error::other("SSH command worker failed"))?;
                }
                Ok(Err(e)) => break Err(e),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => {
                    no_handshake = true;
                    break Err(io::Error::other("SSH control session closed"));
                }
            }
        };
        input.lock().unwrap().take();
        let deadline = Instant::now() + Duration::from_secs(2);
        while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        let status = child.wait()?;
        control
            .join()
            .map_err(|_| io::Error::other("sudo control reader failed"))??;
        if no_handshake && status.code() == Some(255) {
            Ok(255)
        } else {
            result
        }
    })
}

pub fn serve(rx: mpsc::Receiver<Request>, screen: &Display) {
    while let Ok(first) = rx.recv() {
        if screen.cancelled.load(Ordering::Relaxed) {
            first.reply(None);
            continue;
        }
        let mut batch = vec![first];
        let until = Instant::now() + Duration::from_millis(250);
        while let Ok(req) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            batch.push(req);
            if Instant::now() >= until {
                break;
            }
        }
        batch.retain(Request::active);
        if batch.is_empty() {
            continue;
        }
        let result = screen.pause(|| answer(&batch));
        if result.is_err() {
            screen.cancelled.store(true, Ordering::Release);
        }
        for r in &batch {
            r.reply(None);
        }
    }
}

fn answer(batch: &[Request]) -> io::Result<()> {
    let shared: Vec<_> = batch.iter().filter(|r| r.password && r.active()).collect();
    if shared.len() > 1 {
        eprintln!(
            "sudo ({})  {}",
            shared.len(),
            shared
                .iter()
                .map(|r| r.host.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        let alive = || shared.iter().any(|r| r.active());
        match terminal::choose(
            "[Enter] one by one  [a] one password for all  [Esc] skip",
            "\na",
            alive,
        )? {
            'a' => {
                let secret = terminal::password("Password:", alive)?;
                for r in shared {
                    r.reply(secret.as_ref().map(|s| s.as_str()));
                }
            }
            '\x1b' => {
                for r in shared {
                    r.reply(None);
                }
            }
            _ => {}
        }
    }
    for r in batch.iter().filter(|r| r.active()) {
        let prompt = if r.password {
            "sudo password:"
        } else {
            &r.prompt
        };
        let secret = terminal::password(&format!("{}  {}", r.host, prompt), || r.active())?;
        r.reply(secret.as_ref().map(|s| s.as_str()));
    }
    Ok(())
}
