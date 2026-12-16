use colored::Colorize;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use std::io::{self, IsTerminal, Seek, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::SpooledTempFile;
use zeroize::{Zeroize, Zeroizing};

pub fn clean(text: &str) -> String {
    text.chars()
        .map(|c| {
            if (c.is_control() && c != '\t')
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                '�'
            } else {
                c
            }
        })
        .collect()
}

pub fn attached() -> bool {
    io::stderr().is_terminal()
        && (io::stdin().is_terminal() || {
            #[cfg(unix)]
            {
                std::fs::File::open("/dev/tty").is_ok()
            }
            #[cfg(not(unix))]
            {
                false
            }
        })
}

struct Raw;
impl Drop for Raw {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
    }
}

fn read_prompt<T>(text: &str, read: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    enable_raw_mode()?;
    let mode = Raw;
    eprint!("{text} ");
    io::stderr().flush()?;
    let value = read();
    drop(mode);
    eprintln!();
    value
}

fn input(secret: bool, alive: impl Fn() -> bool) -> io::Result<Option<Zeroizing<String>>> {
    let mut value = Zeroizing::new(String::new());
    let mut closed = false;
    loop {
        if !closed && !alive() {
            if !secret {
                return Ok(None);
            }
            value.zeroize();
            closed = true;
            eprint!("\r\nRequest closed  [Enter] continue ");
            io::stderr().flush()?;
        }
        if !event::poll(Duration::from_millis(100))? {
            continue;
        }
        let key = match event::read()? {
            Event::Key(key) => key,
            Event::Paste(mut pasted) if secret => {
                if !closed
                    && !pasted.chars().any(char::is_control)
                    && value.len() + pasted.len() <= 4096
                {
                    value.push_str(&pasted);
                }
                pasted.zeroize();
                continue;
            }
            _ => continue,
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        match key.code {
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            KeyCode::Esc => return Ok(None),
            KeyCode::Enter => return Ok((!closed).then_some(value)),
            _ if closed => {}
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => value.zeroize(),
            KeyCode::Backspace => {
                value.pop();
            }
            KeyCode::Char(c) if !c.is_control() && value.len() < 4096 => {
                value.push(c);
                if !secret {
                    return Ok(Some(value));
                }
            }
            _ => {}
        }
    }
}

pub fn choose(prompt: &str, allowed: &str, alive: impl Fn() -> bool) -> io::Result<char> {
    read_prompt(prompt, || loop {
        match input(false, &alive)? {
            Some(s) => {
                let key = s.chars().next().unwrap_or('\n').to_ascii_lowercase();
                if allowed.contains(key) {
                    return Ok(key);
                }
            }
            None => return Ok('\x1b'),
        }
    })
}

pub fn password(text: &str, alive: impl Fn() -> bool) -> io::Result<Option<Zeroizing<String>>> {
    if !alive() {
        return Ok(None);
    }
    read_prompt(text, || input(true, alive))
}

struct State {
    done: usize,
    failed: usize,
    open_host: Option<String>,
    write_error: Option<io::Error>,
    paused: Option<[SpooledTempFile; 2]>,
}

pub struct Display {
    state: Mutex<State>,
    total: usize,
    live: bool,
    direct_tty: bool,
    pub codes: bool,
    pub interactive: bool,
    pub cancelled: Arc<AtomicBool>,
}

impl Display {
    pub fn new(total: usize, codes: bool, direct_tty: bool) -> Self {
        let interactive = attached();
        let dumb = std::env::var("TERM").as_deref() == Ok("dumb");
        if dumb {
            colored::control::set_override(false);
        }
        Self {
            state: Mutex::new(State {
                done: 0,
                failed: 0,
                open_host: None,
                write_error: None,
                paused: None,
            }),
            total,
            live: interactive && !dumb,
            direct_tty,
            codes,
            interactive,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    fn status(&self, s: &State) {
        if self.live && s.paused.is_none() {
            let mut line = format!("{}/{} done", s.done, self.total);
            if s.failed > 0 {
                line.push_str(&format!(" · {} failed", s.failed));
            }
            let width = crossterm::terminal::size().map(|(w, _)| w).unwrap_or(80);
            let visible = if width > 1 {
                usize::from(width - 1)
            } else {
                79
            };
            eprint!(
                "\r\x1b[2K{}",
                line.chars().take(visible).collect::<String>()
            );
            if s.done == self.total {
                eprintln!();
            }
        }
    }

    fn print(&self, s: &mut State, line: &str, diagnostic: bool) {
        let result = if let Some(buffers) = &mut s.paused {
            writeln!(buffers[usize::from(diagnostic)], "{line}")
        } else {
            if self.live {
                eprint!("\r\x1b[2K");
            }
            if diagnostic {
                writeln!(io::stderr().lock(), "{line}")
            } else {
                writeln!(io::stdout().lock(), "{line}")
            }
        };
        if let Err(e) = result {
            s.write_error.get_or_insert(e);
        }
    }

    fn heading(host: &str) -> String {
        format!("┌── {host} ──").yellow().bold().to_string()
    }

    fn footer(code: i32) -> String {
        if code == 0 {
            "└── OK · exit 0".green().to_string()
        } else {
            format!("└── FAILED · exit {code}").red().to_string()
        }
    }

    fn close_block(&self, s: &mut State) {
        if s.open_host.take().is_some() {
            self.print(s, "└──", false);
        }
    }

    fn begin_block(&self, s: &mut State, host: &str) {
        if s.open_host.as_deref() != Some(host) {
            self.close_block(s);
            self.print(s, &Self::heading(host), false);
            s.open_host = Some(host.to_owned());
        }
    }

    pub fn output(&self, host: &str, line: &str, stderr: bool) {
        if !self.codes {
            let mut s = self.state.lock().unwrap();
            self.begin_block(&mut s, host);
            let mark = if stderr {
                "│ stderr".red()
            } else {
                "│".green()
            };
            self.print(&mut s, &format!("{mark}  {}", clean(line)), false);
            self.status(&s);
        }
    }

    pub fn finish(&self, host: &str, result: Result<i32, String>) {
        let mut s = self.state.lock().unwrap();
        s.done += 1;
        s.failed += usize::from(!matches!(result, Ok(0)));
        match result {
            Ok(code) if self.codes => self.print(&mut s, &format!("{host}: [{code}]"), false),
            Ok(code) if !self.direct_tty => {
                self.begin_block(&mut s, host);
                s.open_host = None;
                self.print(&mut s, &Self::footer(code), false);
            }
            Ok(_) => {}
            Err(e) => {
                self.close_block(&mut s);
                self.print(&mut s, &format!("{host}: {}", clean(&e)), true);
                if self.codes {
                    self.print(&mut s, &format!("{host}: [1]"), false);
                }
            }
        }
        self.status(&s);
    }

    pub fn direct_command(
        &self,
        host: &str,
        command: impl FnOnce() -> io::Result<i32>,
    ) -> io::Result<i32> {
        self.pause(|| {
            eprintln!("{}", Self::heading(host));
            let result = command();
            let footer = match &result {
                Ok(code) => Self::footer(*code),
                Err(_) => "└── FAILED".red().to_string(),
            };
            eprintln!("\n{footer}");
            result
        })
    }

    pub fn pause<T>(&self, action: impl FnOnce() -> T) -> T {
        {
            let mut s = self.state.lock().unwrap();
            self.close_block(&mut s);
            s.paused = Some(std::array::from_fn(|_| tempfile::spooled_tempfile(65536)));
            if self.live {
                eprint!("\r\x1b[2K");
            }
        }
        let result = action();
        let mut s = self.state.lock().unwrap();
        if let Some([mut output, mut errors]) = s.paused.take() {
            let stdout = output
                .rewind()
                .and_then(|_| io::copy(&mut output, &mut io::stdout().lock()));
            let stderr = errors
                .rewind()
                .and_then(|_| io::copy(&mut errors, &mut io::stderr().lock()));
            if let Err(e) = stdout.and(stderr) {
                s.write_error.get_or_insert(e);
            }
        }
        self.status(&s);
        result
    }

    pub fn ok(&self) -> bool {
        let s = self.state.lock().unwrap();
        if let Some(e) = &s.write_error {
            let _ = writeln!(io::stderr(), "Output failed: {e}");
            return false;
        }
        s.failed == 0 && !self.cancelled.load(Ordering::Relaxed)
    }
}
