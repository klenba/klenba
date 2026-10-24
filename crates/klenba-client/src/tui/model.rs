//! What the screen shows and how keys change it: pure, so tests press keys and look at the
//! state, with no terminal.

use std::collections::HashMap;

use klenba_core::metadata::EntryKind;

use crate::history::browse::Item;
use crate::history::plan::Target;
use crate::history::run::Snapshot;
use crate::history::show::Entries;
use crate::time::format_time;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Esc,
    Tab,
    Backspace,
    Char(char),
    /// Ctrl-C: raw mode turns it into a key rather than a signal.
    Interrupt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    History,
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Items,
    Detail,
}

/// What was typed into a password prompt: wiped when dropped, and never printed.
#[derive(Clone, Default)]
pub struct Typed(zeroize::Zeroizing<String>);

impl Typed {
    pub fn push(&mut self, c: char) {
        self.0.push(c);
    }

    pub fn pop(&mut self) {
        self.0.pop();
    }

    pub fn len(&self) -> usize {
        self.0.chars().count()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn take(&mut self) -> String {
        std::mem::take(&mut *self.0)
    }
}

impl std::fmt::Debug for Typed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Typed({} characters)", self.len())
    }
}

/// Something drawn over the screen that takes the keys until it is dealt with.
#[derive(Debug, Clone)]
pub enum Panel {
    /// A restore, waiting for yes or no, with what it will do.
    Confirm { lines: Vec<String> },
    /// A line of text asked for, with what was said before it.
    Input {
        lines: Vec<String>,
        label: String,
        text: String,
    },
    /// Something that must not be shown as typed: a password.
    Secret { label: String, text: Typed },
    /// A job is running: what it has said so far.
    Working { lines: Vec<String> },
    /// A job has finished.
    Done { lines: Vec<String> },
}

/// What the status view last learned.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusView {
    pub loaded: bool,
    pub lines: Vec<String>,
    /// The lines are from before the last failed refresh.
    pub old: bool,
    pub error: Option<String>,
}

/// What a key asks the outside world to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Refresh,
    LoadStatus,
    Restore {
        path: Vec<String>,
        target: Target,
    },
    /// The answer to the question a job is waiting on: none stops it.
    Reply(Option<String>),
    Quit,
}

/// What was worked out about the history, kept until the history changes: every folder
/// and file visited replays the whole history, which takes a second or so on a large one,
/// and going back to one should not.
#[derive(Debug, Clone, Default)]
struct Known {
    items: HashMap<Vec<String>, Vec<Item>>,
    details: HashMap<Vec<String>, Option<Entries>>,
}

impl Known {
    fn items(&mut self, data: &Snapshot, folder: &[String]) -> Vec<Item> {
        self.items
            .entry(folder.to_vec())
            .or_insert_with(|| data.index.items(&data.history, folder))
            .clone()
    }

    fn detail(&mut self, data: &Snapshot, path: &[String]) -> Option<Entries> {
        self.details
            .entry(path.to_vec())
            .or_insert_with(|| {
                data.index
                    .entries(&data.history, path, &data.names, &format_time)
                    .ok()
            })
            .clone()
    }

    fn forget(&mut self) {
        self.items.clear();
        self.details.clear();
    }
}

#[derive(Debug, Clone)]
pub struct State {
    pub tab: Tab,
    pub focus: Focus,
    /// The folder being looked at, as names below the synced folder.
    pub folder: Vec<String>,
    pub items: Vec<Item>,
    pub selected: usize,
    /// What `klenba history` lists for the selected item.
    pub detail: Option<Entries>,
    pub row: usize,
    /// The selection moved and its detail is not worked out yet: that replays the history,
    /// so it waits until the keys stop coming ([`State::settle`]).
    pub stale: bool,
    pub panel: Option<Panel>,
    pub status: StatusView,
    pub message: Option<String>,
    /// A job is running: only its panel takes keys.
    pub busy: bool,
    /// The first load of the history is still going: there is nothing to look at yet.
    pub loading: bool,
    known: Known,
    pub quit: bool,
}

impl State {
    pub fn new(data: &Snapshot) -> State {
        let mut state = State {
            tab: Tab::History,
            focus: Focus::Items,
            folder: Vec::new(),
            items: Vec::new(),
            selected: 0,
            detail: None,
            row: 0,
            stale: false,
            panel: None,
            status: StatusView::default(),
            message: None,
            busy: false,
            loading: false,
            known: Known::default(),
            quit: false,
        };
        state.enter(data, Vec::new());
        state
    }

    /// The screen before the history has arrived: a loading panel over nothing.
    pub fn loading() -> State {
        let mut state = State::new(&Snapshot::default());
        state.loading = true;
        state.busy = true;
        state.panel = Some(Panel::Working {
            lines: vec!["Loading your history...".into()],
        });
        state
    }

    /// The path of the selected item.
    pub fn path(&self) -> Option<Vec<String>> {
        let item = self.items.get(self.selected)?;
        let mut path = self.folder.clone();
        path.push(item.name.clone());
        Some(path)
    }

    /// Looks at a folder, from its top.
    fn enter(&mut self, data: &Snapshot, folder: Vec<String>) {
        self.items = self.known.items(data, &folder);
        self.folder = folder;
        self.selected = 0;
        self.focus = Focus::Items;
        self.show_selected(data);
    }

    /// Recomputes the detail of the selected item.
    pub fn show_selected(&mut self, data: &Snapshot) {
        self.row = 0;
        self.stale = false;
        self.detail = self.path().and_then(|path| self.known.detail(data, &path));
    }

    /// The selection moved: its detail is worked out when the keys stop.
    fn moved(&mut self) {
        self.detail = None;
        self.row = 0;
        self.stale = true;
    }

    /// Works out the detail of a selection that moved, once the keys have stopped.
    pub fn settle(&mut self, data: &Snapshot) {
        if self.stale {
            self.show_selected(data);
        }
    }

    /// New data arrived: stay where we are if it is still there, else at the top.
    pub fn reload(&mut self, data: &Snapshot) {
        let name = self.items.get(self.selected).map(|i| i.name.clone());
        let folder = self.folder.clone();
        // The history changed, so what was worked out about it did too.
        self.known.forget();
        self.items = self.known.items(data, &folder);
        self.selected = name
            .and_then(|n| self.items.iter().position(|i| i.name == n))
            .unwrap_or(0);
        self.show_selected(data);
    }

    pub fn update(&mut self, data: &Snapshot, key: Key) -> Option<Command> {
        if self.panel.is_some() {
            return self.panel_key(key);
        }
        if self.busy {
            return None;
        }
        self.message = None;
        match key {
            Key::Char('q') | Key::Interrupt => {
                self.quit = true;
                Some(Command::Quit)
            }
            Key::Char('1') => {
                self.tab = Tab::History;
                None
            }
            Key::Char('2') => {
                self.tab = Tab::Status;
                (!self.status.loaded).then_some(Command::LoadStatus)
            }
            Key::Char('r') => Some(match self.tab {
                Tab::History => Command::Refresh,
                Tab::Status => Command::LoadStatus,
            }),
            _ if self.tab == Tab::Status => None,
            _ => self.history_key(data, key),
        }
    }

    fn history_key(&mut self, data: &Snapshot, key: Key) -> Option<Command> {
        match (self.focus, key) {
            (Focus::Items, Key::Up | Key::Char('k')) => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.moved();
                }
            }
            (Focus::Items, Key::Down | Key::Char('j')) => {
                if self.selected + 1 < self.items.len() {
                    self.selected += 1;
                    self.moved();
                }
            }
            (Focus::Items, Key::Enter | Key::Right | Key::Char('l')) => {
                match self.items.get(self.selected) {
                    Some(item) if item.kind == EntryKind::Dir => {
                        let path = self.path().expect("an item is selected");
                        self.enter(data, path);
                    }
                    Some(_) => {
                        self.settle(data);
                        self.focus = Focus::Detail;
                    }
                    None => {}
                }
            }
            (Focus::Items, Key::Tab) => {
                self.settle(data);
                if self.detail.is_some() {
                    self.focus = Focus::Detail;
                }
            }
            (Focus::Items, Key::Left | Key::Backspace | Key::Char('h')) => {
                if !self.folder.is_empty() {
                    let mut up = self.folder.clone();
                    let name = up.pop().expect("not at the top");
                    self.enter(data, up);
                    if let Some(at) = self.items.iter().position(|i| i.name == name) {
                        self.selected = at;
                        self.show_selected(data);
                    }
                }
            }
            (Focus::Detail, Key::Up | Key::Char('k')) => self.row = self.row.saturating_sub(1),
            (Focus::Detail, Key::Down | Key::Char('j')) => {
                let rows = self.detail.as_ref().map_or(0, |d| d.rows.len());
                if self.row + 1 < rows {
                    self.row += 1;
                }
            }
            (Focus::Detail, Key::Esc | Key::Left | Key::Tab | Key::Char('h')) => {
                self.focus = Focus::Items;
            }
            (Focus::Detail, Key::Enter | Key::Char('R')) => {
                let target = self
                    .detail
                    .as_ref()
                    .and_then(|d| d.rows.get(self.row))
                    .and_then(|r| r.target);
                match (self.path(), target) {
                    (Some(path), Some(target)) => {
                        self.busy = true;
                        self.panel = Some(Panel::Working { lines: Vec::new() });
                        return Some(Command::Restore { path, target });
                    }
                    _ => self.message = Some("Nothing to restore from this line.".into()),
                }
            }
            _ => {}
        }
        None
    }

    fn panel_key(&mut self, key: Key) -> Option<Command> {
        // What was said so far stays on the screen while the job goes on.
        let working = |lines: &mut Vec<String>| Panel::Working {
            lines: std::mem::take(lines),
        };
        match self.panel.as_mut()? {
            Panel::Confirm { lines } => match key {
                Key::Char('y' | 'Y') => {
                    self.panel = Some(working(lines));
                    Some(Command::Reply(Some("y".into())))
                }
                Key::Char('n' | 'N') | Key::Esc | Key::Interrupt => {
                    self.panel = Some(working(lines));
                    Some(Command::Reply(Some("n".into())))
                }
                _ => None,
            },
            Panel::Input { lines, text, .. } => match key {
                Key::Enter => {
                    let text = std::mem::take(text);
                    self.panel = Some(working(lines));
                    Some(Command::Reply(Some(text)))
                }
                Key::Esc | Key::Interrupt => {
                    self.panel = Some(working(lines));
                    Some(Command::Reply(None))
                }
                Key::Backspace => {
                    text.pop();
                    None
                }
                Key::Char(c) => {
                    text.push(c);
                    None
                }
                _ => None,
            },
            Panel::Secret { text, .. } => match key {
                Key::Enter => {
                    let text = text.take();
                    self.panel = Some(Panel::Working { lines: Vec::new() });
                    Some(Command::Reply(Some(text)))
                }
                Key::Esc | Key::Interrupt => {
                    self.panel = Some(Panel::Working { lines: Vec::new() });
                    Some(Command::Reply(None))
                }
                Key::Backspace => {
                    text.pop();
                    None
                }
                Key::Char(c) => {
                    text.push(c);
                    None
                }
                _ => None,
            },
            // A running job takes no keys except an interrupt, which leaves it where it
            // is, as Ctrl-C does `klenba restore`: the next sync finishes what it started.
            // While the history first loads there is nothing to lose, so `q` leaves too.
            Panel::Working { .. } => {
                let leaves = key == Key::Interrupt || (self.loading && key == Key::Char('q'));
                leaves.then(|| {
                    self.quit = true;
                    Command::Quit
                })
            }
            Panel::Done { .. } => {
                self.panel = None;
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use klenba_core::EntryId;

    use super::*;
    use crate::history::model::Revision;
    use crate::history::tree::tests::{deleted, dir, file, id};

    fn names() -> std::collections::HashMap<klenba_protocol::DeviceId, String> {
        std::collections::HashMap::new()
    }

    fn data(history: Vec<Revision>) -> Snapshot {
        Snapshot::new(history, names())
    }

    fn photos() -> Snapshot {
        data(vec![
            dir(1, 1, EntryId::ROOT, "Photos"),
            file(2, 2, id(1), "a.jpg", 10),
            file(3, 2, id(1), "a.jpg", 11),
            deleted(4, 2, id(1)),
            file(5, 3, EntryId::ROOT, "notes.txt", 1),
        ])
    }

    fn press(state: &mut State, data: &Snapshot, keys: &[Key]) -> Vec<Command> {
        keys.iter().filter_map(|k| state.update(data, *k)).collect()
    }

    #[test]
    fn it_opens_at_the_whole_folder_with_folders_first() {
        let data = photos();
        let state = State::new(&data);
        assert!(state.folder.is_empty());
        let shown: Vec<_> = state.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(shown, ["Photos", "notes.txt"]);
        assert_eq!(state.path(), Some(vec!["Photos".to_owned()]));
        assert!(state.detail.is_some(), "the folder's changes are shown");
    }

    #[test]
    fn entering_a_folder_and_going_back_keeps_the_place() {
        let data = photos();
        let mut state = State::new(&data);
        press(&mut state, &data, &[Key::Enter]);
        assert_eq!(state.folder, ["Photos"]);
        assert_eq!(state.items.len(), 1);
        assert!(state.items[0].deleted, "a.jpg was deleted");
        press(&mut state, &data, &[Key::Left]);
        assert!(state.folder.is_empty());
        assert_eq!(state.path(), Some(vec!["Photos".to_owned()]));
    }

    #[test]
    fn a_deleted_file_shows_its_versions() {
        let data = photos();
        let mut state = State::new(&data);
        press(&mut state, &data, &[Key::Enter]);
        let detail = state.detail.as_ref().unwrap();
        assert!(detail.header.starts_with("Versions of Photos/a.jpg"));
        // Newest first: the deletion, then versions 2 and 1.
        let targets: Vec<_> = detail.rows.iter().map(|r| r.target).collect();
        assert_eq!(
            targets,
            [None, Some(Target::Version(2)), Some(Target::Version(1))]
        );
    }

    #[test]
    fn a_file_is_chosen_with_enter_and_a_folder_with_tab() {
        let data = photos();
        let mut state = State::new(&data);
        press(&mut state, &data, &[Key::Down, Key::Enter]);
        assert_eq!(state.focus, Focus::Detail, "notes.txt is a file");
        press(&mut state, &data, &[Key::Esc]);
        assert_eq!(state.focus, Focus::Items);
        press(&mut state, &data, &[Key::Up, Key::Tab]);
        assert_eq!(state.focus, Focus::Detail, "the folder's own changes");
        assert!(state.folder.is_empty());
    }

    #[test]
    fn restoring_a_version_asks_for_that_version() {
        let data = photos();
        let mut state = State::new(&data);
        let got = press(
            &mut state,
            &data,
            &[Key::Enter, Key::Tab, Key::Down, Key::Enter],
        );
        assert_eq!(
            got,
            [Command::Restore {
                path: vec!["Photos".into(), "a.jpg".into()],
                target: Target::Version(2)
            }]
        );
        assert!(state.busy);
        assert!(matches!(state.panel, Some(Panel::Working { .. })));
    }

    #[test]
    fn restoring_a_folder_change_asks_for_just_before_it() {
        let data = photos();
        let mut state = State::new(&data);
        let minute = state.detail.as_ref().unwrap().rows[0].target;
        assert!(matches!(minute, Some(Target::Before(_))));
        let got = press(&mut state, &data, &[Key::Tab, Key::Enter]);
        assert_eq!(
            got,
            [Command::Restore {
                path: vec!["Photos".into()],
                target: minute.unwrap()
            }]
        );
    }

    #[test]
    fn a_deletion_line_cannot_be_restored_from() {
        let data = photos();
        let mut state = State::new(&data);
        let got = press(&mut state, &data, &[Key::Enter, Key::Tab, Key::Enter]);
        assert!(got.is_empty());
        assert!(!state.busy);
        assert!(state.panel.is_none());
        assert!(state.message.is_some());
    }

    #[test]
    fn the_confirmation_takes_y_or_n_and_nothing_else() {
        let data = photos();
        for (key, answer) in [
            (Key::Char('y'), "y"),
            (Key::Char('n'), "n"),
            (Key::Esc, "n"),
            (Key::Interrupt, "n"),
        ] {
            let mut state = State::new(&data);
            state.busy = true;
            state.panel = Some(Panel::Confirm {
                lines: vec!["Restoring a.jpg to version 1:".into()],
            });
            assert!(press(&mut state, &data, &[Key::Enter, Key::Char('x')]).is_empty());
            assert!(matches!(state.panel, Some(Panel::Confirm { .. })));
            assert_eq!(
                press(&mut state, &data, &[key]),
                [Command::Reply(Some(answer.into()))]
            );
            match &state.panel {
                Some(Panel::Working { lines }) => {
                    assert_eq!(lines, &["Restoring a.jpg to version 1:"], "still shown")
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn a_running_job_takes_only_an_interrupt() {
        let data = photos();
        let mut state = State::new(&data);
        state.busy = true;
        state.panel = Some(Panel::Working { lines: vec![] });
        assert!(press(&mut state, &data, &[Key::Char('q'), Key::Char('r')]).is_empty());
        assert!(!state.quit);
        assert_eq!(press(&mut state, &data, &[Key::Interrupt]), [Command::Quit]);
        assert!(state.quit);
    }

    #[test]
    fn a_password_is_asked_without_showing_it() {
        let data = photos();
        let mut state = State::new(&data);
        state.busy = true;
        state.panel = Some(Panel::Secret {
            label: "Password: ".into(),
            text: Typed::default(),
        });
        let got = press(
            &mut state,
            &data,
            &[
                Key::Char('h'),
                Key::Char('i'),
                Key::Backspace,
                Key::Char('o'),
                Key::Enter,
            ],
        );
        assert_eq!(got, [Command::Reply(Some("ho".into()))]);
        assert!(!format!("{:?}", state.panel).contains("ho"));
    }

    #[test]
    fn q_leaves_and_the_status_loads_once() {
        let data = photos();
        let mut state = State::new(&data);
        assert_eq!(
            press(&mut state, &data, &[Key::Char('2')]),
            [Command::LoadStatus]
        );
        state.status.loaded = true;
        assert!(press(&mut state, &data, &[Key::Char('1'), Key::Char('2')]).is_empty());
        assert_eq!(
            press(&mut state, &data, &[Key::Char('r')]),
            [Command::LoadStatus],
            "refresh on the status tab refreshes the status"
        );
        assert_eq!(press(&mut state, &data, &[Key::Char('q')]), [Command::Quit]);
    }

    #[test]
    fn while_the_history_loads_q_and_ctrl_c_leave() {
        for key in [Key::Char('q'), Key::Interrupt] {
            let data = Snapshot::default();
            let mut state = State::loading();
            assert!(state.busy && state.loading);
            assert!(press(&mut state, &data, &[Key::Char('j'), Key::Enter]).is_empty());
            assert_eq!(press(&mut state, &data, &[key]), [Command::Quit]);
        }
    }

    #[test]
    fn q_does_not_leave_a_restore_that_is_running() {
        let data = photos();
        let mut state = State::new(&data);
        state.busy = true;
        state.panel = Some(Panel::Working { lines: Vec::new() });
        assert!(press(&mut state, &data, &[Key::Char('q')]).is_empty());
        assert_eq!(press(&mut state, &data, &[Key::Interrupt]), [Command::Quit]);
    }

    #[test]
    fn a_folder_visited_again_is_not_worked_out_again_until_the_history_changes() {
        let data = photos();
        let mut state = State::new(&data);
        press(&mut state, &data, &[Key::Enter]);
        let inside = state.items.clone();
        let detail = state.detail.clone();
        assert_eq!(inside.len(), 1);

        // Given other data, a folder that was visited still answers as it did; that is
        // how this shows it was not worked out again.
        let other = Snapshot::default();
        press(&mut state, &other, &[Key::Left, Key::Enter]);
        assert_eq!(state.items, inside);
        assert_eq!(state.detail, detail);

        state.reload(&other);
        assert!(state.items.is_empty(), "a reload forgets what it knew");
    }

    #[test]
    fn a_refresh_brings_in_what_was_saved_since() {
        let mut data = photos();
        let mut state = State::new(&data);
        assert_eq!(state.items.len(), 2);
        let mut grown = data.history.clone();
        grown.push(file(6, 4, EntryId::ROOT, "new.txt", 1));
        assert_eq!(state.items.len(), 2, "not before the refresh");
        data = self::data(grown);
        state.reload(&data);
        assert_eq!(state.items.len(), 3);
        assert_eq!(
            press(&mut state, &data, &[Key::Char('r')]),
            [Command::Refresh]
        );
    }

    #[test]
    fn moving_through_the_list_waits_to_work_out_each_detail() {
        let data = data(vec![
            file(1, 1, EntryId::ROOT, "a.txt", 1),
            file(2, 2, EntryId::ROOT, "b.txt", 1),
            file(3, 3, EntryId::ROOT, "c.txt", 1),
        ]);
        let mut state = State::new(&data);
        assert!(state.detail.is_some());
        press(&mut state, &data, &[Key::Down, Key::Down]);
        assert!(
            state.detail.is_none() && state.stale,
            "not while keys keep coming"
        );
        state.settle(&data);
        let detail = state.detail.as_ref().unwrap();
        assert!(detail.header.contains("c.txt"), "{detail:?}");
        assert!(!state.stale);
        // Choosing a file does not wait for the pause.
        press(&mut state, &data, &[Key::Up, Key::Enter]);
        assert_eq!(state.focus, Focus::Detail);
        assert!(state.detail.as_ref().unwrap().header.contains("b.txt"));
    }

    #[test]
    fn a_refresh_stays_on_the_same_name() {
        let data = photos();
        let mut state = State::new(&data);
        press(&mut state, &data, &[Key::Down]);
        let mut grown = data.history.clone();
        grown.push(file(6, 4, EntryId::ROOT, "aaa.txt", 1));
        state.reload(&self::data(grown));
        assert_eq!(state.items[state.selected].name, "notes.txt");
    }
}
