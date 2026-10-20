//! What a sync left out, and why: kept as a path and a reason, so that what a sync says
//! can be one line per reason however many items share it.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// An item a sync left out, by its path in the folder, with why.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NotSynced {
    pub path: String,
    /// Why, as it follows the path: `not synced, symbolic links are not synced`.
    pub why: String,
}

impl NotSynced {
    pub fn new(path: impl Into<String>, why: impl Into<String>) -> NotSynced {
        NotSynced {
            path: path.into(),
            why: why.into(),
        }
    }

    /// The same item, held as last synced (sync-safety, *Skipped items are never deleted*):
    /// its reason says the server keeps it.
    pub fn kept(mut self) -> NotSynced {
        self.why
            .push_str("; the server keeps its last synced version");
        self
    }

    /// The item's own line: `<path>: <why>`.
    pub fn line(&self) -> String {
        format!("{}: {}", self.path, self.why)
    }
}

/// One line per reason, in the order the reasons were first met: the item's own line when
/// it is the only one, or the reason, how many and one of them as an example.
pub fn summarize(items: &[NotSynced]) -> Vec<String> {
    let mut groups: Vec<(&str, &str, usize)> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    for item in items {
        match index.get(item.why.as_str()) {
            Some(&i) => groups[i].2 += 1,
            None => {
                index.insert(&item.why, groups.len());
                groups.push((&item.why, &item.path, 1));
            }
        }
    }
    groups
        .into_iter()
        .map(|(why, path, n)| match n {
            1 => format!("{path}: {why}"),
            _ => format!("{why}: {n} items, such as {path}"),
        })
        .collect()
}

/// Whether [`summarize`] folds several items into one line, so a full list says more.
pub fn grouped(items: &[NotSynced]) -> bool {
    summarize(items).len() < items.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "not synced, symbolic links are not synced";

    #[test]
    fn one_item_keeps_its_line() {
        let items = [NotSynced::new(
            "what?.txt",
            "not synced, the name contains '?'",
        )];
        assert_eq!(
            summarize(&items),
            ["what?.txt: not synced, the name contains '?'"]
        );
        assert!(!grouped(&items));
    }

    #[test]
    fn many_for_one_reason_are_one_line() {
        let items: Vec<NotSynced> = (0..3572)
            .map(|i| NotSynced::new(format!("Code/app/link{i}"), LINK))
            .collect();
        assert_eq!(
            summarize(&items),
            [format!("{LINK}: 3572 items, such as Code/app/link0")]
        );
        assert!(grouped(&items));
    }

    #[test]
    fn reasons_keep_the_order_they_were_met() {
        let items = [
            NotSynced::new("a", LINK),
            NotSynced::new("b.txt", "not downloaded, something new is there"),
            NotSynced::new("c", LINK),
        ];
        assert_eq!(
            summarize(&items),
            [
                format!("{LINK}: 2 items, such as a"),
                "b.txt: not downloaded, something new is there".to_owned(),
            ]
        );
        let all: Vec<String> = items.iter().map(NotSynced::line).collect();
        assert_eq!(all[2], format!("c: {LINK}"));
    }
}
