use super::targets::{field, one_line};
use super::*;

pub(super) struct Header {
    pub compact: bool,
    wrap_actions: bool,
    stacked: bool,
    show_preview: bool,
}

impl Header {
    pub fn new(screen: Rect) -> Self {
        let stacked = screen.width < 64;
        let narrow = screen.width < 54;
        let full_height = 7 + u16::from(stacked) + u16::from(narrow);
        let compact = screen.height.saturating_sub(full_height) < 10;
        Self {
            compact,
            wrap_actions: narrow && !compact,
            stacked,
            show_preview: screen.height >= 11,
        }
    }

    pub fn height(&self) -> u16 {
        let actions = 1 + u16::from(self.wrap_actions);
        let fields = 2 + u16::from(self.stacked) + u16::from(self.show_preview);
        let frame_and_totals = if self.compact { 1 } else { 3 };
        actions + fields + frame_and_totals
    }

    pub fn render(&self, f: &mut Frame, app: &mut App, area: Rect, frame: usize) {
        let elapsed = app
            .ended
            .unwrap_or_else(Instant::now)
            .saturating_duration_since(app.started)
            .as_secs();
        let active = app.active_count();
        if active == 0 {
            let visible = app.shown_run.get_or_insert_with(HashSet::new);
            visible.clear();
            visible.extend(app.rows.iter().filter(|r| r.listed).map(|r| r.id));
        } else {
            app.shown_run = None;
        }
        let needs = app.rows.iter().filter(|r| r.needs_input()).count();
        let ok = app.rows.iter().filter(|r| r.phase == Phase::Ok).count();
        let failed = app.rows.iter().filter(|r| r.phase == Phase::Failed).count();
        let stopped = app
            .rows
            .iter()
            .filter(|r| r.phase == Phase::Cancelled)
            .count();
        let state = if app.quitting {
            "STOPPING"
        } else if active > 0 {
            if active == needs {
                "WAITING"
            } else {
                "RUNNING"
            }
        } else if (app.lookup.pending || app.seed.is_some()) && app.expression_draft().is_none() {
            "RESOLVING"
        } else if app.lookup.error.is_some() && app.expression_draft().is_none() {
            "HOST ERROR"
        } else if app.rows.iter().any(|r| r.phase != Phase::Idle) {
            "FINISHED"
        } else {
            "READY"
        };
        let spin = if matches!(state, "RUNNING" | "RESOLVING") {
            format!("{} ", SPIN[frame % SPIN.len()])
        } else {
            String::new()
        };
        let focus = app.panel == Panel::Controls
            && matches!(app.mode, Mode::Overview)
            && app.picker.is_none();
        let mut border = panel(
            format!(
                "rexec / {spin}{state}  {:02}:{:02}",
                elapsed / 60,
                elapsed % 60
            ),
            MINT,
        )
        .border_style(tone(if focus { MINT } else { EDGE }));
        if self.compact {
            border = border.borders(ratatui::widgets::Borders::TOP);
        }
        let inner = border.inner(area);
        f.render_widget(border, area);
        let n = if active > 0 {
            active
        } else {
            app.target_count()
        };
        let verb = if active > 0 { "Stop" } else { "Run" };
        let tiny = self.compact && area.width < 54;
        let primary = if tiny {
            format!("[F5 {verb} {n}]")
        } else {
            format!("[F5 {verb} {n} task{}]", if n == 1 { "" } else { "s" })
        };
        let known = if tiny {
            "[+]"
        } else if self.stacked {
            "[+ Peers]"
        } else {
            "[+ Known hosts]"
        };
        let sudo = if area.width < 38 || tiny {
            "Sudo"
        } else {
            "Sudo prompts"
        };
        let check = if app.cfg.sudo_prompts { 'x' } else { ' ' };
        let labels = [
            (Control::Run, primary),
            (Control::Known, known.to_owned()),
            (
                Control::Sudo,
                if tiny {
                    format!("[{check}] {sudo}")
                } else {
                    format!("[{check}] {sudo} F3")
                },
            ),
        ];
        let mut x = inner.x;
        let mut y = inner.y;
        for (control, label) in labels {
            if self.wrap_actions && control == Control::Known {
                x = inner.x;
                y += 1;
            }
            let width = (label.len() as u16).min(inner.right().saturating_sub(x));
            let button = Rect::new(x, y, width, 1);
            app.hits.push((button, Hit::Control(control)));
            let color = if control == Control::Run && active > 0 {
                AMBER
            } else {
                MINT
            };
            let style = if focus && app.control == control {
                strong(color).add_modifier(Modifier::REVERSED)
            } else {
                tone(color)
            };
            f.render_widget(Paragraph::new(label).style(style), button);
            x += width + 1;
        }
        let mut row = y - inner.y + 1;
        let expr = one_line(inner, row);
        if !self.stacked {
            let [expression, user, parallel] = Layout::horizontal([
                Constraint::Fill(1),
                Constraint::Length((inner.width / 4).min(24)),
                Constraint::Length(16),
            ])
            .areas(expr);
            config_field(f, app, Field::Expression, expression, focus);
            config_field(f, app, Field::User, user, focus);
            config_field(f, app, Field::Parallel, parallel, focus);
        } else {
            config_field(f, app, Field::Expression, expr, focus);
        }
        row += 1;
        if self.show_preview {
            preview(f, app, one_line(inner, row));
            row += 1;
        }
        if self.stacked {
            let [user, parallel] =
                Layout::horizontal([Constraint::Fill(1), Constraint::Length(15)])
                    .areas(one_line(inner, row));
            config_field(f, app, Field::User, user, focus);
            config_field(f, app, Field::Parallel, parallel, focus);
            row += 1;
        }
        config_field(f, app, Field::Command, one_line(inner, row), focus);
        if self.compact {
            return;
        }
        let mut totals = Line::from(vec![
            Span::styled(format!("{active} active  "), tone(CYAN)),
            Span::styled(format!("{needs} input  "), tone(AMBER)),
            Span::styled(format!("{ok} ok  "), tone(MINT)),
            Span::styled(
                format!("{failed} failed"),
                tone(if failed == 0 { MUTED } else { RED }),
            ),
        ]);
        if stopped > 0 {
            totals.push_span(Span::styled(format!("  {stopped} stopped"), tone(MUTED)));
        }
        f.render_widget(Paragraph::new(totals), one_line(inner, row + 1));
    }
}

fn config_field(f: &mut Frame, app: &mut App, id: Field, area: Rect, focus: bool) {
    if area.is_empty() {
        return;
    }
    let control = Control::Field(id);
    app.hits.push((area, Hit::Control(control)));
    let selected = focus && app.control == control;
    let draft = app.editor.as_ref().filter(|e| e.field == id);
    let value = match draft {
        Some(e) => std::borrow::Cow::Borrowed(e.value.as_str()),
        None => id.value(&app.cfg),
    };
    let label = match id {
        Field::Expression => "Expression",
        Field::Command => "Command",
        Field::User => "User",
        Field::Parallel => "Parallel",
    };
    field(
        f,
        area,
        label,
        &value,
        selected,
        draft.filter(|_| selected).map(|e| e.caret),
    );
}

fn preview(f: &mut Frame, app: &mut App, area: Rect) {
    let count = app.lookup.entries.partition_point(|c| c.expression);
    if app.panel != Panel::Controls || app.control != Control::Field(Field::Expression) {
        let picked = app.cfg.targets.picked.len();
        if count > 0 || picked > 0 {
            let sources = match (count, picked) {
                (0, _) => format!("{picked} picked"),
                (_, 0) => format!("{count} generated"),
                _ => format!("{count} generated · {picked} picked"),
            };
            f.render_widget(
                Paragraph::new(format!("  {sources}")).style(tone(MUTED)),
                area,
            );
        }
        return;
    }
    app.hits.push((area, Hit::Preview));
    app.preview_top = app.preview_top.min(count.saturating_sub(1));
    if count == 0 || area.is_empty() {
        app.preview_page = 1;
        return;
    }
    let start = app.preview_top;
    let counter = format!(" {}/{}", start + 1, count);
    let room = usize::from(area.width).saturating_sub(counter.len());
    let mut line = Line::from("  ");
    let mut width = line.width();
    let mut shown = 0;
    for candidate in &app.lookup.entries[start..count] {
        let (mark, color) = if candidate.host.ip.is_some() {
            ("✓ ", MINT)
        } else {
            ("× ", RED)
        };
        let name = Span::raw(candidate.host.label(&None));
        let needed = 2 + name.width();
        if shown > 0 && width + needed > room {
            break;
        }
        width += needed + 2;
        line.push_span(Span::styled(mark, strong(color)));
        line.push_span(name);
        line.push_span("  ");
        shown += 1;
    }
    app.preview_page = shown.max(1);
    let paged = start > 0 || shown < count;
    let names = Rect {
        width: if paged { room as u16 } else { area.width },
        ..area
    };
    f.render_widget(Paragraph::new(line), names);
    if paged {
        f.render_widget(
            Paragraph::new(counter).right_aligned().style(tone(MUTED)),
            Rect::new(names.right(), area.y, area.width - names.width, 1),
        );
    }
}
