use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::borrow::Cow;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Field {
    Expression,
    Command,
    User,
    Parallel,
}

impl Field {
    pub fn value(self, cfg: &Config) -> Cow<'_, str> {
        match self {
            Self::Expression => (&cfg.targets.expression).into(),
            Self::Command => (&cfg.command).into(),
            Self::User => (&cfg.user).into(),
            Self::Parallel => cfg.parallel.to_string().into(),
        }
    }
}

pub(super) struct FieldEdit {
    pub field: Field,
    pub value: String,
    pub caret: usize,
}

impl FieldEdit {
    pub fn expression(&self) -> Option<&str> {
        (self.field == Field::Expression).then_some(self.value.as_str())
    }
}

impl App {
    pub(super) fn focus_field(&mut self, field: Field) {
        self.panel = Panel::Controls;
        self.control = Control::Field(field);
    }

    pub(super) fn begin_edit(&mut self, field: Field) {
        self.auto = false;
        self.focus_field(field);
        let value = field.value(&self.cfg).into_owned();
        self.editor = Some(FieldEdit {
            field,
            caret: value.len(),
            value,
        });
        self.notice.clear();
    }

    pub(super) fn expression_draft(&self) -> Option<&str> {
        self.editor.as_ref().and_then(FieldEdit::expression)
    }

    pub(super) fn commit_field(&mut self) -> bool {
        let Some(edit) = &self.editor else {
            return true;
        };
        match edit.field {
            Field::Expression => {
                if self.cfg.targets.expression != edit.value {
                    self.cfg.targets.expression.clone_from(&edit.value);
                    self.cfg.targets.excluded.clear();
                }
                self.inventory_dirty = true;
            }
            Field::Command => self.cfg.command.clone_from(&edit.value),
            Field::User if edit.value.trim().is_empty() => {
                self.notice = "Enter an SSH user".into();
                return false;
            }
            Field::User => self.cfg.user = edit.value.trim().into(),
            Field::Parallel => {
                let Ok(limit) = edit.value.trim().parse::<std::num::NonZeroUsize>() else {
                    self.notice = "Parallel must be a positive number".into();
                    return false;
                };
                self.cfg.parallel = limit.get();
            }
        }
        self.editor = None;
        self.notice.clear();
        true
    }

    fn cancel_field(&mut self) {
        if let Some(edit) = self.editor.take() {
            if edit.field == Field::Expression {
                if self.cfg.targets.expression != edit.value {
                    self.lookup.refresh(false);
                }
                self.inventory_dirty = true;
            }
        }
        self.notice.clear();
    }

    pub(super) fn change_field(&mut self, change: impl FnOnce(&mut String, &mut usize)) {
        let Some(edit) = &mut self.editor else { return };
        let old_len = edit.value.len();
        change(&mut edit.value, &mut edit.caret);
        if edit.value.len() != old_len {
            self.notice.clear();
            if edit.field == Field::Expression {
                self.lookup.refresh(true);
            }
        }
    }

    pub(super) fn scroll_preview(&mut self, back: bool, step: usize) {
        if back {
            self.preview_top = self.preview_top.saturating_sub(step);
        } else {
            let count = self.lookup.entries.partition_point(|c| c.expression);
            if self.preview_top.saturating_add(self.preview_page) < count {
                self.preview_top = self.preview_top.saturating_add(step);
            }
        }
    }

    pub(super) fn field_key(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::F(5) => self.primary(),
            KeyCode::F(2) => self.open_picker(),
            KeyCode::Esc => self.cancel_field(),
            KeyCode::Enter => {
                self.commit_field();
            }
            KeyCode::Char('s') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.commit_field();
            }
            KeyCode::Tab | KeyCode::BackTab => {
                if self.commit_field() {
                    self.control = self.control.next(k.code == KeyCode::BackTab);
                }
            }
            KeyCode::PageUp | KeyCode::PageDown if self.expression_draft().is_some() => {
                self.scroll_preview(k.code == KeyCode::PageUp, self.preview_page);
            }
            _ => self.change_field(|value, caret| input::edit_text(value, caret, k)),
        }
    }
}
