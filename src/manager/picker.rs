use super::*;
use crate::inventory::{match_known, read_known_hosts, KnownHosts};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PickerFocus {
    Rows,
    Search,
}

pub(super) struct Picker {
    pub hosts: Vec<Host>,
    pub visible: Vec<usize>,
    pub cursor: usize,
    pub query: String,
    pub focus: PickerFocus,
    pub caret: usize,
    pub page: usize,
    pub message: String,
    pub loading: bool,
    pub anchor: Option<usize>,
    marks: HashSet<Host>,
    edited: bool,
}

impl Picker {
    pub fn new(picks: &[Host]) -> Self {
        Self {
            hosts: Vec::new(),
            visible: Vec::new(),
            cursor: 0,
            query: String::new(),
            focus: PickerFocus::Search,
            caret: 0,
            page: 8,
            message: String::new(),
            loading: true,
            anchor: None,
            marks: picks.iter().cloned().collect(),
            edited: false,
        }
    }

    pub fn load(&mut self, result: io::Result<KnownHosts>) {
        self.loading = false;
        match result {
            Ok(list) => {
                self.message = if list.hashed > 0 {
                    format!("{} hashed entries hidden", list.hashed)
                } else {
                    String::new()
                };
                self.hosts = list.hosts;
            }
            Err(e) => {
                self.message = format!("Cannot read known_hosts · {e}");
            }
        }
        let existing: HashSet<_> = self.hosts.iter().cloned().collect();
        self.hosts.extend(self.marks.difference(&existing).cloned());
        self.hosts
            .sort_by_cached_key(|h| h.label(&None).to_lowercase());
        self.filter();
    }

    pub fn filter(&mut self) {
        let query = self.query.to_lowercase();
        self.visible = self
            .hosts
            .iter()
            .enumerate()
            .filter_map(|(i, h)| {
                let label = h.label(&None).to_lowercase();
                query
                    .split_whitespace()
                    .all(|q| label.contains(q))
                    .then_some(i)
            })
            .collect();
        self.cursor = 0;
        self.anchor = None;
    }

    fn range(&self) -> Option<std::ops::RangeInclusive<usize>> {
        self.anchor.map(|i| i.min(self.cursor)..=i.max(self.cursor))
    }

    pub fn marked(&self, pos: usize) -> bool {
        if self.range().is_some_and(|r| r.contains(&pos)) {
            return !self
                .marks
                .contains(&self.hosts[self.visible[self.anchor.unwrap()]]);
        }
        self.marks.contains(&self.hosts[self.visible[pos]])
    }

    pub fn count(&self) -> usize {
        let mut count = self.marks.len();
        if let Some(range) = self.range() {
            for i in range {
                let marked = self.marks.contains(&self.hosts[self.visible[i]]);
                if self.marked(i) && !marked {
                    count += 1;
                }
                if !self.marked(i) && marked {
                    count -= 1;
                }
            }
        }
        count
    }

    pub(super) fn toggle(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        let range = self.range().unwrap_or(self.cursor..=self.cursor);
        let add = !self
            .marks
            .contains(&self.hosts[self.visible[self.anchor.unwrap_or(self.cursor)]]);
        for i in range {
            let host = &self.hosts[self.visible[i]];
            if add {
                self.marks.insert(host.clone());
            } else {
                self.marks.remove(host);
            }
        }
        self.edited = true;
        self.anchor = None;
    }

    fn selection(&mut self) -> Vec<Host> {
        if self.anchor.is_some() || (!self.edited && self.marks.is_empty()) {
            self.toggle();
        }
        self.hosts
            .iter()
            .filter(|h| self.marks.contains(*h))
            .cloned()
            .collect()
    }
}

impl App {
    pub fn open_picker(&mut self) {
        self.auto = false;
        self.picker = Some(Picker::new(&self.cfg.targets.picked));
        self.load_catalog();
    }
    pub fn load_catalog(&mut self) {
        self.catalog_id += 1;
        let id = self.catalog_id;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Msg::Catalog(id, read_known_hosts()));
        });
    }
    pub fn catalog(&mut self, result: io::Result<KnownHosts>) {
        if let Some(patterns) = self.seed.take() {
            match result
                .as_ref()
                .map_err(|e| e.to_string())
                .and_then(|list| match_known(&list.hosts, &patterns).map_err(|e| e.to_string()))
            {
                Ok(hosts) if !hosts.is_empty() => {
                    self.cfg.targets.picked = hosts;
                    if let Some(p) = &mut self.picker {
                        p.marks = self.cfg.targets.picked.iter().cloned().collect();
                    }
                    self.lookup.refresh(false);
                }
                Ok(_) => {
                    self.auto = false;
                    self.notice = match &result {
                        Ok(list) if list.hashed > 0 => {
                            format!("No matching names · {} hashed entries hidden", list.hashed)
                        }
                        _ => "No matching names in known_hosts".into(),
                    };
                }
                Err(e) => {
                    self.auto = false;
                    self.notice = format!("Known hosts · {e}");
                }
            }
        }
        if let Some(p) = &mut self.picker {
            p.load(result);
        }
    }

    pub(super) fn picker_key(&mut self, key: KeyEvent) {
        let Some(p) = self.picker.as_mut() else {
            return;
        };
        if p.focus == PickerFocus::Search {
            match key.code {
                KeyCode::Esc if p.query.is_empty() => self.picker = None,
                KeyCode::Esc => p.focus = PickerFocus::Rows,
                KeyCode::Down | KeyCode::Enter | KeyCode::Tab | KeyCode::BackTab => {
                    if !p.visible.is_empty() {
                        p.cursor = 0;
                        p.focus = PickerFocus::Rows;
                    }
                }
                _ => {
                    let before = p.query.clone();
                    super::input::edit_text(&mut p.query, &mut p.caret, key);
                    if p.query != before {
                        p.filter();
                    }
                }
            }
            return;
        }
        let last = p.visible.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc if p.anchor.is_some() => p.anchor = None,
            KeyCode::Esc | KeyCode::Char('q') => self.picker = None,
            KeyCode::Char('/') => {
                p.focus = PickerFocus::Search;
                p.anchor = None;
                p.caret = p.query.len();
            }
            KeyCode::Tab | KeyCode::BackTab => {
                p.anchor = None;
                p.focus = PickerFocus::Search;
            }
            KeyCode::Up if p.cursor == 0 && p.anchor.is_none() => p.focus = PickerFocus::Search,
            KeyCode::Up | KeyCode::Char('k') => p.cursor = p.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => p.cursor = (p.cursor + 1).min(last),
            KeyCode::PageUp => p.cursor = p.cursor.saturating_sub(p.page),
            KeyCode::PageDown => p.cursor = (p.cursor + p.page).min(last),
            KeyCode::Home | KeyCode::Char('g') => p.cursor = 0,
            KeyCode::End | KeyCode::Char('G') => p.cursor = last,
            KeyCode::Char('v' | 'V')
                if key.modifiers == KeyModifiers::SHIFT
                    || (key.code == KeyCode::Char('V') && key.modifiers.is_empty()) =>
            {
                if p.anchor.is_some() {
                    p.toggle();
                } else if !p.visible.is_empty() {
                    p.anchor = Some(p.cursor);
                }
            }
            KeyCode::Char('v' | ' ') if key.modifiers.is_empty() => {
                p.toggle();
                p.cursor = (p.cursor + 1).min(last);
            }
            KeyCode::Enter if !p.loading => {
                let picks = p.selection();
                self.picker = None;
                if self.cfg.targets.picked != picks {
                    self.cfg.targets.picked = picks;
                    self.auto = false;
                    self.lookup.refresh(false);
                }
            }
            _ => {}
        }
    }
}
