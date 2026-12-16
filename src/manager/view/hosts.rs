use super::*;

struct Table {
    area: Rect,
    left: u16,
    right: u16,
    edge: Style,
}

enum Rule {
    Top,
    Middle,
    Bottom,
}

impl Table {
    fn rule(&self, f: &mut Frame, y: u16, rule: Rule) {
        let (left, joint, right) = match rule {
            Rule::Top => ('┌', '┬', '┐'),
            Rule::Middle => ('├', '┼', '┤'),
            Rule::Bottom => ('└', '┴', '┘'),
        };
        let rule = format!(
            "{left}{}{joint}{}{right}",
            "─".repeat(self.left.into()),
            "─".repeat(self.right.into())
        );
        f.buffer_mut().set_string(self.area.x, y, rule, self.edge);
    }

    fn cells(&self, f: &mut Frame, y: u16, left: Line, right: Line) {
        let x = self.area.x;
        let mid = x + self.left + 1;
        let buf = f.buffer_mut();
        buf.set_string(x, y, "│", self.edge);
        buf.set_line(x + 2, y, &left, self.left.saturating_sub(2));
        buf.set_string(mid, y, "│", self.edge);
        buf.set_line(mid + 2, y, &right, self.right.saturating_sub(1));
        buf.set_string(self.area.right() - 1, y, "│", self.edge);
    }

    fn close(&self, f: &mut Frame, from: u16) {
        let bottom = self.area.bottom() - 1;
        for y in from..bottom {
            self.cells(f, y, Line::default(), Line::default());
        }
        self.rule(f, bottom, Rule::Bottom);
    }
}

fn clock(duration: Duration, finished: bool) -> String {
    let s = duration.as_secs();
    if s == 0 && finished {
        format!("{}ms", duration.as_millis())
    } else if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

pub(super) fn table(f: &mut Frame, app: &mut App, area: Rect, frame: usize) {
    if area.height == 0 || area.width < 5 {
        return;
    }
    let focus =
        app.panel == Panel::Hosts && matches!(app.mode, Mode::Overview) && app.picker.is_none();
    app.hits.push((area, Hit::Hosts));
    let left = (area.width / 4).clamp(15, 32).min(area.width - 4);
    let table = Table {
        area,
        left,
        right: area.width - left - 3,
        edge: tone(if focus { CYAN } else { EDGE }),
    };
    let mut y = area.y;
    table.rule(f, y, Rule::Top);
    y += 1;
    if y >= area.bottom() {
        return;
    }
    if area.height == 2 {
        table.rule(f, y, Rule::Bottom);
        return;
    }
    let heading = if app.rows.is_empty() {
        "Hosts".into()
    } else {
        format!("Hosts {}/{}", app.selected + 1, app.rows.len())
    };
    table.cells(
        f,
        y,
        Line::styled(heading, strong(MINT)),
        Line::styled("Live output", strong(CYAN)),
    );
    y += 1;
    if area.height == 3 {
        table.rule(f, y, Rule::Bottom);
        return;
    }
    if area.height > 4 {
        table.rule(f, y, Rule::Middle);
        y += 1;
    }
    let available = area.bottom() - y;
    if app.rows.is_empty() {
        let msg = if app.lookup.pending && app.expression_draft().is_none() {
            "Resolving…"
        } else {
            "No resolved hosts"
        };
        table.cells(
            f,
            y,
            Line::styled(msg, tone(MUTED)),
            Line::styled("e expression   + known hosts", tone(MUTED)),
        );
        table.close(f, y + 1);
        return;
    }
    let mut height = available.saturating_sub(1).clamp(1, log::TAIL_LINES as u16);
    if (10..12).contains(&available) {
        height = 4;
    }
    let stride = height + 1;
    let page = (available / stride).max(1) as usize;
    app.page = page;
    app.top = app
        .top
        .min(app.selected)
        .max((app.selected + 1).saturating_sub(page))
        .min(app.rows.len().saturating_sub(page));
    let end = (app.top + page).min(app.rows.len());
    let now = Instant::now();
    for (index, row) in app.rows.iter().enumerate().take(end).skip(app.top) {
        let band = Rect::new(area.x + 1, y, area.width - 2, height);
        app.hits
            .push((Rect::new(area.x, y, area.width, height), Hit::Host(row.id)));
        let selected = index == app.selected;
        if selected {
            let highlight = if focus {
                band
            } else {
                Rect {
                    width: table.left,
                    ..band
                }
            };
            f.buffer_mut()
                .set_style(highlight, tone(SELECT_FG).bg(SELECT_BG));
        }
        let (badge, color) = badge(row, frame);
        let label = format!("{} {}", if selected { "▸" } else { " " }, row.label);
        let mut status = Line::styled(badge, strong(color));
        let mut time = Line::default();
        if let Some(duration) = row.elapsed(now) {
            let timer = clock(duration, !row.phase.active());
            let room = usize::from(table.left.saturating_sub(2));
            let gap = room.saturating_sub(status.width() + timer.len());
            if gap > 0 {
                status.push_span(" ".repeat(gap));
                status.push_span(Span::styled(
                    timer,
                    tone(if selected { SELECT_FG } else { MUTED }),
                ));
            } else {
                time = Line::styled(timer, tone(MUTED));
            }
        }
        let address = row.host.ip.map(|ip| ip.to_string()).unwrap_or_default();
        let mut info = [
            Line::styled(label, strong(if selected { MINT } else { Color::Reset })),
            status,
            time,
            Line::styled(hint(row), tone(color)),
            Line::styled(
                if row.listed {
                    row.origin
                } else {
                    "current run"
                },
                tone(MUTED),
            ),
            Line::styled(
                if address == row.host.name {
                    ""
                } else {
                    &address
                },
                tone(MUTED),
            ),
        ]
        .into_iter()
        .filter(|line| line.width() > 0);
        let mut tail = row.log.tail(height as usize);
        for _ in 0..height {
            let output = tail
                .next()
                .map(|e| {
                    Line::styled(
                        e.text.as_str(),
                        if e.error { tone(RED) } else { Style::default() },
                    )
                })
                .unwrap_or_default();
            table.cells(f, y, info.next().unwrap_or_default(), output);
            y += 1;
        }
        if y < area.bottom() - 1 {
            table.rule(f, y, Rule::Middle);
            y += 1;
        }
    }
    table.close(f, y);
}
