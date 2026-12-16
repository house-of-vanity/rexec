use super::*;
use crossterm::{
    cursor::{Hide, Show},
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        MouseEventKind,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};
use std::time::Duration;

const FRAME_TIME: Duration = Duration::from_millis(16);
pub(super) const SPINNER_TICK: Duration = Duration::from_millis(90);

struct Restore;
impl Drop for Restore {
    fn drop(&mut self) {
        let _ = execute!(
            io::stderr(),
            DisableBracketedPaste,
            DisableMouseCapture,
            Show,
            LeaveAlternateScreen
        );
        let _ = disable_raw_mode();
    }
}

pub(crate) fn run(args: &Args) -> io::Result<bool> {
    if !crate::terminal::attached() || std::env::var("TERM").as_deref() == Ok("dumb") {
        return Err(io::Error::other("The interactive manager needs a terminal"));
    }
    enable_raw_mode()?;
    let _restore = Restore;
    execute!(
        io::stderr(),
        EnterAlternateScreen,
        Hide,
        EnableBracketedPaste,
        EnableMouseCapture
    )?;
    let mut term = Terminal::new(CrosstermBackend::new(io::stderr()))?;
    let (tx, rx) = mpsc::sync_channel(1024);
    let mut app = App::new(args, tx.clone());
    let input_stop = Arc::new(AtomicBool::new(false));
    let stop = input_stop.clone();
    let input = thread::spawn(move || {
        while !stop.load(Ordering::Acquire) {
            match event::poll(Duration::from_millis(50)).and_then(|ready| {
                if ready {
                    event::read().map(Some)
                } else {
                    Ok(None)
                }
            }) {
                Ok(Some(TermEvent::Mouse(ev))) if ev.kind == MouseEventKind::Moved => {}
                Ok(Some(ev)) => {
                    if tx.send(Msg::Terminal(ev)).is_err() {
                        break;
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    let _ = tx.send(Msg::InputError(e));
                    break;
                }
            }
        }
    });
    let result = (|| {
        let mut last = Instant::now() - Duration::from_secs(1);
        let mut dirty = true;
        loop {
            app.schedule();
            if app.quitting && !app.busy() {
                break;
            }
            let active = app.busy()
                || app.lookup.pending
                || app.seed.is_some()
                || app.picker.as_ref().is_some_and(|p| p.loading);
            if (dirty && last.elapsed() >= FRAME_TIME) || (active && last.elapsed() >= SPINNER_TICK)
            {
                let mut render = Ok(());
                term.draw(|f| render = view::draw(f, &mut app))?;
                render?;
                last = Instant::now();
                dirty = false;
            }
            let msg = if dirty {
                rx.recv_timeout(FRAME_TIME.saturating_sub(last.elapsed()))
                    .ok()
            } else if active {
                rx.recv_timeout(SPINNER_TICK.saturating_sub(last.elapsed()))
                    .ok()
            } else {
                rx.recv().ok()
            };
            if let Some(msg) = msg {
                app.apply(msg)?;
                for msg in rx.try_iter().take(127) {
                    app.apply(msg)?;
                }
                dirty = true;
            }
        }
        Ok(!app
            .rows
            .iter()
            .any(|r| matches!(r.phase, Phase::Failed | Phase::Cancelled)))
    })();
    input_stop.store(true, Ordering::Release);
    if result.is_err() {
        app.action(Action::Quit);
        while app.busy() {
            match rx.recv() {
                Ok(msg @ (Msg::Finished(..) | Msg::Checked(..))) => {
                    let _ = app.apply(msg);
                }
                Ok(Msg::Update(_, Event::Ask(r))) => r.reply(None),
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }
    drop(rx);
    let _ = input.join();
    result
}
