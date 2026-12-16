use crate::{host_key, sudo, Host};
use std::io::{self, IsTerminal, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;
use zeroize::Zeroizing;

#[derive(Default)]
pub struct Connection {
    pub cancelled: Arc<AtomicBool>,
    input: Mutex<Option<mpsc::SyncSender<Zeroizing<String>>>>,
}

impl Connection {
    pub fn with_cancelled(cancelled: Arc<AtomicBool>) -> Self {
        Self {
            cancelled,
            ..Self::default()
        }
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    pub fn send(&self, value: &str) -> io::Result<()> {
        let input = self.input.lock().unwrap();
        let out = input
            .as_ref()
            .ok_or_else(|| io::Error::other("Session input is closed"))?;
        out.try_send(Zeroizing::new(value.to_owned()))
            .map_err(|e| match e {
                mpsc::TrySendError::Full(_) => io::Error::other("Input queue is full"),
                mpsc::TrySendError::Disconnected(_) => io::Error::other("Session input is closed"),
            })
    }
    pub fn eof(&self) {
        self.input.lock().unwrap().take();
    }
}

pub enum Event {
    Running,
    Line {
        stderr: bool,
        text: String,
        partial: bool,
    },
    Ask(sudo::Request),
}

pub struct Task<'a> {
    pub host: &'a Host,
    pub user: &'a str,
    pub command: &'a str,
    pub pin: Option<&'a str>,
    pub ask_sudo: bool,
    pub live_input: bool,
}

impl Task<'_> {
    fn ssh(&self, socket: Option<&Path>, master: bool) -> io::Result<Command> {
        let mut cmd = host_key::ssh(self.host, self.user);
        if let Some(pin) = self.pin {
            host_key::pin(&mut cmd, self.host, self.user, pin)?;
        }
        if let Some(socket) = socket {
            if master {
                cmd.arg("-M").args(["-o", "ControlPersist=no"]);
            } else {
                cmd.args(["-o", "ControlMaster=no"]);
            }
            cmd.arg("-S").arg(socket);
        }
        cmd.args(["-T", "--", &self.host.name]);
        Ok(cmd)
    }

    pub fn execute(&self, conn: &Connection, notify: impl Fn(Event) + Sync) -> io::Result<i32> {
        if self.ask_sudo || self.live_input {
            #[cfg(unix)]
            let directory = tempfile::Builder::new()
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir()?;
            #[cfg(unix)]
            let socket = Some(directory.path().join("ssh")).filter(|p| {
                // OpenSSH also appends a random suffix while creating its Unix socket.
                p.as_os_str().as_encoded_bytes().len() <= 80
            });
            #[cfg(not(unix))]
            let socket: Option<std::path::PathBuf> = None;
            let target = format!("{}@{}", self.user, self.host.label(&None));
            sudo::with_control(
                self.ssh(socket.as_deref(), true)?,
                &target,
                self.ask_sudo,
                &conn.cancelled,
                |r| notify(Event::Ask(r)),
                |text| {
                    notify(Event::Line {
                        stderr: true,
                        text,
                        partial: false,
                    })
                },
                |helper, lost| {
                    self.run(
                        &sudo::command(self.command, helper, self.ask_sudo),
                        conn,
                        lost,
                        &notify,
                        socket.as_deref(),
                    )
                },
            )
        } else {
            self.run(self.command, conn, &AtomicBool::new(false), &notify, None)
        }
    }

    fn run(
        &self,
        cmdline: &str,
        conn: &Connection,
        lost: &AtomicBool,
        notify: &(impl Fn(Event) + Sync),
        socket: Option<&Path>,
    ) -> io::Result<i32> {
        if conn.cancelled.load(Ordering::Acquire) {
            return Err(io::Error::other("cancelled"));
        }
        if lost.load(Ordering::Acquire) {
            return Err(io::Error::other("SSH control session closed"));
        }
        let stdin = if self.live_input {
            Stdio::piped()
        } else if !self.ask_sudo && !io::stdin().is_terminal() {
            Stdio::inherit()
        } else {
            Stdio::null()
        };
        let mut child = self
            .ssh(socket, false)?
            .arg(cmdline)
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let out = child.stdout.take().unwrap();
        let err = child.stderr.take().unwrap();
        let result = thread::scope(|s| {
            if let Some(mut pipe) = child.stdin.take() {
                let (tx, rx) = mpsc::sync_channel::<Zeroizing<String>>(16);
                *conn.input.lock().unwrap() = Some(tx);
                s.spawn(move || {
                    for line in rx {
                        if writeln!(pipe, "{}", line.as_str())
                            .and_then(|_| pipe.flush())
                            .is_err()
                        {
                            break;
                        }
                    }
                });
            }
            notify(Event::Running);
            let stdout = s.spawn(|| drain(out, false, self.live_input, notify));
            let stderr = s.spawn(|| drain(err, true, self.live_input, notify));
            let result = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Ok(status.code().unwrap_or(1)),
                    Err(e) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(e);
                    }
                    Ok(None) => {}
                }
                if conn.cancelled.load(Ordering::Acquire) || lost.load(Ordering::Acquire) {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(io::Error::other(if lost.load(Ordering::Relaxed) {
                        "SSH control session closed"
                    } else {
                        "cancelled"
                    }));
                }
                thread::sleep(Duration::from_millis(30));
            };
            conn.eof();
            stdout
                .join()
                .map_err(|_| io::Error::other("Output reader failed"))??;
            stderr
                .join()
                .map_err(|_| io::Error::other("SSH reader failed"))??;
            result
        });
        result
    }
}

fn drain(
    mut pipe: impl Read,
    stderr: bool,
    preview: bool,
    notify: &impl Fn(Event),
) -> io::Result<()> {
    let mut pending = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let n = pipe.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        crate::runner::lines(&mut pending, &chunk[..n], |s| {
            notify(Event::Line {
                stderr,
                text: s.into(),
                partial: false,
            })
        });
        if preview && !pending.is_empty() {
            notify(Event::Line {
                stderr,
                text: String::from_utf8_lossy(&pending).into_owned(),
                partial: true,
            });
        }
    }
    if !pending.is_empty() {
        notify(Event::Line {
            stderr,
            text: String::from_utf8_lossy(&pending).into_owned(),
            partial: false,
        });
    }
    Ok(())
}
