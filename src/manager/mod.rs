mod input;
mod log;
mod picker;
mod runtime;
mod settings;
mod targets;
mod view;
use self::log::Log;
use crate::{
    host_key::{self, Trust},
    session::{Connection, Event, Task},
    sudo::Request,
    Args, Host,
};
use crossterm::event::{Event as TermEvent, KeyEventKind};
use picker::{Picker, PickerFocus};
use ratatui::layout::Rect;
pub(crate) use runtime::run;
use settings::{Field, FieldEdit};
use std::collections::{HashMap, HashSet};
use std::{
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use targets::{Discovery, Lookup, Sources};
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

#[derive(Clone)]
struct Config {
    targets: Sources,
    sudo_prompts: bool,
    command: String,
    user: String,
    parallel: usize,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Controls,
    Hosts,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Run,
    Known,
    Sudo,
    Field(Field),
}

#[derive(Clone, Copy)]
enum Hit {
    Control(Control),
    Host(u64),
    Hosts,
    Preview,
    PickerRow(usize),
    Search,
}

impl Control {
    fn next(self, back: bool) -> Self {
        const ORDER: [Control; 7] = [
            Control::Run,
            Control::Known,
            Control::Sudo,
            Control::Field(Field::Expression),
            Control::Field(Field::User),
            Control::Field(Field::Parallel),
            Control::Field(Field::Command),
        ];
        let i = ORDER.iter().position(|&c| c == self).unwrap();
        ORDER[(i + if back { ORDER.len() - 1 } else { 1 }) % ORDER.len()]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Queued,
    Checking,
    Review,
    Ready,
    Connecting,
    Running,
    Stopping,
    Ok,
    Failed,
    Cancelled,
}
impl Phase {
    fn worker(self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Connecting | Self::Running | Self::Stopping
        )
    }
    fn active(self) -> bool {
        self.worker() || matches!(self, Self::Queued | Self::Review | Self::Ready)
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    Nothing,
    Retry,
    Remove,
}
struct Row {
    host: Host,
    label: String,
    origin: &'static str,
    sudo_prompts: bool,
    listed: bool,
    queued_at: Option<Instant>,
    phase_since: Instant,
    id: u64,
    phase: Phase,
    user: String,
    command: String,
    conn: Arc<Connection>,
    key: Option<(bool, String, String)>,
    pin: Option<String>,
    requests: Vec<Arc<Request>>,
    input_hint: bool,
    log: Log,
    detail: String,
    after: After,
}
impl Row {
    fn new(host: Host, id: u64) -> Self {
        Self {
            label: crate::terminal::clean(&host.label(&None)),
            host,
            origin: "expression",
            sudo_prompts: true,
            listed: true,
            queued_at: None,
            phase_since: Instant::now(),
            id,
            phase: Phase::Idle,
            user: String::new(),
            command: String::new(),
            conn: Arc::default(),
            key: None,
            pin: None,
            requests: Vec::new(),
            input_hint: false,
            log: Log::default(),
            detail: String::new(),
            after: After::Nothing,
        }
    }
    fn pending(&self) -> Option<&Arc<Request>> {
        self.requests.iter().find(|r| r.active())
    }
    fn input_hint(&self) -> bool {
        self.phase == Phase::Running && self.input_hint
    }
    fn needs_input(&self) -> bool {
        self.phase == Phase::Review || self.pending().is_some() || self.input_hint()
    }
    fn set_phase(&mut self, phase: Phase) {
        self.phase_since = Instant::now();
        if phase == Phase::Queued {
            self.queued_at = Some(self.phase_since);
        }
        self.phase = phase;
    }
    fn elapsed(&self, now: Instant) -> Option<Duration> {
        let end = if self.phase.active() {
            now
        } else {
            self.phase_since
        };
        self.queued_at
            .map(|start| end.saturating_duration_since(start))
    }
}
enum Msg {
    Terminal(TermEvent),
    InputError(io::Error),
    Discovery(u64, Discovery),
    Catalog(u64, io::Result<crate::inventory::KnownHosts>),
    Checked(u64, io::Result<Trust>),
    Update(u64, Event),
    Finished(u64, io::Result<i32>),
}
#[derive(Clone, Copy)]
enum Action {
    Quit,
    Remove(u64),
    Retry(u64),
    All,
    RunShown,
    Stop(u64),
    StopAll,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum InputScope {
    Host,
    Queue,
}
enum Mode {
    Overview,
    Help,
    Trust {
        scope: InputScope,
        ids: Vec<u64>,
        cursor: usize,
        shown: usize,
    },
    Group {
        targets: Vec<Arc<Request>>,
        cursor: usize,
    },
    Secret {
        targets: Vec<Arc<Request>>,
        rest: std::collections::VecDeque<Arc<Request>>,
        value: Zeroizing<String>,
    },
    Input {
        target: u64,
        value: Zeroizing<String>,
    },
    Confirm(Action, Box<Mode>),
}
struct App {
    cfg: Config,
    rows: Vec<Row>,
    selected: usize,
    top: usize,
    log_view: bool,
    scroll: Option<usize>,
    horizontal: usize,
    caret: usize,
    mode: Mode,
    editor: Option<FieldEdit>,
    notice: String,
    stamp: u64,
    lookup: Lookup,
    parked: HashMap<Host, Row>,
    inventory_dirty: bool,
    picker: Option<Picker>,
    seed: Option<Vec<String>>,
    catalog_id: u64,
    preview_top: usize,
    preview_page: usize,
    panel: Panel,
    control: Control,
    hits: Vec<(Rect, Hit)>,
    shown_run: Option<HashSet<u64>>,
    auto: bool,
    quitting: bool,
    started: Instant,
    ended: Option<Instant>,
    tx: SyncSender<Msg>,
    page: usize,
}
impl App {
    fn new(args: &Args, tx: SyncSender<Msg>) -> Self {
        let cfg = Config {
            targets: Sources {
                expression: if args.known_hosts {
                    String::new()
                } else {
                    args.expression.join(" ")
                },
                ..Sources::default()
            },
            sudo_prompts: true,
            command: args.command.clone(),
            user: args.username.clone(),
            parallel: args.parallel.get(),
        };
        let mut app = Self {
            cfg,
            rows: Vec::new(),
            selected: 0,
            top: 0,
            log_view: false,
            scroll: None,
            horizontal: 0,
            caret: 0,
            mode: Mode::Overview,
            editor: None,
            notice: String::new(),
            stamp: 0,
            lookup: Lookup::default(),
            parked: HashMap::new(),
            inventory_dirty: false,
            picker: None,
            seed: None,
            catalog_id: 0,
            preview_top: 0,
            preview_page: 4,
            panel: Panel::Controls,
            control: Control::Run,
            hits: Vec::new(),
            shown_run: Some(HashSet::new()),
            auto: args.noconfirm && !args.expression.is_empty() && !args.command.is_empty(),
            quitting: false,
            started: Instant::now(),
            ended: Some(Instant::now()),
            tx,
            page: 10,
        };
        if args.expression.is_empty() {
            app.focus_field(Field::Expression);
        } else if args.command.is_empty() {
            app.focus_field(Field::Command);
        }
        if args.known_hosts {
            if args.expression.is_empty() {
                app.open_picker();
            } else {
                app.seed = Some(args.expression.clone());
                app.load_catalog();
            }
        } else if !app.cfg.targets.expression.is_empty() {
            app.lookup.refresh(false);
        }
        app
    }
    fn next_id(&mut self) -> u64 {
        self.stamp += 1;
        self.stamp
    }
    fn active_count(&self) -> usize {
        self.rows.iter().filter(|r| r.phase.active()).count()
    }
    fn target_count(&self) -> usize {
        self.rows.iter().filter(|r| r.listed).count()
    }
    fn primary(&mut self) {
        let run_after_lookup = self.editor.is_some() && self.lookup.pending;
        match (self.shown_run.is_some(), self.busy()) {
            (true, false) if self.commit_field() => {
                if run_after_lookup && !self.cfg.command.trim().is_empty() {
                    self.auto = true;
                    self.notice = "Waiting for host lookup…".into();
                } else {
                    self.request(Action::RunShown);
                }
            }
            (false, true) => self.request(Action::StopAll),
            _ => {}
        }
    }
    fn busy(&self) -> bool {
        self.rows.iter().any(|r| r.phase.active())
    }
    fn start(&mut self, idx: usize) {
        if !self.rows[idx].listed || self.lookup.error.is_some() {
            return;
        }
        if self.cfg.command.trim().is_empty() {
            self.focus_field(Field::Command);
            self.notice = "Enter a command".into();
            return;
        }
        if !self.busy() {
            self.started = Instant::now();
            self.ended = None;
        }
        let id = self.next_id();
        let row = &mut self.rows[idx];
        let origin = row.origin;
        *row = Row::new(row.host.clone(), id);
        row.origin = origin;
        row.set_phase(Phase::Queued);
        row.command = self.cfg.command.clone();
        row.user = self.cfg.user.clone();
        row.sudo_prompts = self.cfg.sudo_prompts;
        self.notice.clear();
        if self.selected == idx {
            self.scroll = None;
            self.horizontal = 0;
        }
    }
    fn stop(&mut self, idx: usize, after: After) {
        let row = &mut self.rows[idx];
        row.conn.cancel();
        for r in &row.requests {
            r.reply(None);
        }
        row.after = after;
        if row.phase.worker() {
            row.set_phase(Phase::Stopping);
        } else {
            row.set_phase(Phase::Cancelled);
            self.inventory_dirty |= !row.listed;
            self.after(idx);
        }
    }
    fn after(&mut self, idx: usize) {
        match std::mem::replace(&mut self.rows[idx].after, After::Nothing) {
            After::Retry if !self.quitting => self.start(idx),
            After::Remove => {
                self.rows.remove(idx);
                self.adjust_selection(idx);
            }
            _ => {}
        }
    }
    fn adjust_selection(&mut self, removed: usize) {
        if self.selected == removed {
            self.log_view = false;
            self.scroll = None;
        }
        self.selected = if self.selected > removed {
            self.selected - 1
        } else {
            self.selected.min(self.rows.len().saturating_sub(1))
        };
    }
    fn action(&mut self, action: Action) {
        self.mode = Mode::Overview;
        match action {
            Action::Quit => {
                self.quitting = true;
                self.auto = false;
                for i in (0..self.rows.len()).rev() {
                    if self.rows[i].phase.active() {
                        self.stop(i, After::Nothing);
                    }
                }
            }
            Action::StopAll => {
                self.auto = false;
                for i in (0..self.rows.len()).rev() {
                    if self.rows[i].phase.active() {
                        self.stop(i, After::Nothing);
                    }
                }
            }
            Action::All | Action::RunShown => {
                self.panel = Panel::Hosts;
                self.log_view = false;
                self.scroll = None;
                self.horizontal = 0;
                if self.cfg.command.trim().is_empty() {
                    self.focus_field(Field::Command);
                    self.notice = "Enter a command".into();
                    return;
                }
                if self.target_count() == 0 {
                    self.focus_field(Field::Expression);
                    self.notice = "Enter an expression or pick known hosts".into();
                    return;
                }
                for i in 0..self.rows.len() {
                    if matches!(action, Action::RunShown)
                        && !self
                            .shown_run
                            .as_ref()
                            .is_some_and(|ids| ids.contains(&self.rows[i].id))
                    {
                        continue;
                    }
                    if !self.rows[i].listed || self.rows[i].after == After::Remove {
                        continue;
                    } else if self.rows[i].phase.active() {
                        self.stop(i, After::Retry)
                    } else {
                        self.start(i)
                    }
                }
            }
            Action::Remove(id) | Action::Retry(id) | Action::Stop(id) => {
                if let Some(i) = self.rows.iter().position(|r| r.id == id) {
                    match action {
                        Action::Retry(_) if !self.rows[i].phase.active() => self.start(i),
                        Action::Retry(_) => self.stop(i, After::Retry),
                        Action::Remove(_) => {
                            let host = self.rows[i].host.clone();
                            self.cfg.targets.picked.retain(|h| h != &host);
                            if let Some(c) = self.lookup.entries.iter_mut().find(|c| c.host == host)
                            {
                                c.listed = false;
                            }
                            self.cfg.targets.excluded.insert(host);
                            self.stop(i, After::Remove);
                            self.lookup.refresh(false);
                        }
                        Action::Stop(_) if self.rows[i].phase.active() => {
                            self.stop(i, After::Nothing)
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    fn schedule(&mut self) {
        if self.quitting {
            return;
        }
        self.dispatch_lookup();
        self.sync_rows();
        if self.auto && self.seed.is_none() && !self.lookup.pending {
            self.auto = false;
            if self.target_count() > 0 && self.lookup.error.is_none() {
                self.request(Action::All);
            } else if self.lookup.error.is_none() && self.target_count() == 0 {
                self.notice = "No resolved hosts".into();
            }
        }
        let mut slots = self
            .cfg
            .parallel
            .saturating_sub(self.rows.iter().filter(|r| r.phase.worker()).count());
        // Check queued keys first, then use free slots for verified hosts.
        let checking = self.rows.iter().any(|r| r.phase == Phase::Queued);
        for row in &mut self.rows {
            if slots == 0 {
                break;
            }
            let check = row.phase == Phase::Queued;
            if !check && (checking || row.phase != Phase::Ready) {
                continue;
            }
            slots -= 1;
            row.set_phase(if check {
                Phase::Checking
            } else {
                Phase::Connecting
            });
            let forward = row.sudo_prompts;
            let (id, host, user, command, pin, conn, tx) = (
                row.id,
                row.host.clone(),
                row.user.clone(),
                row.command.clone(),
                row.pin.clone(),
                row.conn.clone(),
                self.tx.clone(),
            );
            thread::spawn(move || {
                if check {
                    let result = host_key::inspect_until(&host, &user, &conn.cancelled);
                    let _ = tx.send(Msg::Checked(id, result));
                } else {
                    let task = Task {
                        host: &host,
                        user: &user,
                        command: &command,
                        pin: pin.as_deref(),
                        ask_sudo: forward,
                        live_input: true,
                    };
                    let result = task.execute(&conn, |ev| {
                        let _ = tx.send(Msg::Update(id, ev));
                    });
                    let _ = tx.send(Msg::Finished(id, result));
                }
            });
        }
    }
    fn apply(&mut self, msg: Msg) -> io::Result<()> {
        match msg {
            Msg::Terminal(TermEvent::Key(k)) if k.kind != KeyEventKind::Release => self.key(k),
            Msg::Terminal(TermEvent::Paste(s)) => self.paste(s),
            Msg::Terminal(TermEvent::Mouse(ev)) => self.mouse(ev),
            Msg::Terminal(_) => {}
            Msg::InputError(e) => return Err(e),
            Msg::Discovery(g, ev) if self.lookup.version() == g => self.discovery(ev),
            Msg::Catalog(id, result) if self.catalog_id == id => self.catalog(result),
            Msg::Catalog(..) | Msg::Discovery(..) => {}
            Msg::Checked(id, result) => {
                self.inventory_dirty |= self.rows.iter().any(|r| r.id == id && !r.listed);
                if let Some(i) = self.rows.iter().position(|r| r.id == id) {
                    let r = &mut self.rows[i];
                    if r.conn.cancelled.load(Ordering::Acquire) {
                        r.set_phase(Phase::Cancelled);
                        self.after(i);
                    } else {
                        match result {
                            Ok(Trust::Known) => r.set_phase(Phase::Ready),
                            Ok(Trust::Review {
                                changed,
                                description,
                                pin,
                            }) => {
                                r.set_phase(Phase::Review);
                                r.key = Some((changed, description, pin));
                                if let Mode::Trust {
                                    scope: InputScope::Queue,
                                    ids,
                                    ..
                                } = &mut self.mode
                                {
                                    ids.push(id);
                                }
                            }
                            Err(e) => {
                                r.set_phase(Phase::Failed);
                                r.detail = crate::terminal::clean(&e.to_string());
                                r.log.push(true, r.detail.clone(), false)?;
                                self.after(i);
                            }
                        }
                    }
                }
            }
            Msg::Update(id, ev) => {
                if let Some(r) = self.rows.iter_mut().find(|r| r.id == id) {
                    match ev {
                        Event::Running if r.phase != Phase::Stopping => r.set_phase(Phase::Running),
                        Event::Running => {}
                        Event::Line {
                            stderr,
                            text,
                            partial,
                        } => {
                            let prompt = text.trim_end();
                            r.input_hint = prompt.ends_with('?')
                                || prompt.ends_with("[y/N]")
                                || prompt.ends_with("[Y/n]");
                            r.log.push(stderr, text, partial)?;
                        }
                        Event::Ask(req) => {
                            if r.phase == Phase::Stopping {
                                req.reply(None);
                            } else {
                                r.requests.retain(|p| p.active());
                                r.requests.push(Arc::new(req));
                            }
                        }
                    }
                }
            }
            Msg::Finished(id, result) => {
                self.inventory_dirty |= self.rows.iter().any(|r| r.id == id && !r.listed);
                if let Some(i) = self.rows.iter().position(|r| r.id == id) {
                    let r = &mut self.rows[i];
                    r.requests.clear();
                    if r.conn.cancelled.load(Ordering::Acquire) {
                        r.set_phase(Phase::Cancelled);
                        r.detail = "Stopped".into();
                    } else {
                        match result {
                            Ok(code) => {
                                r.set_phase(if code == 0 { Phase::Ok } else { Phase::Failed });
                                r.detail = format!("exit {code}");
                            }
                            Err(e) => {
                                r.set_phase(Phase::Failed);
                                r.detail = crate::terminal::clean(&e.to_string());
                                r.log.push(true, r.detail.clone(), false)?;
                            }
                        }
                    }
                    self.after(i);
                }
            }
        }
        if !self.busy() && self.ended.is_none() {
            self.ended = Some(Instant::now());
        }
        Ok(())
    }
}
