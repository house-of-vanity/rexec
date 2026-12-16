use crate::{
    host_key::{self, Trust},
    session::{Connection, Event, Task},
    sudo,
    terminal::{self, Display},
    Args, Host,
};
use rayon::prelude::*;
use std::io::{self, BufRead, BufReader, Seek, Write};

use std::sync::atomic::Ordering;
use std::sync::{mpsc, Mutex};
use std::thread;

struct Job<'a> {
    host: &'a Host,
    target: String,
    label: String,
    pin: Option<String>,
}

fn review<'a>(
    jobs: Vec<Job<'a>>,
    pool: &rayon::ThreadPool,
    screen: &Display,
    user: &str,
) -> io::Result<Vec<Job<'a>>> {
    eprintln!("Checking SSH keys…");
    let checks: Vec<_> = pool.install(|| {
        jobs.par_iter()
            .map(|j| host_key::inspect(j.host, user))
            .collect()
    });
    let mut accepted = std::collections::BTreeMap::new();
    let mut queue = Vec::new();
    for (i, (mut job, check)) in jobs.into_iter().zip(checks).enumerate() {
        match check {
            Ok(Trust::Known) => {
                accepted.insert(i, job);
            }
            Ok(Trust::Review {
                changed,
                description,
                pin,
            }) => {
                let state = if changed { "CHANGED" } else { "NEW" };
                eprintln!(
                    "{state:7} {}  {}",
                    job.target,
                    terminal::clean(&description)
                );
                job.pin = Some(pin);
                queue.push((i, job));
            }
            Err(e) => screen.finish(&job.label, Err(e.to_string())),
        }
    }
    let mut all = false;
    let count = queue.len();
    for (index, (i, job)) in queue.into_iter().enumerate() {
        if !all {
            let remaining = count - index;
            let group = if remaining > 1 {
                format!("  [a] trust all {remaining}")
            } else {
                String::new()
            };
            let prompt = format!("{}  [y] trust once{group}  [Enter] skip", job.target);
            match terminal::choose(&prompt, "yna\n", || true)? {
                'a' => all = true,
                'y' => {}
                _ => {
                    screen.finish(&job.label, Err("skipped".into()));
                    continue;
                }
            }
        }
        accepted.insert(i, job);
    }
    Ok(accepted.into_values().collect())
}

pub fn run(hosts: &[Host], suffix: &Option<String>, args: &Args) -> io::Result<bool> {
    let screen = Display::new(hosts.len(), args.code, args.tty);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(hosts.len().min(args.parallel.get()))
        .build()
        .map_err(io::Error::other)?;
    let interactive = screen.interactive;
    if args.tty && !interactive {
        return Err(io::Error::other("--tty needs a terminal"));
    }
    let mut jobs: Vec<_> = hosts
        .iter()
        .map(|host| Job {
            host,
            target: terminal::clean(&format!("{}@{}", args.username, host.label(&None))),
            label: terminal::clean(&host.label(suffix)),
            pin: None,
        })
        .collect();
    if interactive {
        jobs = screen.pause(|| review(jobs, &pool, &screen, &args.username))?;
    }
    let (tx, rx) = mpsc::channel();
    thread::scope(|scope| {
        let screen = &screen;
        scope.spawn(move || {
            for batch in jobs.chunks(if args.tty { 1 } else { args.parallel.get() }) {
                let results: Vec<_> = pool.install(|| {
                    batch
                        .par_iter()
                        .map(|job| {
                            let output = Mutex::new(tempfile::spooled_tempfile(65536));
                            let write_error = Mutex::new(None);
                            let result = if screen.cancelled.load(Ordering::Acquire) {
                                Err(io::Error::other("cancelled"))
                            } else if args.tty {
                                direct(job, args, screen)
                            } else {
                                let task = Task {
                                    host: job.host,
                                    user: &args.username,
                                    command: &args.command,
                                    pin: job.pin.as_deref(),
                                    ask_sudo: args.ask_sudo,
                                    live_input: false,
                                };
                                let conn = Connection::with_cancelled(screen.cancelled.clone());
                                let terminal_needed = std::sync::atomic::AtomicBool::new(false);
                                let result = task.execute(&conn, |event| match event {
                                    Event::Line {
                                        stderr,
                                        text,
                                        partial: false,
                                    } if !args.code => {
                                        if let Err(e) = writeln!(
                                            output.lock().unwrap(),
                                            "{}{}",
                                            if stderr { '!' } else { '|' },
                                            text
                                        ) {
                                            *write_error.lock().unwrap() = Some(e);
                                        }
                                    }
                                    Event::Ask(r) if screen.interactive => {
                                        if let Err(e) = tx.send(r) {
                                            e.0.reply(None);
                                        }
                                    }
                                    Event::Ask(r) => {
                                        terminal_needed.store(true, Ordering::Release);
                                        r.reply(None);
                                    }
                                    _ => {}
                                });
                                if terminal_needed.load(Ordering::Acquire) {
                                    Err(io::Error::other("sudo needs a terminal"))
                                } else {
                                    result
                                }
                            };
                            let error = write_error.into_inner().unwrap();
                            (job, output.into_inner().unwrap(), error.map_or(result, Err))
                        })
                        .collect()
                });
                for (job, mut output, result) in results {
                    let flush = (|| -> io::Result<()> {
                        output.rewind()?;
                        for line in BufReader::new(output).lines() {
                            let line = line?;
                            if let Some(body) = line.get(1..) {
                                screen.output(&job.label, body, line.starts_with('!'));
                            }
                        }
                        Ok(())
                    })();
                    screen.finish(&job.label, flush.and(result).map_err(|e| e.to_string()));
                }
            }
        });
        sudo::serve(rx, screen);
    });
    Ok(screen.ok())
}

pub fn lines(pending: &mut Vec<u8>, mut chunk: &[u8], mut emit: impl FnMut(&str)) {
    while !chunk.is_empty() {
        let limit = chunk.len().min(32768 - pending.len());
        let newline = chunk[..chunk.len().min(limit + 1)]
            .iter()
            .position(|&b| b == b'\n');
        let n = newline.unwrap_or(limit);
        pending.extend_from_slice(&chunk[..n]);
        if n < chunk.len() {
            emit(String::from_utf8_lossy(pending).trim_end_matches('\r'));
            pending.clear();
        }
        chunk = &chunk[n + usize::from(newline.is_some())..];
    }
}

fn direct(job: &Job, args: &Args, screen: &Display) -> io::Result<i32> {
    let mut cmd = host_key::ssh(job.host, &args.username);
    if let Some(pin) = &job.pin {
        host_key::pin(&mut cmd, job.host, &args.username, pin)?;
    }
    cmd.args(["-t", "--", &job.host.name]).arg(&args.command);
    #[cfg(unix)]
    {
        let tty = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")?;
        cmd.stdin(tty.try_clone()?)
            .stdout(tty.try_clone()?)
            .stderr(tty);
    }
    screen.direct_command(&job.target, || Ok(cmd.status()?.code().unwrap_or(1)))
}

#[cfg(test)]
mod tests {
    use super::lines;
    #[test]
    fn keeps_partial_lines_and_continues_after_invalid_utf8() {
        let mut pending = Vec::new();
        let mut output = Vec::new();
        for bytes in [&b"on"[..], b"e\r\n\xff\ntwo\n"] {
            lines(&mut pending, bytes, |line| output.push(line.to_string()));
        }
        assert_eq!(output, ["one", "�", "two"]);
        assert!(pending.is_empty());
    }

    #[test]
    fn a_newline_after_a_full_chunk_ends_the_same_line() {
        let mut pending = Vec::new();
        let mut sizes = Vec::new();
        for bytes in [&vec![b'x'; 32768][..], b"\n\nsuffix\n"] {
            lines(&mut pending, bytes, |line| sizes.push(line.len()));
        }
        assert_eq!(sizes, [32768, 0, 6]);
    }
}
