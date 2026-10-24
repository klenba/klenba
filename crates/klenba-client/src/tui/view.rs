//! Drawing the state. Nothing here decides anything.

use klenba_core::metadata::EntryKind;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use super::model::{Focus, Panel, State, Tab};
use crate::history::show::lines;

const DIM: Style = Style::new().add_modifier(Modifier::DIM);
const SELECTED: Style = Style::new().add_modifier(Modifier::REVERSED);

pub fn draw(frame: &mut Frame, state: &State) {
    let [head, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    frame.render_widget(header(state), head);
    match state.tab {
        Tab::History => history(frame, state, body),
        Tab::Status => status(frame, state, body),
    }
    frame.render_widget(footer(state), foot);
    if let Some(panel) = &state.panel {
        overlay(frame, panel, frame.area());
    }
}

fn header(state: &State) -> Paragraph<'static> {
    let tab = |label: &'static str, this: Tab| {
        if state.tab == this {
            Span::styled(label, SELECTED)
        } else {
            Span::raw(label)
        }
    };
    let here = if state.folder.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", state.folder.join("/"))
    };
    Paragraph::new(Line::from(vec![
        Span::styled(" klenba ", Style::new().add_modifier(Modifier::BOLD)),
        tab(" 1 History ", Tab::History),
        Span::raw(" "),
        tab(" 2 Status ", Tab::Status),
        Span::styled(format!("  {here}"), DIM),
    ]))
}

fn footer(state: &State) -> Paragraph<'static> {
    let text = match (&state.message, state.tab, state.focus) {
        (Some(message), _, _) => message.clone(),
        (None, Tab::Status, _) => " r refresh   1 history   q quit".into(),
        (None, Tab::History, Focus::Items) => {
            " up/down choose   enter open   left back   tab versions   r refresh   2 status   q quit"
                .into()
        }
        (None, Tab::History, Focus::Detail) => {
            " up/down choose   enter restore this   left back   q quit".into()
        }
    };
    Paragraph::new(text).style(DIM)
}

fn history(frame: &mut Frame, state: &State, area: Rect) {
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)]).areas(area);
    let items: Vec<ListItem> = state
        .items
        .iter()
        .map(|item| {
            let slash = if item.kind == EntryKind::Dir { "/" } else { "" };
            let mark = if item.deleted { "  (deleted)" } else { "" };
            let line = Line::from(format!("{}{slash}{mark}", item.name));
            ListItem::new(if item.deleted { line.style(DIM) } else { line })
        })
        .collect();
    let focused = state.focus == Focus::Items;
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(" Folder "))
        .highlight_style(if focused { SELECTED } else { Style::new() })
        .highlight_symbol("> ");
    let mut at =
        ListState::default().with_selected((!state.items.is_empty()).then_some(state.selected));
    frame.render_stateful_widget(list, left, &mut at);

    let (title, rows) = match (state.path(), &state.detail) {
        (Some(path), Some(detail)) => {
            let mut all = lines(detail, &path);
            let title = all.remove(0);
            (title, all)
        }
        _ => (String::new(), Vec::new()),
    };
    let rows: Vec<ListItem> = rows.into_iter().map(ListItem::new).collect();
    let focused = state.focus == Focus::Detail;
    let list = List::new(rows)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" {title} ")),
        )
        .highlight_style(if focused { SELECTED } else { Style::new() });
    let mut at = ListState::default().with_selected(focused.then_some(state.row));
    frame.render_stateful_widget(list, right, &mut at);
}

fn status(frame: &mut Frame, state: &State, area: Rect) {
    let mut text: Vec<Line> = Vec::new();
    if let Some(error) = &state.status.error {
        text.push(Line::styled(
            format!("Could not reach the server: {error}"),
            DIM,
        ));
        if state.status.old {
            text.push(Line::styled(
                "What follows is from before, and may be old.",
                DIM,
            ));
        }
        text.push(Line::raw(""));
    }
    text.extend(state.status.lines.iter().cloned().map(Line::raw));
    frame.render_widget(
        Paragraph::new(text)
            .block(Block::default().borders(Borders::ALL).title(" Status "))
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn overlay(frame: &mut Frame, panel: &Panel, screen: Rect) {
    let (title, mut text, footer): (&str, Vec<Line>, &str) = match panel {
        Panel::Confirm { lines } => (
            " Restore ",
            lines.iter().cloned().map(Line::raw).collect(),
            "y to go ahead, n to leave everything as it is",
        ),
        Panel::Input { lines, label, text } => (
            " Klenba asks ",
            lines
                .iter()
                .cloned()
                .map(Line::raw)
                .chain([Line::raw(format!("{label}{text}"))])
                .collect(),
            "enter to answer, esc to stop",
        ),
        Panel::Secret { label, text } => (
            " Klenba asks ",
            vec![Line::raw(format!("{label}{}", "*".repeat(text.len())))],
            "enter to answer, esc to stop",
        ),
        Panel::Working { lines } => (
            " Working ",
            lines.iter().cloned().map(Line::raw).collect(),
            "ctrl-c leaves it where it is; the next sync finishes it",
        ),
        Panel::Done { lines } => (
            " Done ",
            lines.iter().cloned().map(Line::raw).collect(),
            "any key to go on",
        ),
    };
    text.push(Line::raw(""));
    text.push(Line::styled(footer, DIM));
    let width = (screen.width * 4 / 5).max(20).min(screen.width);
    let height = ((text.len() as u16) + 2)
        .clamp(5, screen.height.max(5))
        .min(screen.height);
    let area = Rect {
        x: screen.x + (screen.width - width) / 2,
        y: screen.y + (screen.height - height) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(text)
            .block(Block::default().borders(Borders::ALL).title(title))
            .wrap(Wrap { trim: false }),
        area,
    );
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use klenba_core::EntryId;
    use klenba_protocol::DeviceId;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::history::model::Revision;
    use crate::history::plan::{Summary, Target};
    use crate::history::run::{Snapshot, describe};
    use crate::history::show::listing;
    use crate::history::tree::tests::{deleted, dir, file, id};
    use crate::time::format_time;
    use crate::tui::model::{Key, StatusView, Typed};

    fn snapshot(history: Vec<Revision>) -> Snapshot {
        Snapshot {
            history,
            names: HashMap::from([(DeviceId::from_bytes([1; 16]), "omarchy".to_owned())]),
        }
    }

    fn on(mut r: Revision) -> Revision {
        r.device = Some(DeviceId::from_bytes([1; 16]));
        r
    }

    fn data() -> Snapshot {
        snapshot(vec![
            on(dir(1, 1, EntryId::ROOT, "docs")),
            on(file(2, 2, id(1), "report.pdf", 10)),
            on(file(3, 2, id(1), "report.pdf", 2048)),
            on(deleted(4, 2, id(1))),
            on(file(5, 3, EntryId::ROOT, "notes.txt", 1)),
        ])
    }

    /// The screen as lines of text.
    fn screen(state: &State, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| draw(f, state)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_owned())
                    .collect::<String>()
            })
            .collect()
    }

    fn shows(screen: &[String], text: &str) -> bool {
        screen.iter().any(|line| line.contains(text))
    }

    #[test]
    fn the_screen_says_it_is_loading_before_any_history_has_arrived() {
        let state = State::loading();
        let screen = screen(&state, 100, 20);
        assert!(shows(&screen, "Loading your history"), "{screen:#?}");
        assert!(shows(&screen, "klenba"), "the header is there: {screen:#?}");
    }
    #[test]
    fn deleted_entries_are_marked() {
        let data = data();
        let mut state = State::new(&data);
        state.update(&data, Key::Enter);
        let screen = screen(&state, 100, 20);
        assert!(shows(&screen, "report.pdf  (deleted)"), "{screen:#?}");
    }

    #[test]
    fn a_file_shows_the_lines_klenba_history_prints() {
        let data = data();
        let mut state = State::new(&data);
        state.update(&data, Key::Enter);
        let path = vec!["docs".to_owned(), "report.pdf".to_owned()];
        let printed = listing(&data.history, &path, &data.names, &format_time, true).unwrap();
        let screen = screen(&state, 120, 20);
        for line in &printed[1..] {
            assert!(shows(&screen, line.trim()), "{line:?} not in {screen:#?}");
        }
        assert!(
            shows(&screen, printed[0].trim_end_matches(':')),
            "{screen:#?}"
        );
    }

    #[test]
    fn a_folder_shows_its_changes() {
        // 212 files added in one minute, then all deleted in another.
        let at = |mut r: Revision, t: i64| {
            r.saved_at = t;
            on(r)
        };
        let photo = |n: u64| {
            let mut bytes = [0xAA; 16];
            bytes[..8].copy_from_slice(&n.to_le_bytes());
            EntryId::from_bytes(bytes)
        };
        let mut history = vec![at(dir(1, 1, EntryId::ROOT, "Photos"), 1_000)];
        for n in 0..212u64 {
            let mut r = file(10 + n, 20, id(1), &format!("{n}.jpg"), 1);
            r.id = photo(n);
            history.push(at(r, 60_000));
        }
        for n in 0..212u64 {
            let mut r = deleted(400 + n, 20, id(1));
            r.id = photo(n);
            history.push(at(r, 90_000));
        }
        let data = snapshot(history);
        let state = State::new(&data);
        let printed = listing(
            &data.history,
            &["Photos".to_owned()],
            &data.names,
            &format_time,
            true,
        )
        .unwrap();
        let screen = screen(&state, 120, 20);
        assert!(shows(&screen, "deleted 212 files"), "{screen:#?}");
        for line in &printed[1..] {
            assert!(shows(&screen, line.trim()), "{line:?} not in {screen:#?}");
        }
    }

    #[test]
    fn the_confirmation_shows_what_klenba_restore_would_say() {
        let data = data();
        let mut state = State::new(&data);
        let said = describe(
            &["docs".to_owned(), "report.pdf".to_owned()],
            Target::Version(1),
            &Summary::default(),
        );
        state.panel = Some(Panel::Confirm {
            lines: said.clone(),
        });
        let screen = screen(&state, 100, 20);
        for line in &said {
            assert!(shows(&screen, line.trim()), "{line:?} not in {screen:#?}");
        }
        assert!(shows(&screen, "y to go ahead"), "{screen:#?}");
    }

    #[test]
    fn a_password_is_drawn_as_stars() {
        let data = data();
        let mut state = State::new(&data);
        let mut typed = Typed::default();
        typed.push('z');
        typed.push('q');
        state.panel = Some(Panel::Secret {
            label: "Password: ".into(),
            text: typed,
        });
        let screen = screen(&state, 100, 20);
        assert!(shows(&screen, "Password: **"), "{screen:#?}");
        assert!(!shows(&screen, "zq"), "{screen:#?}");
    }

    #[test]
    fn old_status_is_marked_as_old() {
        let data = data();
        let mut state = State::new(&data);
        state.tab = Tab::Status;
        state.status = StatusView {
            loaded: true,
            lines: vec!["Signed in as yuri".into()],
            old: true,
            error: Some("connection refused".into()),
        };
        let screen = screen(&state, 100, 20);
        assert!(shows(&screen, "Signed in as yuri"), "{screen:#?}");
        assert!(shows(&screen, "Could not reach the server"), "{screen:#?}");
        assert!(shows(&screen, "may be old"), "{screen:#?}");
    }

    #[test]
    fn a_small_terminal_does_not_panic() {
        let data = data();
        let mut state = State::new(&data);
        state.panel = Some(Panel::Done {
            lines: vec!["x".repeat(500)],
        });
        for (w, h) in [(1, 1), (10, 3), (30, 8), (200, 60)] {
            screen(&state, w, h);
        }
    }
}
