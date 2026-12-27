//! What the user chose, and the file it is saved in.
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::monitor::{Item, Monitor, find_item};

pub const MAX_ITEMS: usize = 10;
pub const INTERVALS: [u64; 3] = [1, 2, 5];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Monitors hidden everywhere.
    pub off: Vec<String>,
    /// Items picked for the menu bar, left to right.
    pub menu_bar: Vec<String>,
    /// Seconds between updates.
    pub interval: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            off: ["fan", "power"].map(String::from).into(),
            menu_bar: ["cpu", "mem", "disk", "net", "gpu"].map(String::from).into(),
            interval: 2,
        }
    }
}

/// Everything Pstats saves is this one file.
fn path() -> PathBuf {
    std::env::home_dir().unwrap_or_default().join("claude-ws/pstats/settings.json")
}

fn flip(list: &mut Vec<String>, id: &str) {
    match list.iter().position(|x| x == id) {
        Some(i) => { list.remove(i); }
        None => list.push(id.into()),
    }
}

impl Config {
    pub fn load() -> Self {
        Self::parse(&std::fs::read_to_string(path()).unwrap_or_default())
    }

    /// Replaces the file in one step, so a crash halfway can't leave a broken one.
    pub fn save(&self) -> io::Result<()> {
        let (path, new) = (path(), path().with_extension("json.new"));
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(&new, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(new, path)
    }

    /// Bad or hand-edited settings fall back to something usable.
    fn parse(json: &str) -> Self {
        let mut c: Self = serde_json::from_str(json).unwrap_or_default();
        let mut picked: Vec<String> = vec![];
        for id in c.menu_bar {
            // Version 0.1 had separate items for down and up.
            let id = if id == "net_down" || id == "net_up" { "net".into() } else { id };
            if find_item(&id).is_some() && !picked.contains(&id) {
                picked.push(id);
            }
        }
        c.menu_bar = picked;
        if !INTERVALS.contains(&c.interval) {
            c.interval = 2;
        }
        c
    }

    pub fn is_on(&self, monitor: &dyn Monitor) -> bool {
        !self.off.iter().any(|x| x == monitor.id())
    }

    pub fn is_picked(&self, item: &str) -> bool {
        self.menu_bar.iter().any(|x| x == item)
    }

    /// What the menu bar shows, left to right. A hidden monitor keeps its picks for later.
    pub fn shown(&self) -> Vec<(&'static dyn Monitor, &'static Item)> {
        let picked = self.menu_bar.iter().filter_map(|id| find_item(id));
        picked.filter(|(m, _)| self.is_on(*m)).take(MAX_ITEMS).collect()
    }

    pub fn can_toggle(&self, item: &str) -> bool {
        find_item(item).is_some_and(|(m, _)| self.is_on(m)) && (self.is_picked(item) || self.shown().len() < MAX_ITEMS)
    }

    pub fn toggle_item(&mut self, item: &str) {
        if self.can_toggle(item) {
            flip(&mut self.menu_bar, item);
        }
    }

    pub fn toggle_monitor(&mut self, monitor: &dyn Monitor) {
        flip(&mut self.off, monitor.id());
    }

    /// Moves one item to where another one is.
    pub fn move_to(&mut self, item: &str, target: &str) {
        let at = |id: &str| self.menu_bar.iter().position(|x| x == id);
        if let (Some(from), Some(to)) = (at(item), at(target)) {
            let id = self.menu_bar.remove(from);
            self.menu_bar.insert(to, id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::items;

    fn ids(c: &Config) -> Vec<&str> {
        c.shown().into_iter().map(|(_, i)| i.id).collect()
    }

    #[test]
    fn hiding_a_monitor_removes_it_everywhere() {
        let (mut c, cpu) = (Config::default(), find_item("cpu").unwrap().0);
        c.toggle_monitor(cpu);
        assert_eq!(ids(&c), ["mem", "disk", "net", "gpu"]);
        assert!(!c.can_toggle("cpu"));
        c.toggle_monitor(cpu);
        assert_eq!(ids(&c), ["cpu", "mem", "disk", "net", "gpu"], "and its picks come back");
    }

    #[test]
    fn at_most_ten_in_the_menu_bar() {
        let mut c = Config { off: vec![], menu_bar: vec![], ..Config::default() };
        assert!(c.shown().is_empty());
        items().for_each(|(_, i)| c.toggle_item(i.id));
        assert_eq!(c.shown().len(), MAX_ITEMS);
    }

    #[test]
    fn dragging_changes_the_order() {
        let mut c = Config::default();
        c.move_to("net", "cpu");
        assert_eq!(ids(&c)[..2], ["net", "cpu"]);
        c.move_to("net", "cpu");
        assert_eq!(ids(&c)[..2], ["cpu", "net"]);
    }

    #[test]
    fn old_and_broken_settings_still_load() {
        assert_eq!(Config::parse("not json"), Config::default());
        let c = Config::parse(r#"{"menu_bar":["swap","net_down","net_up","bogus"],"interval":99}"#);
        assert_eq!((ids(&c), c.interval), (vec!["swap", "net"], 2));
    }
}
