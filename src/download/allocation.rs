//! Stride scheduling, charged by actual bytes. The token bucket in bandwidth.rs
//! is still the only source of shared credit. No network, disk or timer calls here.
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};
use tokio::sync::Notify;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Priority {
    High,
    #[default]
    Normal,
    Low,
}

impl Priority {
    pub fn weight(self) -> u8 {
        match self {
            Self::High => 4,
            Self::Normal => 2,
            Self::Low => 1,
        }
    }

    pub fn from_weight(weight: u8) -> Self {
        match weight {
            4 => Self::High,
            1 => Self::Low,
            _ => Self::Normal,
        }
    }
}

#[derive(Default)]
struct Account {
    priority: Priority,
    readers: usize,
    // One byte costs 1, 2 or 4 virtual units. Sharing this counter across
    // readers means extra connections cannot multiply a file's weight.
    service: Option<u128>,
}

struct Waiter {
    id: u64,
    turn: Arc<Notify>,
}

#[derive(Default)]
pub(super) struct Allocation {
    accounts: HashMap<u64, Account>,
    ready: VecDeque<Waiter>,
    clock: u128,
}

impl Allocation {
    pub fn register(&mut self, id: u64, priority: Priority) {
        let file = self.accounts.entry(id).or_default();
        if file.readers == 0 {
            file.priority = priority;
        }
        file.readers += 1;
    }

    pub fn priority(&self, id: u64) -> Priority {
        self.accounts
            .get(&id)
            .map_or(Priority::Normal, |file| file.priority)
    }

    pub fn change(&mut self, id: u64, priority: Priority) {
        if let Some(file) = self.accounts.get_mut(&id) {
            // Charge future bytes at the new price. Retain service already
            // charged so repeated edits cannot buy extra turns.
            file.priority = priority;
        }
    }

    pub fn reset(&mut self) {
        self.ready.clear();
        self.clock = 0;
        for file in self.accounts.values_mut() {
            file.service = None;
        }
    }

    fn next(&self) -> Option<&Waiter> {
        // At most eight attempts. A stable minimum breaks ties in FIFO order.
        self.ready
            .iter()
            .min_by_key(|w| self.accounts[&w.id].service)
    }

    pub fn eligible(&mut self, id: u64, who: &Arc<Notify>, rate: u64) -> bool {
        if !self.ready.iter().any(|w| Arc::ptr_eq(&w.turn, who)) {
            // Keep a small amount of lag across short frame boundaries. A
            // slow or absent source cannot bank its missed turns indefinitely.
            let floor = self.clock.saturating_sub(u128::from(rate / 10));
            let file = self
                .accounts
                .get_mut(&id)
                .expect("registered bandwidth reader");
            file.service = Some(file.service.unwrap_or(self.clock).max(floor));
            self.ready.push_back(Waiter {
                id,
                turn: who.clone(),
            });
        }
        self.next().is_some_and(|w| Arc::ptr_eq(&w.turn, who))
    }

    pub fn grant(&mut self, id: u64, who: &Arc<Notify>, rate: u64, available: usize) -> usize {
        // Bound each contested turn to 4 ms of link capacity. At very low
        // speeds even one byte incurs the full stride, never a free grant.
        let n = if self.ready.len() > 1 {
            available.min((rate / 250).max(1) as usize)
        } else {
            available
        };
        let file = self
            .accounts
            .get_mut(&id)
            .expect("registered bandwidth reader");
        let service = file.service.get_or_insert(self.clock);
        *service += n as u128 * u128::from(4 / file.priority.weight());
        let charged = *service;
        self.leave(who);
        // Advance to the smallest finish position even if this reader
        // immediately exits. New arrivals cannot keep joining at time zero.
        let next = self.next().and_then(|w| self.accounts[&w.id].service);
        self.clock = self.clock.max(charged.min(next.unwrap_or(charged)));
        n
    }

    pub fn leave(&mut self, who: &Arc<Notify>) {
        if let Some(i) = self.ready.iter().position(|w| Arc::ptr_eq(&w.turn, who)) {
            self.ready.remove(i);
            if let Some(next) = self.next() {
                next.turn.notify_one();
            }
        }
    }

    pub fn suspend(&mut self, id: u64, who: &Arc<Notify>) {
        self.leave(who);
        if let Some(file) = self.accounts.get_mut(&id)
            && file.readers == 1
        {
            file.service = None;
        }
    }

    pub fn unregister(&mut self, id: u64, who: &Arc<Notify>) {
        self.leave(who);
        if let Some(file) = self.accounts.get_mut(&id) {
            file.readers -= 1;
            if file.readers == 0 {
                self.accounts.remove(&id);
            }
        }
        if self.accounts.is_empty() {
            self.clock = 0;
        }
    }

    #[cfg(test)]
    pub fn next_id(&self) -> Option<u64> {
        self.next().map(|w| w.id)
    }
}

#[cfg(test)]
mod tests {
    use super::{Allocation, Arc, Notify, Priority::*};

    #[test]
    fn new_and_departing_readers_cannot_starve_a_waiting_reader() {
        let mut alloc = Allocation::default();
        let low = Arc::default();
        alloc.register(1, Low);
        let mut delivered = 0;
        for i in 2..102 {
            let new = Arc::default();
            alloc.register(i, High);
            alloc.eligible(1, &low, 1);
            if alloc.eligible(i, &new, 1) {
                alloc.grant(i, &new, 1, 1);
            } else {
                delivered += alloc.grant(1, &low, 1, 1);
            }
            alloc.unregister(i, &new);
        }
        assert!(delivered >= 20, "{delivered}");
        alloc.unregister(1, &low);
        assert!(alloc.accounts.is_empty() && alloc.ready.is_empty());
    }
    #[test]
    fn extra_connections_share_a_single_file_account() {
        let mut alloc = Allocation::default();
        let readers: [Arc<Notify>; 3] = Default::default();
        let files = [1, 1, 2];
        for (r, id) in readers.iter().zip(files) {
            alloc.register(id, Normal);
            alloc.eligible(id, r, 1000);
        }
        let mut total = [0usize; 2];
        for _ in 0..1000 {
            let w = alloc.next().unwrap();
            let (id, r) = (w.id, w.turn.clone());
            total[id as usize - 1] += alloc.grant(id, &r, 1000, 4);
            alloc.eligible(id, &r, 1000);
        }
        assert_eq!(total, [2000, 2000]);
        for (r, id) in readers.iter().zip(files) {
            alloc.unregister(id, r);
        }
        assert!(alloc.accounts.is_empty() && alloc.ready.is_empty());
    }
    #[test]
    fn edits_reprice_future_service_and_reset_drops_stale_waiters() {
        let mut alloc = Allocation::default();
        let file = Arc::default();
        alloc.register(1, Normal);
        assert!(alloc.eligible(1, &file, 1000));
        alloc.grant(1, &file, 1000, 100);
        for _ in 0..100 {
            for p in [High, Low, Normal] {
                alloc.change(1, p);
                assert_eq!(alloc.priority(1), p);
                assert_eq!(alloc.accounts[&1].service, Some(200));
            }
        }
        alloc.change(1, High);
        assert!(alloc.eligible(1, &file, 1000));
        alloc.grant(1, &file, 1000, 100);
        assert_eq!(alloc.accounts[&1].service, Some(300));
        alloc.eligible(1, &file, 1000);
        alloc.reset();
        assert!(alloc.next_id().is_none());
        assert_eq!(alloc.priority(1), High);
        alloc.unregister(1, &file);
    }
}
