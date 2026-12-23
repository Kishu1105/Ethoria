//! The scheduler owns only the FIFO of waiting IDs. The library owns records
//! and the engine owns the single active attempt. No tasks or timers per row.
use crate::download::{Record, filename};
use reqwest::Url;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Up,
    Down,
    Top,
    Bottom,
    Next,
    Remove,
}

#[derive(Clone)]
pub enum Edit {
    Add(Arc<[Record]>, bool),
    Order(Arc<[u64]>, bool),
    Remove(u64),
    Pause(bool),
}

#[derive(Default, Clone, Copy, Debug, Eq, PartialEq)]
pub enum Processing {
    #[default]
    Running,
    Ready,
    Paused,
}

#[derive(Default)]
pub struct Scheduler {
    ids: Vec<u64>,
    positions: HashMap<u64, usize>,
    pub processing: Processing,
    pub closing: bool,
}

impl Scheduler {
    pub fn len(&self) -> usize {
        self.ids.len()
    }
    pub fn position(&self, id: u64) -> Option<usize> {
        self.positions.get(&id).map(|n| n + 1)
    }
    pub fn running(&self) -> bool {
        self.processing == Processing::Running
    }
    pub fn append(&mut self, id: u64) {
        if let std::collections::hash_map::Entry::Vacant(slot) = self.positions.entry(id) {
            slot.insert(self.ids.len());
            self.ids.push(id);
        }
    }
    pub fn restore(&mut self, paused: bool) {
        self.processing = if paused {
            Processing::Paused
        } else if self.ids.is_empty() {
            Processing::Running
        } else {
            Processing::Ready
        };
    }
    fn reindex(&mut self, from: usize) {
        for (i, &id) in self.ids.iter().enumerate().skip(from) {
            self.positions.insert(id, i);
        }
    }
    fn remove(&mut self, index: usize) -> u64 {
        let id = self.ids.remove(index);
        self.positions.remove(&id);
        self.reindex(index);
        id
    }
    pub fn edit(&mut self, id: u64, action: Action) -> Option<Edit> {
        let i = *self.positions.get(&id)?;
        let last = self.ids.len() - 1;
        let target = match action {
            Action::Remove => return Some(Edit::Remove(self.remove(i))),
            Action::Next => {
                if self.processing == Processing::Ready {
                    self.processing = Processing::Running
                }
                0
            }
            Action::Top => 0,
            Action::Up => i.saturating_sub(1),
            Action::Down => (i + 1).min(last),
            Action::Bottom => last,
        };
        if target != i {
            self.ids.remove(i);
            self.ids.insert(target, id);
            self.reindex(i.min(target));
        } else if action != Action::Next {
            return None;
        }
        Some(Edit::Order(
            self.ids.as_slice().into(),
            self.processing == Processing::Paused,
        ))
    }
    // Only called on a command, completion, or commit acknowledgement.
    pub fn claim(&mut self, in_flight: usize) -> Option<u64> {
        const SLOTS: usize = 1;
        if self.closing || !self.running() || in_flight >= SLOTS || self.ids.is_empty() {
            return None;
        }
        Some(self.remove(0))
    }
}

#[derive(Default)]
pub struct Batch {
    pub urls: Vec<Url>,
    pub issues: Vec<(usize, &'static str)>,
}

impl Batch {
    pub fn parse(text: &str) -> Self {
        let mut batch = Self::default();
        let mut seen = HashSet::new();
        for (i, line) in text.lines().enumerate() {
            let raw = line.trim();
            if raw.is_empty() {
                continue;
            }
            match filename::parse_url(raw) {
                Err(e) => batch.issues.push((i + 1, e)),
                Ok(_) if !seen.insert(raw) => batch.issues.push((i + 1, "Duplicate URL.")),
                Ok(url) => batch.urls.push(url),
            }
        }
        batch
    }
}
