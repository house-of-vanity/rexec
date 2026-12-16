mod header;
mod hosts;
mod targets;
use super::*;
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, Paragraph, Wrap},
    Frame,
};

const MINT: Color = Color::Rgb(108, 235, 174);
const MUTED: Color = Color::Rgb(141, 160, 169);
const AMBER: Color = Color::Rgb(255, 195, 102);
const RED: Color = Color::Rgb(255, 124, 129);
const CYAN: Color = Color::Rgb(106, 202, 229);
const EDGE: Color = Color::Rgb(69, 102, 105);
const SELECT_BG: Color = Color::Rgb(26, 68, 72);
const SELECT_FG: Color = Color::Rgb(239, 251, 249);
const SPIN: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
fn tone(color: Color) -> Style {
    Style::default().fg(color)
}
fn strong(color: Color) -> Style {
    tone(color).add_modifier(Modifier::BOLD)
}
fn panel(title: String, accent: Color) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(tone(EDGE))
        .title(Span::styled(format!(" {title} "), strong(accent)))
}
fn badge(r: &Row, frame: usize) -> (String, Color) {
    if r.pending().is_some() || r.input_hint() {
        return ("? INPUT".into(), AMBER);
    }
    let spin = SPIN[(frame + r.id as usize) % SPIN.len()];
    match r.phase {
        Phase::Idle => ("· READY".into(), MUTED),
        Phase::Queued | Phase::Ready => ("· QUEUED".into(), MUTED),
        Phase::Checking => (format!("{spin} SSH KEY"), CYAN),
        Phase::Connecting => (format!("{spin} CONNECT"), CYAN),
        Phase::Running => (format!("{spin} RUN"), MINT),
        Phase::Stopping => (format!("{spin} STOP"), AMBER),
        Phase::Review => ("? SSH KEY".into(), AMBER),
        Phase::Ok => ("✓ OK".into(), MINT),
        Phase::Failed => ("× FAILED".into(), RED),
        Phase::Cancelled => ("– STOPPED".into(), MUTED),
    }
}
fn hint(r: &Row) -> String {
    if let Some(q) = r.pending() {
        if q.password {
            "sudo password".into()
        } else {
            q.prompt.clone()
        }
    } else if let Some((changed, _, _)) = &r.key {
        if *changed {
            "Changed SSH key".into()
        } else {
            "New SSH key".into()
        }
    } else if r.phase == Phase::Checking {
        format!(
            "{}s left",
            host_key::KEY_TIMEOUT
                .as_secs()
                .saturating_sub(r.phase_since.elapsed().as_secs())
        )
    } else {
        r.detail.clone()
    }
}
fn strip(text: &str, offset: usize) -> String {
    text.chars().skip(offset).collect()
}

pub(super) fn draw(f: &mut Frame, app: &mut App) -> io::Result<()> {
    let area = f.area();
    app.hits.clear();
    if area.width < 26 || area.height < 8 {
        let hint = if matches!(app.mode, Mode::Confirm(Action::Quit, _)) {
            "Stop and quit? y / Esc"
        } else {
            "Resize terminal\nCtrl-C quit"
        };
        f.render_widget(Paragraph::new(hint), area);
        return Ok(());
    }
    let layout = header::Header::new(area);
    let [header, body, notice, footer] = Layout::vertical([
        Constraint::Length(layout.height()),
        Constraint::Min(1),
        Constraint::Length(u16::from(!layout.compact)),
        Constraint::Length(1),
    ])
    .areas(area);
    let frame = (app.started.elapsed().as_millis() / runtime::SPINNER_TICK.as_millis()) as usize;
    layout.render(f, app, header, frame);
    if app.log_view && !app.rows.is_empty() {
        app.hits.push((body, Hit::Hosts));
        detailed_log(f, app, body)?;
    } else {
        hosts::table(f, app, body, frame);
    }

    let message = if app.notice.is_empty() && !app.lookup.pending {
        app.lookup.error.as_deref().unwrap_or("")
    } else {
        &app.notice
    };
    f.render_widget(Paragraph::new(message).style(tone(AMBER)), notice);
    let keys = if layout.compact && !message.is_empty() {
        message
    } else if app.editor.is_some() {
        "Enter apply  Esc undo  Tab next  F5 run/stop"
    } else if app.panel == Panel::Controls {
        match app.control {
            Control::Field(Field::Expression) => {
                "Enter edit  PgUp/PgDn preview  Arrows select  Tab hosts"
            }
            Control::Field(_) => "Enter edit  Arrows select  Tab hosts  ? keys  q quit",
            Control::Sudo => "Space toggle  Arrows select  Tab hosts  ? keys  q quit",
            _ => "Enter activate  Arrows select  Tab hosts  ? keys  q quit",
        }
    } else if app.log_view {
        "↑↓ scroll  ←→ pan  End follow  Esc back  i input  Tab controls"
    } else if app.rows.get(app.selected).is_some_and(Row::needs_input) {
        "Enter/click answer  l log  i queue  ↑↓ host  Tab controls  ? keys"
    } else {
        "↑↓ host  Enter log  Tab controls  i input  r rerun  ? keys  q quit"
    };
    f.render_widget(Paragraph::new(keys).style(strong(CYAN)), footer);
    if let Some(p) = &mut app.picker {
        app.hits.clear();
        targets::picker(f, p, &mut app.hits);
    } else if !matches!(app.mode, Mode::Overview) {
        app.hits.clear();
        if let Mode::Trust { ids, shown, .. } = &mut app.mode {
            *shown = ids.len();
        }
        modal(f, app);
    }
    Ok(())
}

fn detailed_log(f: &mut Frame, app: &mut App, body: Rect) -> io::Result<()> {
    let row = &mut app.rows[app.selected];
    let height = (body.height as usize).saturating_sub(2).max(1);
    app.page = height;
    let len = row.log.len();
    let max = len.saturating_sub(height);
    let start = app.scroll.unwrap_or(max).min(max);
    let lines = row
        .log
        .page(start, height)?
        .into_iter()
        .map(|e| {
            Line::styled(
                strip(&e.text, app.horizontal),
                if e.error { tone(RED) } else { Style::default() },
            )
        })
        .collect::<Vec<_>>();
    let pos = if app.scroll.is_none() {
        "follow".into()
    } else {
        format!("{}–{} / {len}", start + 1, (start + height).min(len))
    };
    f.render_widget(
        Paragraph::new(lines).block(panel(
            format!("{} · {pos} · $ {}", row.label, row.command),
            CYAN,
        )),
        body,
    );
    Ok(())
}
fn modal(f: &mut Frame, app: &App) {
    let a = f.area();
    let width = a.width.saturating_sub(4).min(86);
    let h = a.height.saturating_sub(2).min(match &app.mode {
        Mode::Help => 18,
        Mode::Trust {
            scope: InputScope::Queue,
            ..
        }
        | Mode::Group { .. } => 18,
        _ => 9,
    });
    let area = Rect::new(
        a.x + (a.width - width) / 2,
        a.y + (a.height - h) / 2,
        width,
        h,
    );
    f.render_widget(Clear, area);
    let mut lines = Vec::new();
    let title = match &app.mode {
        Mode::Help => {
            for s in [
                "↑ ↓ / j k    Select host",
                "Tab          Switch controls / hosts",
                "Enter        Activate control / answer host / open log",
                "Click        Answer a waiting host",
                "l            Open host log",
                "F5           Run or stop all tasks",
                "F3           Toggle sudo prompts for the next run",
                "PgUp PgDn    Scroll hosts or log",
                "Home / End   Start / follow latest",
                "i            Answer a request or send a line",
                "e            Select host expression",
                "+ / -        Pick known hosts / remove host",
                "r / R        Rerun selected / all",
                "x            Stop selected",
                "q            Quit",
                "Esc          Back",
            ] {
                lines.push(Line::from(s));
            }
            "Keys"
        }
        Mode::Trust {
            scope,
            ids,
            cursor: i,
            ..
        } => {
            let id = ids[*i];
            if let Some(r) = app.rows.iter().find(|r| r.id == id) {
                if let Some((changed, fp, _)) = &r.key {
                    lines.push(Line::styled(
                        format!(
                            "{}  {}@{}",
                            if *changed { "CHANGED" } else { "NEW" },
                            r.user,
                            r.label
                        ),
                        strong(if *changed { RED } else { AMBER }),
                    ));
                    lines.extend(fp.split("  ").map(Line::from));
                }
            }
            lines.push(Line::from(""));
            let keys = if *scope == InputScope::Queue {
                lines.push(Line::styled(
                    format!("{} pending · ↑↓ review", ids.len()),
                    tone(MUTED),
                ));
                let cap = h.saturating_sub(9).max(1) as usize;
                let start = i.saturating_sub(cap - 1);
                for id in ids.iter().skip(start).take(cap) {
                    if let Some(r) = app.rows.iter().find(|r| r.id == *id) {
                        lines.push(Line::from(format!(
                            "{} {}",
                            if r.id == ids[*i] { "›" } else { " " },
                            r.label
                        )));
                    }
                }
                "y trust once   a trust listed   Enter skip   Esc back"
            } else {
                "y trust once   Enter skip   Esc back"
            };
            lines.push(Line::styled(keys, tone(CYAN)));
            "SSH host keys"
        }
        Mode::Group { targets, cursor } => {
            lines.push(Line::from(format!(
                "{} pending passwords",
                targets.iter().filter(|r| r.active()).count()
            )));
            lines.push(Line::styled(
                "↑↓ select   Enter one by one   a one password for all   Esc back",
                tone(CYAN),
            ));
            let cap = h.saturating_sub(6).max(1) as usize;
            let start = cursor.saturating_sub(cap - 1);
            for (i, request) in targets.iter().enumerate().skip(start).take(cap) {
                lines.push(Line::styled(
                    format!(
                        "{} {}{}",
                        if i == *cursor { "›" } else { " " },
                        request.host,
                        if request.active() { "" } else { " · closed" }
                    ),
                    tone(if i == *cursor { AMBER } else { MUTED }),
                ));
            }
            "Sudo"
        }
        Mode::Secret { targets, .. } => {
            let alive = targets.iter().any(|r| r.active());
            if alive {
                let title = if targets.len() == 1 {
                    targets[0].host.clone()
                } else {
                    format!("{} hosts", targets.len())
                };
                lines.push(Line::styled(title, strong(AMBER)));
                lines.push(Line::from(if targets.len() == 1 && !targets[0].password {
                    targets[0].prompt.as_str()
                } else {
                    "sudo password:"
                }));
                lines.push(Line::styled(
                    "Input hidden · Enter send   Esc skip",
                    tone(CYAN),
                ));
            } else {
                lines.push(Line::from("Request closed · Enter dismiss"));
            }
            "Authentication"
        }
        Mode::Input { target, .. } => {
            if let Some(row) = app
                .rows
                .iter()
                .find(|r| r.id == *target && r.phase == Phase::Running)
            {
                lines.push(Line::from(row.label.as_str()));
                lines.push(Line::from(
                    "Input hidden · Enter send   Ctrl-D EOF   Esc back",
                ));
            } else {
                lines.push(Line::from("Session closed · Enter dismiss"));
            }
            "Send input"
        }
        Mode::Confirm(action, _) => {
            let stop_all = format!(
                "Stop {} active task{}?",
                app.active_count(),
                if app.active_count() == 1 { "" } else { "s" }
            );
            let what = match action {
                Action::StopAll => &stop_all,
                Action::Quit => "Stop active sessions and quit?",
                Action::All | Action::RunShown => "Stop active sessions and rerun all hosts?",
                Action::Retry(_) => "Stop and rerun this host?",
                Action::Remove(_) => "Stop and remove this host?",
                Action::Stop(_) => "Stop this host?",
            };
            lines.push(Line::from(what.to_owned()));
            lines.push(Line::styled("y confirm   Enter / Esc back", tone(CYAN)));
            "Confirm"
        }
        Mode::Overview => return,
    };
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(panel(title.into(), AMBER)),
        area,
    );
}
