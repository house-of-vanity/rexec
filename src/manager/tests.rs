use super::*;
use clap::Parser;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{backend::TestBackend, Terminal};

fn app() -> App {
    let args = Args::parse_from(["rexec", "-i", "-c", "first"]);
    let mut app = App::new(&args, mpsc::sync_channel(16).0);
    for name in ["one", "two"] {
        let host = Host {
            name: name.into(),
            ..Host::default()
        };
        let id = app.next_id();
        app.rows.push(Row::new(host, id));
    }
    app.action(Action::All);
    app
}

#[test]
fn bulk_trust_covers_only_the_last_displayed_queue() {
    let mut app = app();
    let key = |id| {
        Msg::Checked(
            id,
            Ok(Trust::Review {
                changed: false,
                description: "Test fingerprint".into(),
                pin: "test".into(),
            }),
        )
    };
    app.apply(key(app.rows[0].id)).unwrap();
    app.open_input();
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| view::draw(frame, &mut app).unwrap())
        .unwrap();
    app.apply(key(app.rows[1].id)).unwrap();
    app.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    assert!(app.rows[0].phase == Phase::Ready);
    assert!(app.rows[1].phase == Phase::Review);
    assert!(app.rows[1].pin.is_none());
}

#[test]
fn rerun_ignores_late_events_and_keeps_other_hosts_running_their_command() {
    let mut app = app();
    let old = app.rows[0].id;
    app.apply(Msg::Finished(old, Ok(0))).unwrap();
    render(&mut app, 90, 28);
    click_control(&mut app, Control::Field(Field::Command));
    press(&mut app, KeyCode::Enter);
    app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    app.paste("second".into());
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Char('r'));
    app.apply(Msg::Update(
        old,
        Event::Line {
            stderr: false,
            text: "late".into(),
            partial: false,
        },
    ))
    .unwrap();
    app.apply(Msg::Finished(old, Ok(2))).unwrap();
    assert!(app.rows[0].phase == Phase::Queued);
    assert_eq!(app.rows[0].log.len(), 0);
    assert_eq!(app.rows[0].command, "second");
    assert_eq!(app.rows[1].command, "first");
}

#[test]
fn an_invalid_host_expression_cannot_rerun_the_previous_inventory() {
    let mut app = app();
    for i in 0..app.rows.len() {
        app.apply(Msg::Finished(app.rows[i].id, Ok(0))).unwrap();
    }
    app.apply(Msg::Discovery(
        app.lookup.version(),
        Err("Invalid range".into()),
    ))
    .unwrap();
    app.request(Action::All);
    assert!(app.rows.iter().all(|r| r.phase == Phase::Ok));
    assert!(app.notice.contains("Invalid range"));
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| view::draw(frame, app).unwrap())
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .chunks(usize::from(width))
        .map(|line| line.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn press(app: &mut App, code: KeyCode) {
    app.key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn click_host(app: &mut App, id: u64) {
    let (card, _) = app
        .hits
        .iter()
        .find(|(_, hit)| matches!(hit, Hit::Host(host) if *host == id))
        .unwrap();
    app.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: card.right() - 2,
        row: card.y + 1,
        modifiers: KeyModifiers::NONE,
    });
}

fn control_area(app: &App, control: Control) -> Rect {
    app.hits
        .iter()
        .find_map(|(area, hit)| match hit {
            Hit::Control(c) if *c == control => Some(*area),
            _ => None,
        })
        .unwrap()
}

fn click_control(app: &mut App, control: Control) {
    let area = control_area(app, control);
    app.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: area.x,
        row: area.y,
        modifiers: KeyModifiers::NONE,
    });
}

#[test]
fn a_waiting_card_opens_its_own_input_with_click_or_enter() {
    let mut app = app();
    let (one, two) = (app.rows[0].id, app.rows[1].id);
    for row in &mut app.rows {
        row.set_phase(Phase::Running);
        row.input_hint = true;
    }
    app.panel = Panel::Controls;
    render(&mut app, 90, 28);
    click_host(&mut app, two);
    assert!(matches!(app.mode, Mode::Input { target, .. } if target == two));
    assert!(app.panel == Panel::Hosts && app.selected == 1);
    press(&mut app, KeyCode::Esc);
    assert!(render(&mut app, 90, 28).contains("Enter/click answer"));
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.mode, Mode::Input { target, .. } if target == two));
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('l'));
    assert!(app.log_view);
    press(&mut app, KeyCode::Esc);
    render(&mut app, 90, 28);
    app.apply(Msg::Finished(two, Ok(0))).unwrap();
    click_host(&mut app, two);
    assert!(matches!(app.mode, Mode::Overview) && !app.log_view);
    press(&mut app, KeyCode::Enter);
    assert!(app.log_view);
    press(&mut app, KeyCode::Char('i'));
    assert!(matches!(app.mode, Mode::Input { target, .. } if target == one));
}

#[test]
fn a_host_key_opened_from_a_card_only_reviews_that_host() {
    let mut app = app();
    let (one, two) = (app.rows[0].id, app.rows[1].id);
    let review = |id| {
        Msg::Checked(
            id,
            Ok(Trust::Review {
                changed: true,
                description: format!("Fingerprint {id}"),
                pin: id.to_string(),
            }),
        )
    };
    app.apply(review(two)).unwrap();
    render(&mut app, 90, 28);
    click_host(&mut app, two);
    app.apply(review(one)).unwrap();
    let dialog = render(&mut app, 90, 28);
    assert!(dialog.contains(&format!("Fingerprint {two}")) && !dialog.contains("trust listed"));
    press(&mut app, KeyCode::Char('a'));
    assert!(app.rows.iter().all(|r| r.pin.is_none()));
    press(&mut app, KeyCode::Char('y'));
    assert!(matches!(app.mode, Mode::Overview));
    assert!(app.rows[0].phase == Phase::Review && app.rows[1].phase == Phase::Ready);
}

#[test]
fn answering_a_card_preserves_the_inline_draft_and_caret() {
    let mut app = app();
    app.rows[1].set_phase(Phase::Running);
    app.rows[1].input_hint = true;
    let two = app.rows[1].id;
    render(&mut app, 100, 34);
    click_control(&mut app, Control::Field(Field::Command));
    press(&mut app, KeyCode::Enter);
    app.paste(" draft".into());
    press(&mut app, KeyCode::Left);
    let caret = app.editor.as_ref().unwrap().caret;
    render(&mut app, 100, 34);
    click_host(&mut app, two);
    assert!(matches!(app.mode, Mode::Input { target, .. } if target == two));
    app.paste("reply".into());
    press(&mut app, KeyCode::Esc);
    assert!(matches!(app.mode, Mode::Overview));
    assert!(app.panel == Panel::Controls && app.control == Control::Field(Field::Command));
    let edit = app.editor.as_ref().unwrap();
    assert_eq!(edit.value, "first draft");
    assert_eq!(edit.caret, caret);
    assert_eq!(app.cfg.command, "first");
}

fn host(name: &str) -> Host {
    Host {
        name: name.into(),
        ..Host::default()
    }
}

#[test]
fn the_run_button_follows_workers_and_cannot_restart_a_finished_stop() {
    let mut app = app();
    let first = app.rows[0].id;
    let second = app.rows[1].id;
    assert!(render(&mut app, 100, 25).contains("Stop 2 tasks"));
    app.apply(Msg::Finished(first, Ok(0))).unwrap();
    assert!(render(&mut app, 100, 25).contains("Stop 1 task"));
    app.apply(Msg::Finished(second, Ok(0))).unwrap();
    app.primary();
    assert!(!app.busy());
    assert!(render(&mut app, 100, 25).contains("Run 2 tasks"));
    app.primary();
    assert_eq!(app.active_count(), 2);
}

#[test]
fn the_sudo_checkbox_is_snapshotted_when_a_host_is_queued() {
    let mut app = app();
    press(&mut app, KeyCode::F(3));
    assert!(!app.cfg.sudo_prompts);
    assert!(app.rows.iter().all(|r| r.sudo_prompts));
    let first = app.rows[0].id;
    app.apply(Msg::Finished(first, Ok(0))).unwrap();
    app.action(Action::Retry(first));
    assert!(!app.rows[0].sudo_prompts);
    assert!(app.rows[1].sudo_prompts);
}

#[test]
fn preview_publishes_resolved_sources_together_and_ignores_stale_results() {
    let args = Args::parse_from(["rexec", "-i", "-c", "true"]);
    let (tx, rx) = mpsc::sync_channel(32);
    let mut app = App::new(&args, tx);
    app.cfg.targets.picked = vec![host("127.0.0.2"), host("127.0.0.3")];
    press(&mut app, KeyCode::Enter);
    app.paste("127.0.0.{1,2} 0.0.0.0".into());
    app.lookup.refresh(false);
    let generation = app.lookup.version();
    app.dispatch_lookup();
    app.apply(rx.recv_timeout(Duration::from_secs(3)).unwrap())
        .unwrap();
    assert!(!app.lookup.pending && rx.try_recv().is_err());
    assert_eq!(app.rows.len(), 3);
    assert_eq!(app.rows[1].origin, "expr + known");
    assert_eq!(app.rows[2].origin, "known hosts");
    let screen = render(&mut app, 100, 36);
    assert!(screen.contains("× 0.0.0.0") && screen.contains("✓ 127.0.0.2"));
    assert!(screen.contains("expr + known"));
    assert!(!screen
        .split("Live output")
        .nth(1)
        .unwrap()
        .contains("0.0.0.0"));
    press(&mut app, KeyCode::Esc);
    app.apply(Msg::Discovery(generation, Err("Stale".into())))
        .unwrap();
    assert!(app.lookup.pending && app.lookup.error.is_none());
    assert_eq!(app.rows.len(), 3);
    app.dispatch_lookup();
    app.apply(rx.recv_timeout(Duration::from_secs(3)).unwrap())
        .unwrap();
    assert!(app.cfg.targets.expression.is_empty() && !app.busy());
    assert_eq!(
        app.rows.iter().map(|r| &r.host).collect::<Vec<_>>(),
        app.cfg.targets.picked.iter().collect::<Vec<_>>()
    );
    press(&mut app, KeyCode::Enter);
    app.paste("127.0.0.1 0.0.0.0".into());
    press(&mut app, KeyCode::Tab);
    app.lookup.refresh(false);
    app.dispatch_lookup();
    app.apply(rx.recv_timeout(Duration::from_secs(3)).unwrap())
        .unwrap();
    let overview = render(&mut app, 100, 36);
    assert!(!overview.contains("× 0.0.0.0"));
    assert!(overview.contains("2 generated · 2 picked"));
    press(&mut app, KeyCode::Char('e'));
    assert!(render(&mut app, 100, 36).contains("× 0.0.0.0"));
}

#[test]
fn the_inline_preview_pages_through_all_names_and_stops_at_the_end() {
    let args = Args::parse_from(["rexec", "-i", "-c", "uptime"]);
    let mut app = App::new(&args, mpsc::sync_channel(16).0);
    let entries = (1..=15)
        .map(|i| {
            let mut endpoint = host(&format!("host-{i:02}"));
            if i % 2 == 0 {
                endpoint.ip = Some(std::net::Ipv4Addr::LOCALHOST.into());
            }
            targets::Candidate {
                host: endpoint,
                expression: true,
                picked: false,
                listed: true,
            }
        })
        .collect();
    app.discovery(Ok(entries));
    let mut seen = HashSet::new();
    loop {
        let screen = render(&mut app, 54, 22);
        let line = screen
            .lines()
            .find(|line| line.contains("✓ ") || line.contains("× "))
            .unwrap();
        for i in 1..=15 {
            if line.contains(&format!("host-{i:02}")) {
                seen.insert(i);
            }
        }
        let start = app.preview_top;
        press(&mut app, KeyCode::PageDown);
        if app.preview_top == start {
            break;
        }
        assert!(app.preview_top > start);
    }
    assert_eq!(seen.len(), 15);
    let end = app.preview_top;
    press(&mut app, KeyCode::PageUp);
    assert!(app.preview_top < end);
    assert_eq!(app.target_count(), 7);
}

#[test]
fn picker_starts_in_search_and_arrows_restore_the_query_and_caret() {
    let mut app = app();
    app.picker = Some(Picker::new(&[]));
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| view::draw(f, &mut app).unwrap()).unwrap();
    assert!(term.backend().cursor_visible());
    press(&mut app, KeyCode::Char('d'));
    app.paste("b".into());
    press(&mut app, KeyCode::Down);
    assert!(app.picker.as_ref().unwrap().focus == PickerFocus::Search);
    app.catalog(Ok(crate::inventory::KnownHosts {
        hosts: ["web", "db-a", "db-b"].into_iter().map(host).collect(),
        hashed: 0,
    }));
    press(&mut app, KeyCode::Left);
    press(&mut app, KeyCode::Down);
    let picker = app.picker.as_ref().unwrap();
    assert!(picker.focus == PickerFocus::Rows);
    assert_eq!(picker.hosts[picker.visible[picker.cursor]].name, "db-a");
    term.draw(|f| view::draw(f, &mut app).unwrap()).unwrap();
    assert!(!term.backend().cursor_visible());
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Up);
    let picker = app.picker.as_ref().unwrap();
    assert!(picker.focus == PickerFocus::Rows && picker.cursor == 0);
    press(&mut app, KeyCode::Up);
    term.draw(|f| view::draw(f, &mut app).unwrap()).unwrap();
    assert!(term.backend().cursor_visible());
    press(&mut app, KeyCode::Char('V'));
    press(&mut app, KeyCode::Down);
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.query, "dVb");
    assert!(picker.focus == PickerFocus::Search && picker.visible.is_empty());
}

#[test]
fn visual_blocks_use_filtered_rows_and_keep_marks_across_searches() {
    let mut app = app();
    let mut picker = Picker::new(&[]);
    picker.load(Ok(crate::inventory::KnownHosts {
        hosts: ["db-a", "web-a", "db-b", "db-c"]
            .into_iter()
            .map(host)
            .collect(),
        hashed: 4,
    }));
    app.picker = Some(picker);
    app.paste("db".into());
    press(&mut app, KeyCode::Down);
    app.key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL));
    let picker = app.picker.as_ref().unwrap();
    assert!(picker.anchor.is_none());
    assert_eq!((picker.cursor, picker.count()), (0, 0));
    app.key(KeyEvent::new(KeyCode::Char('V'), KeyModifiers::SHIFT));
    assert_eq!(app.picker.as_ref().unwrap().anchor, Some(0));
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('V'));
    press(&mut app, KeyCode::Down);
    app.key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::SHIFT));
    assert!(app.picker.as_ref().unwrap().anchor.is_none());
    press(&mut app, KeyCode::Char('/'));
    app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    app.paste("web".into());
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char('v'));
    assert_eq!(app.picker.as_ref().unwrap().count(), 3);
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.cfg.targets.picked, ["db-a", "db-b", "web-a"].map(host));
}

#[test]
fn enter_on_an_idle_host_opens_its_log_and_the_table_shows_five_lines() {
    let mut app = app();
    for row in &mut app.rows {
        row.phase = Phase::Idle;
    }
    for i in 1..=8 {
        app.rows[0]
            .log
            .push(false, format!("output-{i}"), false)
            .unwrap();
    }
    let table = render(&mut app, 92, 26);
    for i in 4..=8 {
        assert!(table
            .lines()
            .any(|l| l.starts_with('│') && l.contains(&format!("│ output-{i}"))));
    }
    assert!(!table.contains("output-3"));
    press(&mut app, KeyCode::Enter);
    assert!(app.log_view && !app.busy());
    assert!(render(&mut app, 92, 26).contains("output-1"));
}

#[test]
fn command_is_edited_in_place_and_enter_applies_it() {
    let args = Args::parse_from(["rexec", "-i", "-e", "localhost", "-c", "echo"]);
    let mut app = App::new(&args, mpsc::sync_channel(16).0);
    let mut term = Terminal::new(TestBackend::new(100, 28)).unwrap();
    term.draw(|f| view::draw(f, &mut app).unwrap()).unwrap();
    let command = Control::Field(Field::Command);
    let area = control_area(&app, command);
    assert!(app.control == Control::Run);
    press(&mut app, KeyCode::Char('e'));
    assert!(app.control == Control::Field(Field::Expression));
    press(&mut app, KeyCode::Down);
    assert!(app.control == command);
    app.paste("ignored".into());
    press(&mut app, KeyCode::Char('x'));
    assert!(app.editor.is_none());
    assert!(!term.backend().cursor_visible());

    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Left);
    app.paste("X".into());
    term.draw(|f| view::draw(f, &mut app).unwrap()).unwrap();
    assert!(term.backend().cursor_visible());
    term.backend_mut()
        .assert_cursor_position((area.x + 10 + 4, area.y));
    assert_eq!(app.editor.as_ref().unwrap().value, "echXo");
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.cfg.command, "echo");
    press(&mut app, KeyCode::Enter);
    app.paste(" ok".into());
    press(&mut app, KeyCode::Enter);
    term.draw(|f| view::draw(f, &mut app).unwrap()).unwrap();
    assert_eq!(app.cfg.command, "echo ok");
    assert_eq!(control_area(&app, command), area);
    assert!(!term.backend().cursor_visible());

    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Right);
    assert!(app.control == Control::Field(Field::User));
    press(&mut app, KeyCode::Enter);
    app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    app.paste("operator".into());
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.cfg.user, "operator");
    assert!(app.control == Control::Field(Field::Parallel) && app.editor.is_none());
}

#[test]
fn header_fields_and_switches_share_one_panel_at_each_size() {
    for (width, height) in [(100, 28), (80, 24), (54, 20), (40, 16), (26, 8)] {
        let args = Args::parse_from(["rexec", "-i"]);
        let mut app = App::new(&args, mpsc::sync_channel(16).0);
        let before = render(&mut app, width, height);
        let table = |app: &App| {
            app.hits
                .iter()
                .find(|(_, h)| matches!(h, Hit::Hosts))
                .unwrap()
                .0
        };
        let original = table(&app);
        assert!(app.control == Control::Field(Field::Expression));
        for label in ["Command", "Expression", "User", "Parallel", "[x] Sudo"] {
            assert!(before.contains(label), "{width}x{height}: {label}");
        }
        for control in [
            Control::Run,
            Control::Known,
            Control::Sudo,
            Control::Field(Field::Expression),
            Control::Field(Field::User),
            Control::Field(Field::Command),
            Control::Field(Field::Parallel),
        ] {
            let area = control_area(&app, control);
            assert!(!area.is_empty() && area.bottom() <= original.y);
        }
        click_control(&mut app, Control::Field(Field::Command));
        assert!(app.editor.is_none());
        press(&mut app, KeyCode::Enter);
        app.paste("uptime".into());
        click_control(&mut app, Control::Sudo);
        let editing = render(&mut app, width, height);
        assert!(editing.contains("Command uptime") && editing.contains("[ ] Sudo"));
        assert_eq!(table(&app), original);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.cfg.command, "uptime");
        assert!(app.editor.is_none());
    }
}

#[test]
fn an_invalid_limit_keeps_focus_but_does_not_block_stopping_tasks() {
    let mut app = app();
    render(&mut app, 92, 26);
    click_control(&mut app, Control::Field(Field::Parallel));
    press(&mut app, KeyCode::Enter);
    app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    app.paste("0".into());
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.cfg.parallel, 100);
    assert!(app.notice.contains("positive"));
    click_control(&mut app, Control::Field(Field::Command));
    assert_eq!(app.editor.as_ref().unwrap().field, Field::Parallel);
    click_control(&mut app, Control::Run);
    assert!(matches!(app.mode, Mode::Confirm(Action::StopAll, _)));
    press(&mut app, KeyCode::Char('y'));
    assert!(!app.busy());
    assert_eq!(app.editor.as_ref().unwrap().value, "0");
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Enter);
    app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    app.paste("4".into());
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.cfg.parallel, 4);
}

#[test]
fn typing_keeps_the_published_table_and_preserves_surviving_rows() {
    let args = Args::parse_from(["rexec", "-i", "-c", "uptime"]);
    let (tx, rx) = mpsc::sync_channel(16);
    let mut app = App::new(&args, tx);
    let publish = |app: &mut App| {
        app.lookup.refresh(false);
        app.dispatch_lookup();
        app.apply(rx.recv_timeout(Duration::from_secs(3)).unwrap())
            .unwrap();
        assert!(!app.lookup.pending);
    };
    let table = |app: &mut App| {
        let screen = render(app, 96, 33);
        let start = screen.find('┌').unwrap();
        let end = screen[start..].find('┘').unwrap() + start;
        screen[start..end].to_owned()
    };
    press(&mut app, KeyCode::Enter);
    app.paste("127.0.0.{1,2}".into());
    publish(&mut app);
    app.selected = 1;
    let id = app.rows[1].id;
    app.rows[1]
        .log
        .push(false, "last output".into(), false)
        .unwrap();
    let before = table(&mut app);
    let old = app.lookup.version();
    app.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    app.paste("127.0.0.[2:".into());
    app.apply(Msg::Discovery(old, Ok(Vec::new()))).unwrap();
    assert_eq!(table(&mut app), before);
    publish(&mut app);
    assert!(app.lookup.error.is_some());
    assert_eq!(table(&mut app), before);
    app.paste("3]".into());
    assert_eq!(table(&mut app), before);
    publish(&mut app);
    assert_eq!(
        app.rows
            .iter()
            .map(|r| r.host.name.as_str())
            .collect::<Vec<_>>(),
        ["127.0.0.2", "127.0.0.3"]
    );
    assert_eq!(app.rows[app.selected].id, id);
    assert_eq!(app.rows[app.selected].log.len(), 1);
    assert!(app.lookup.error.is_none());
}

#[test]
fn selection_highlights_the_whole_row_and_borders_join() {
    let mut app = app();
    let mut term = Terminal::new(TestBackend::new(92, 26)).unwrap();
    term.draw(|f| view::draw(f, &mut app).unwrap()).unwrap();
    let starts: Vec<_> = app
        .hits
        .iter()
        .filter_map(|(area, hit)| matches!(hit, Hit::Host(_)).then_some(area.y))
        .collect();
    let (first, second) = (starts[0], starts[1]);
    let buf = term.backend().buffer();
    assert_eq!(buf[(0, first - 3)].symbol(), "┌");
    assert_eq!(buf[(24, first - 3)].symbol(), "┬");
    assert_eq!(buf[(24, second - 1)].symbol(), "┼");
    let bottom = app
        .hits
        .iter()
        .find(|(_, hit)| matches!(hit, Hit::Hosts))
        .unwrap()
        .0
        .bottom()
        - 1;
    assert_eq!(buf[(24, bottom)].symbol(), "┴");
    assert_eq!(buf[(91, bottom)].symbol(), "┘");
    let highlight = buf[(85, first + 3)].bg;
    assert_eq!(buf[(2, first)].bg, highlight);
    assert_ne!(buf[(85, second + 3)].bg, highlight);
    press(&mut app, KeyCode::Down);
    term.draw(|f| view::draw(f, &mut app).unwrap()).unwrap();
    let buf = term.backend().buffer();
    assert_ne!(buf[(85, first + 3)].bg, highlight);
    assert_eq!(buf[(85, second + 3)].bg, highlight);
}

#[test]
fn host_time_starts_at_queue_freezes_on_exit_and_resets_on_retry() {
    let mut app = app();
    let id = app.rows[0].id;
    let now = Instant::now();
    app.rows[0].queued_at = Some(now - Duration::from_secs(67));
    assert!(render(&mut app, 92, 26).contains("01:07"));
    app.apply(Msg::Finished(id, Ok(1))).unwrap();
    let frozen = app.rows[0].elapsed(now).unwrap();
    assert_eq!(
        app.rows[0].elapsed(now + Duration::from_secs(200)),
        Some(frozen)
    );
    app.action(Action::Retry(id));
    let retry = app.rows[0].id;
    assert!(app.rows[0].elapsed(now).unwrap() < frozen);
    app.action(Action::Stop(retry));
    let stopped = app.rows[0].elapsed(now);
    assert_eq!(app.rows[0].elapsed(now + Duration::from_secs(200)), stopped);
    assert!(Row::new(host("idle"), 0).elapsed(now).is_none());
}
