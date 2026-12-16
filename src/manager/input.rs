use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use zeroize::Zeroize;

impl App {
    pub(super) fn open_input(&mut self) {
        self.notice.clear();
        let pending = self
            .rows
            .get(self.selected)
            .filter(|r| r.needs_input())
            .map(|_| self.selected)
            .or_else(|| self.rows.iter().position(Row::needs_input));
        let idx = pending.unwrap_or(self.selected);
        if !self.open_host_input(idx, InputScope::Queue)
            && self.rows.get(idx).is_some_and(|r| !r.phase.active())
        {
            self.notice = "No session is waiting for input".into();
        }
    }

    fn open_host_input(&mut self, idx: usize, scope: InputScope) -> bool {
        let Some(r) = self.rows.get(idx) else {
            return false;
        };
        let mode = if r.phase == Phase::Review {
            let ids = match scope {
                InputScope::Host => vec![r.id],
                InputScope::Queue => self
                    .rows
                    .iter()
                    .filter(|r| r.phase == Phase::Review)
                    .map(|r| r.id)
                    .collect(),
            };
            let cursor = ids.iter().position(|id| *id == r.id).unwrap_or(0);
            Mode::Trust {
                scope,
                ids,
                cursor,
                shown: 0,
            }
        } else if let Some(req) = r.pending() {
            let mut list = vec![req.clone()];
            if scope == InputScope::Queue && req.password {
                list.extend(
                    self.rows
                        .iter()
                        .flat_map(|r| &r.requests)
                        .filter(|p| p.active() && p.password && !Arc::ptr_eq(p, req))
                        .cloned(),
                );
            }
            if list.len() > 1 {
                Mode::Group {
                    targets: list,
                    cursor: 0,
                }
            } else {
                Mode::Secret {
                    targets: list,
                    rest: Default::default(),
                    value: Zeroizing::default(),
                }
            }
        } else if r.input_hint() || (scope == InputScope::Queue && r.phase == Phase::Running) {
            Mode::Input {
                target: r.id,
                value: Zeroizing::default(),
            }
        } else {
            return false;
        };
        self.mode = mode;
        self.caret = 0;
        self.notice.clear();
        true
    }

    fn close_input(&mut self) {
        self.mode = Mode::Overview;
        self.caret = 0;
    }
    pub(super) fn request(&mut self, action: Action) {
        if matches!(action, Action::All | Action::RunShown | Action::Retry(_)) {
            if self.cfg.command.trim().is_empty() {
                self.focus_field(Field::Command);
                self.notice = "Enter a command".into();
                return;
            }
            if self.lookup.pending || self.seed.is_some() {
                self.notice = "Retry after host lookup".into();
                return;
            }
            if let Some(reason) = &self.lookup.error {
                self.notice.clone_from(reason);
                self.focus_field(Field::Expression);
                return;
            }
        }
        let confirm = match action {
            Action::Quit | Action::StopAll => self.busy(),
            Action::RunShown => false,
            Action::All => self
                .rows
                .iter()
                .any(|r| r.after != After::Remove && r.phase.active()),
            Action::Retry(id) | Action::Remove(id) | Action::Stop(id) => {
                self.rows.iter().any(|r| r.id == id && r.phase.active())
            }
        };
        if confirm {
            let previous = std::mem::replace(&mut self.mode, Mode::Overview);
            self.mode = Mode::Confirm(action, Box::new(previous))
        } else {
            self.action(action);
        }
    }
    pub(super) fn paste(&mut self, mut s: String) {
        if s.len() <= 16384 && !s.chars().any(char::is_control) {
            if let Some(p) = &mut self.picker {
                if p.focus == PickerFocus::Search && p.query.len() + s.len() <= 4096 {
                    p.query.insert_str(p.caret, &s);
                    p.caret += s.len();
                    p.filter();
                }
                s.zeroize();
                return;
            }
            if matches!(self.mode, Mode::Overview) && self.editor.is_some() {
                self.change_field(|value, caret| {
                    if value.len() + s.len() <= 4096 {
                        value.insert_str(*caret, &s);
                        *caret += s.len();
                    }
                });
                s.zeroize();
                return;
            }
            let dst = match &mut self.mode {
                Mode::Input { value, target }
                    if self
                        .rows
                        .iter()
                        .any(|r| r.id == *target && r.phase == Phase::Running) =>
                {
                    Some(&mut **value)
                }
                Mode::Secret { value, targets, .. } if targets.iter().any(|r| r.active()) => {
                    Some(&mut **value)
                }
                _ => None,
            };
            if let Some(dst) = dst {
                if dst.len() + s.len() <= 4096 {
                    let pos = self.caret.min(dst.len());
                    dst.insert_str(pos, &s);
                    self.caret = pos + s.len();
                }
            }
        }
        s.zeroize();
    }
    pub(super) fn key(&mut self, k: KeyEvent) {
        if self.quitting {
            return;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        self.sync_rows();
        if ctrl && k.code == KeyCode::Char('c') {
            self.picker = None;
            if !matches!(self.mode, Mode::Confirm(Action::Quit, _)) {
                self.request(Action::Quit);
            }
            return;
        }
        if self.picker.is_some() {
            self.picker_key(k);
            return;
        }
        if k.code == KeyCode::F(3) && matches!(self.mode, Mode::Overview) {
            self.cfg.sudo_prompts = !self.cfg.sudo_prompts;
            return;
        }
        match &mut self.mode {
            Mode::Confirm(a, previous) => {
                let act = *a;
                match k.code {
                    KeyCode::Char('y') => {
                        let back = std::mem::replace(previous.as_mut(), Mode::Overview);
                        self.action(act);
                        if matches!(act, Action::StopAll) {
                            self.mode = back;
                        }
                    }
                    KeyCode::Esc | KeyCode::Enter | KeyCode::Char('n') => {
                        self.mode = std::mem::replace(previous.as_mut(), Mode::Overview)
                    }
                    _ => {}
                }
                return;
            }
            Mode::Help => {
                self.mode = Mode::Overview;
                return;
            }
            Mode::Trust {
                scope,
                ids,
                cursor,
                shown,
            } => {
                let count = *shown;
                match k.code {
                    KeyCode::Up => *cursor = cursor.saturating_sub(1),
                    KeyCode::Down => *cursor = (*cursor + 1).min(count.saturating_sub(1)),
                    KeyCode::Esc => self.close_input(),
                    KeyCode::Char('a') if *scope == InputScope::Host => {}
                    KeyCode::Char('a' | 'y' | 'n') | KeyCode::Enter => {
                        let all = k.code == KeyCode::Char('a');
                        if count == 0 || (!all && *cursor >= count) {
                            return;
                        }
                        let accept = matches!(k.code, KeyCode::Char('a' | 'y'));
                        let chosen = if all {
                            ids[..count].to_vec()
                        } else {
                            vec![ids[*cursor]]
                        };
                        for id in &chosen {
                            if let Some(r) = self
                                .rows
                                .iter_mut()
                                .find(|r| r.id == *id && r.phase == Phase::Review)
                            {
                                if let Some((_, _, pin)) = r.key.take() {
                                    if accept {
                                        r.pin = Some(pin);
                                        r.set_phase(Phase::Ready);
                                    } else {
                                        r.set_phase(Phase::Cancelled);
                                        r.detail = "Key declined".into();
                                    }
                                }
                            }
                        }
                        ids.retain(|id| !chosen.contains(id));
                        *shown -= chosen.len();
                        if ids.is_empty() {
                            self.close_input();
                        } else {
                            *cursor = (*cursor).min(ids.len() - 1);
                        }
                    }
                    _ => {}
                }
                return;
            }
            Mode::Group { targets, cursor } => {
                match k.code {
                    KeyCode::Up => *cursor = cursor.saturating_sub(1),
                    KeyCode::Down => *cursor = (*cursor + 1).min(targets.len() - 1),
                    KeyCode::Esc => self.close_input(),
                    KeyCode::Enter | KeyCode::Char('a') => {
                        let (targets, rest) = if k.code == KeyCode::Enter {
                            let mut queue: std::collections::VecDeque<_> = targets[*cursor..]
                                .iter()
                                .chain(&targets[..*cursor])
                                .filter(|r| r.active())
                                .cloned()
                                .collect();
                            (queue.pop_front().into_iter().collect(), queue)
                        } else {
                            (
                                targets.iter().filter(|r| r.active()).cloned().collect(),
                                Default::default(),
                            )
                        };
                        self.mode = Mode::Secret {
                            targets,
                            rest,
                            value: Zeroizing::default(),
                        };
                        self.caret = 0;
                    }
                    _ => {}
                }
                return;
            }
            Mode::Secret {
                targets,
                value,
                rest,
            } => {
                match k.code {
                    KeyCode::Enter | KeyCode::Esc => {
                        for r in targets.iter() {
                            r.reply((k.code == KeyCode::Enter).then_some(value.as_str()));
                        }
                        if let Some(next) = rest
                            .iter()
                            .position(|r| r.active())
                            .and_then(|i| rest.remove(i))
                        {
                            *targets = vec![next];
                            value.zeroize();
                            self.caret = 0;
                        } else {
                            self.close_input();
                        }
                    }
                    _ if targets.iter().any(|r| r.active()) => edit_text(value, &mut self.caret, k),
                    _ => value.zeroize(),
                }
                return;
            }
            Mode::Input { target, value } => {
                match k.code {
                    KeyCode::Esc => self.close_input(),
                    KeyCode::Enter => {
                        if let Some(r) = self
                            .rows
                            .iter_mut()
                            .find(|r| r.id == *target && r.phase == Phase::Running)
                        {
                            if let Err(e) = r.conn.send(value) {
                                self.notice = e.to_string();
                                return;
                            }
                            r.input_hint = false;
                        }
                        self.close_input();
                    }
                    KeyCode::Char('d') if ctrl => {
                        if let Some(r) = self.rows.iter().find(|r| r.id == *target) {
                            r.conn.eof();
                        }
                        self.close_input();
                    }
                    _ => edit_text(value, &mut self.caret, k),
                }
                return;
            }
            Mode::Overview => {}
        }
        if self.editor.is_some() {
            self.field_key(k);
            return;
        }
        let selected = self
            .rows
            .get(self.selected)
            .filter(|_| self.panel == Panel::Hosts)
            .map(|r| r.id);
        match k.code {
            KeyCode::Char('q') => self.request(Action::Quit),
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('e') => self.focus_field(Field::Expression),
            KeyCode::Char('+') | KeyCode::F(2) => self.open_picker(),
            KeyCode::Tab | KeyCode::BackTab => {
                self.panel = if self.panel == Panel::Controls {
                    Panel::Hosts
                } else {
                    Panel::Controls
                };
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l')
                if self.panel == Panel::Controls =>
            {
                self.control = self
                    .control
                    .next(matches!(k.code, KeyCode::Left | KeyCode::Char('h')))
            }
            KeyCode::Char(' ')
                if self.panel == Panel::Controls && self.control == Control::Sudo =>
            {
                self.cfg.sudo_prompts = !self.cfg.sudo_prompts
            }
            KeyCode::Enter if self.panel == Panel::Controls => self.activate(self.control),
            KeyCode::Up | KeyCode::Down | KeyCode::Char('j' | 'k')
                if self.panel == Panel::Controls =>
            {
                self.vertical_control(matches!(k.code, KeyCode::Up | KeyCode::Char('k')));
            }
            KeyCode::PageUp | KeyCode::PageDown
                if self.panel == Panel::Controls
                    && self.control == Control::Field(Field::Expression) =>
            {
                self.scroll_preview(k.code == KeyCode::PageUp, self.preview_page);
            }
            KeyCode::Up | KeyCode::Char('k')
                if self.panel == Panel::Hosts && !self.log_view && self.selected == 0 =>
            {
                self.panel = Panel::Controls
            }
            KeyCode::Char('-') | KeyCode::Delete => {
                if let Some(id) = selected {
                    self.request(Action::Remove(id));
                }
            }
            KeyCode::Char('x') => {
                if let Some(id) = selected {
                    self.request(Action::Stop(id));
                }
            }
            KeyCode::Char('r') => {
                if let Some(id) = selected {
                    self.request(Action::Retry(id));
                }
            }
            KeyCode::Char('R') => self.request(Action::All),
            KeyCode::F(5) => self.primary(),
            KeyCode::Char('i') => self.open_input(),
            KeyCode::Esc if self.log_view => {
                self.log_view = false;
                self.scroll = None;
                self.horizontal = 0;
            }
            KeyCode::Enter | KeyCode::Char('l') if !self.log_view && selected.is_some() => {
                if k.code == KeyCode::Enter && self.open_host_input(self.selected, InputScope::Host)
                {
                    return;
                }
                self.log_view = true;
                self.scroll = None;
                self.horizontal = 0;
            }
            KeyCode::Up
            | KeyCode::Char('k')
            | KeyCode::Char('j')
            | KeyCode::Down
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Home
            | KeyCode::End
                if self.panel == Panel::Hosts =>
            {
                let step = if matches!(k.code, KeyCode::PageUp | KeyCode::PageDown) {
                    self.page
                } else {
                    1
                };
                let max = if self.log_view {
                    self.rows
                        .get(self.selected)
                        .map(|r| r.log.len().saturating_sub(self.page))
                        .unwrap_or(0)
                } else {
                    self.rows.len().saturating_sub(1)
                };
                let old = if self.log_view {
                    self.scroll.unwrap_or(max)
                } else {
                    self.selected
                };
                let new = match k.code {
                    KeyCode::Home => 0,
                    KeyCode::End => max,
                    KeyCode::Up | KeyCode::Char('k') | KeyCode::PageUp => old.saturating_sub(step),
                    _ => old.saturating_add(step).min(max),
                };
                if self.log_view {
                    self.scroll = (k.code != KeyCode::End).then_some(new);
                } else {
                    self.selected = new;
                }
            }
            KeyCode::Left if self.log_view => self.horizontal = self.horizontal.saturating_sub(12),
            KeyCode::Right if self.log_view => self.horizontal = self.horizontal.saturating_add(12),
            _ => {}
        }
    }

    fn vertical_control(&mut self, up: bool) {
        let controls = self.hits.iter().filter_map(|(r, hit)| match hit {
            Hit::Control(c) => Some((r, *c)),
            _ => None,
        });
        let Some((from, _)) = controls.clone().find(|(_, c)| *c == self.control) else {
            return;
        };
        let next = controls
            .filter(|(r, _)| if up { r.y < from.y } else { r.y > from.y })
            .min_by_key(|(r, _)| (r.y.abs_diff(from.y), r.x.abs_diff(from.x)));
        if let Some((_, control)) = next {
            self.control = control;
        } else if !up {
            self.panel = Panel::Hosts;
        }
    }

    fn activate(&mut self, control: Control) {
        if self.editor.is_none() {
            self.panel = Panel::Controls;
            self.control = control;
        }
        match control {
            Control::Run => self.primary(),
            Control::Known => self.open_picker(),
            Control::Sudo => self.cfg.sudo_prompts = !self.cfg.sudo_prompts,
            Control::Field(field) => self.begin_edit(field),
        }
    }

    pub(super) fn mouse(&mut self, event: MouseEvent) {
        let point = (event.column, event.row).into();
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|(r, _)| r.contains(point))
            .map(|(_, hit)| *hit);
        let click = event.kind == MouseEventKind::Down(MouseButton::Left);
        let down = event.kind == MouseEventKind::ScrollDown;
        let scroll = down || event.kind == MouseEventKind::ScrollUp;
        if let Some(p) = &mut self.picker {
            match hit {
                Some(Hit::Search) if click => {
                    p.focus = PickerFocus::Search;
                    p.anchor = None;
                }
                Some(Hit::PickerRow(i)) if click => {
                    if let Some(pos) = p.visible.iter().position(|&id| id == i) {
                        p.cursor = pos;
                        p.focus = PickerFocus::Rows;
                        p.toggle();
                    }
                }
                _ if scroll => self.picker_key(KeyEvent::new(
                    if down { KeyCode::Down } else { KeyCode::Up },
                    KeyModifiers::NONE,
                )),
                _ => {}
            }
            return;
        }
        if !matches!(self.mode, Mode::Overview) {
            return;
        }
        match hit {
            Some(Hit::Control(Control::Field(field))) if click => {
                if self.editor.as_ref().is_none_or(|e| e.field != field) && self.commit_field() {
                    self.focus_field(field);
                }
            }
            Some(Hit::Control(c)) if click => self.activate(c),
            Some(Hit::Preview) if scroll => {
                self.scroll_preview(!down, 1);
            }
            Some(Hit::Host(id)) if click => {
                if let Some(i) = self.rows.iter().position(|r| r.id == id) {
                    if self.open_host_input(i, InputScope::Host) {
                        self.selected = i;
                        if self.editor.is_none() {
                            self.panel = Panel::Hosts;
                        }
                    } else if self.commit_field() {
                        self.selected = i;
                        self.panel = Panel::Hosts;
                    }
                }
            }
            Some(Hit::Host(_) | Hit::Hosts) if scroll && self.editor.is_none() => {
                self.panel = Panel::Hosts;
                if self.log_view {
                    self.key(KeyEvent::new(
                        if down { KeyCode::Down } else { KeyCode::Up },
                        KeyModifiers::NONE,
                    ));
                } else if down {
                    self.selected = (self.selected + 1).min(self.rows.len().saturating_sub(1));
                } else {
                    self.selected = self.selected.saturating_sub(1);
                }
            }
            _ => {}
        }
    }
}
pub(super) fn edit_text(text: &mut String, caret: &mut usize, k: KeyEvent) {
    let p = (*caret).min(text.len());
    let prev = text[..p].char_indices().last().map_or(0, |(i, _)| i);
    let next = text[p..].chars().next().map_or(p, |c| p + c.len_utf8());
    match k.code {
        KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
            text.zeroize();
            *caret = 0;
        }
        KeyCode::Home => *caret = 0,
        KeyCode::End => *caret = text.len(),
        KeyCode::Left => *caret = prev,
        KeyCode::Right => *caret = next,
        KeyCode::Backspace => {
            text.drain(prev..p);
            *caret = prev;
        }
        KeyCode::Delete => {
            text.drain(p..next);
        }
        KeyCode::Char(c)
            if !k
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && !c.is_control()
                && text.len() + c.len_utf8() <= 4096 =>
        {
            text.insert(p, c);
            *caret = p + c.len_utf8();
        }
        _ => {}
    }
}
