use super::*;

pub(super) fn field(
    f: &mut Frame,
    area: Rect,
    label: &str,
    value: &str,
    selected: bool,
    caret: Option<usize>,
) {
    if area.is_empty() {
        return;
    }
    let accent = if caret.is_some() {
        AMBER
    } else if selected {
        MINT
    } else {
        MUTED
    };
    if selected {
        f.buffer_mut()
            .set_style(area, tone(SELECT_FG).bg(SELECT_BG));
    }
    let prefix = Span::styled(
        format!("{} {label} ", if selected { "▸" } else { " " }),
        strong(accent),
    );
    let x = area.x + (prefix.width() as u16).min(area.width);
    let room = usize::from(area.right().saturating_sub(x)).saturating_sub(1);
    let end = caret.unwrap_or(0).min(value.len());
    let mut start = end;
    let mut used = 0;
    for (i, ch) in value[..end].char_indices().rev() {
        let w = Span::raw(ch.to_string()).width();
        if used + w > room {
            break;
        }
        used += w;
        start = i;
    }
    let line = Line::from(vec![prefix, Span::raw(&value[start..])]);
    f.render_widget(Paragraph::new(line), area);
    if caret.is_some() {
        f.set_cursor_position(((x + used as u16).min(area.right() - 1), area.y));
    }
}

pub(super) fn one_line(area: Rect, y: u16) -> Rect {
    Rect::new(
        area.x,
        area.y.saturating_add(y),
        area.width,
        u16::from(y < area.height),
    )
}

pub(super) fn picker(f: &mut Frame, p: &mut Picker, hits: &mut Vec<(Rect, Hit)>) {
    let screen = f.area();
    let width = screen.width.saturating_sub(2).min(88);
    let height = screen.height.saturating_sub(2).min(26);
    let area = Rect::new(
        (screen.width - width) / 2,
        (screen.height - height) / 2,
        width,
        height,
    );
    f.render_widget(Clear, area);
    let shell = panel(format!("Known hosts · {} picked", p.count()), CYAN).border_style(tone(CYAN));
    let inner = shell.inner(area);
    f.render_widget(shell, area);
    let [filter, info, list, status, keys] = Layout::vertical([
        Constraint::Length(if inner.height >= 8 { 3 } else { 1 }),
        Constraint::Length(u16::from(!p.message.is_empty())),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    hits.push((filter, Hit::Search));
    let searching = p.focus == PickerFocus::Search;
    let input = if filter.height >= 3 {
        let border = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(tone(if searching { CYAN } else { EDGE }));
        let input = border.inner(filter);
        f.render_widget(border, filter);
        input
    } else {
        filter
    };
    field(
        f,
        input,
        "Search",
        &p.query,
        searching,
        searching.then_some(p.caret),
    );
    f.render_widget(Paragraph::new(p.message.as_str()).style(tone(AMBER)), info);
    p.page = usize::from(list.height).max(1);
    let start = (p.cursor + 1).saturating_sub(p.page);
    if p.visible.is_empty() {
        let hint = if p.loading {
            "Reading known_hosts…"
        } else if p.hosts.is_empty() {
            "No selectable hostnames"
        } else {
            "No matches"
        };
        f.render_widget(Paragraph::new(hint).style(tone(MUTED)), list);
    }
    for (pos, &idx) in p.visible.iter().enumerate().skip(start).take(p.page) {
        hits.push((one_line(list, (pos - start) as u16), Hit::PickerRow(idx)));
        let selected = pos == p.cursor && p.focus == PickerFocus::Rows;
        let slot = one_line(list, (pos - start) as u16);
        if selected {
            f.buffer_mut()
                .set_style(slot, tone(SELECT_FG).bg(SELECT_BG));
        }
        let line = Line::from(vec![
            Span::styled(if selected { "▸ " } else { "  " }, strong(CYAN)),
            Span::styled(
                if p.marked(pos) { "[x] " } else { "[ ] " },
                tone(if p.marked(pos) { MINT } else { MUTED }),
            ),
            Span::styled(
                p.hosts[idx].label(&None),
                if selected {
                    strong(CYAN)
                } else {
                    Style::default()
                },
            ),
        ]);
        f.render_widget(Paragraph::new(line), slot);
    }
    let mode = if searching {
        "SEARCH"
    } else if p.anchor.is_some() {
        "BLOCK"
    } else {
        "SELECT"
    };
    f.render_widget(
        Paragraph::new(format!(
            "{mode}  {} / {}",
            if p.visible.is_empty() {
                0
            } else {
                p.cursor + 1
            },
            p.visible.len()
        ))
        .style(tone(MUTED)),
        status,
    );
    let hints = if searching {
        "↓ / Enter results   Esc back"
    } else if p.anchor.is_some() {
        "↑↓ extend   Shift+V mark   Enter apply   Esc cancel block"
    } else if p.cursor == 0 {
        "↑ search   v mark   Shift+V block   Enter apply   Esc back"
    } else {
        "/ search   v mark   Shift+V block   Enter apply   Esc back"
    };
    f.render_widget(Paragraph::new(hints).style(strong(CYAN)), keys);
}
