//! The queue, saved with the download list.
//!
//! A download the user wants running has a place in the queue
//! ([`Entry::queue`]). It keeps its place while it runs, and loses it when it
//! ends or the user pauses it. So a download that has a place but isn't
//! running is waiting, whether it never got a slot or its program was closed,
//! and whichever program runs the queue next carries on with it.

use crate::{List, Status};

/// Where `/move` puts a download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Top,
    Bottom,
    Up,
    Down,
    /// Counted from 1.
    Nth(usize),
}

impl List {
    /// Downloads with a place in the queue, first to last.
    pub fn queued(&self) -> Vec<u64> {
        let mut v: Vec<(i64, u64)> = self
            .downloads
            .iter()
            .filter_map(|e| e.queue.map(|q| (q, e.id)))
            .collect();
        v.sort_unstable();
        v.into_iter().map(|(_, id)| id).collect()
    }

    /// Gives a download the last place in the queue, unless it has one.
    pub fn enqueue(&mut self, id: u64) {
        let last = self.downloads.iter().filter_map(|e| e.queue).max().unwrap_or(0);
        if let Some(e) = self.get_mut(id)
            && e.queue.is_none()
        {
            e.queue = Some(last + 1);
        }
    }

    /// Gives a download the first place in the queue.
    pub fn enqueue_first(&mut self, id: u64) {
        let first = self.downloads.iter().filter_map(|e| e.queue).min().unwrap_or(0);
        if let Some(e) = self.get_mut(id) {
            e.queue = Some(first - 1);
        }
    }

    /// Takes a download out of the queue. Returns whether it was in it.
    pub fn dequeue(&mut self, id: u64) -> bool {
        self.get_mut(id).is_some_and(|e| {
            // Waiting under "downloading" means its program was closed.
            if e.queue.is_some() && e.status == Status::Downloading {
                e.status = Status::Paused;
            }
            e.queue.take().is_some()
        })
    }

    /// Moves one of the `waiting` downloads (given in queue order). Returns
    /// its new place, counted from 1, or `None` if it isn't waiting.
    pub fn move_in_queue(&mut self, id: u64, place: Place, waiting: &[u64]) -> Option<usize> {
        let at = waiting.iter().position(|&w| w == id)?;
        let last = waiting.len() - 1;
        let to = match place {
            Place::Top => 0,
            Place::Bottom => last,
            Place::Up => at.saturating_sub(1),
            Place::Down => (at + 1).min(last),
            Place::Nth(n) => n.saturating_sub(1).min(last),
        };
        let mut order = waiting.to_vec();
        order.remove(at);
        order.insert(to, id);
        // Hand out the places the waiting ones already hold, in the new order.
        let mut places: Vec<i64> = waiting.iter().filter_map(|&w| self.get(w)?.queue).collect();
        places.sort_unstable();
        for (id, q) in order.into_iter().zip(places) {
            if let Some(e) = self.get_mut(id) {
                e.queue = Some(q);
            }
        }
        Some(to + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Options;

    fn list(n: u64) -> List {
        let mut l = List::default();
        for i in 1..=n {
            let id = l.add(format!("https://h/{i}"), "d".into(), None, Options::default());
            l.enqueue(id);
        }
        l
    }

    #[test]
    fn downloads_queue_in_order_and_leave_once() {
        let mut l = list(3);
        l.enqueue(1); // keeps its place
        assert_eq!(l.queued(), [1, 2, 3]);
        assert!(l.dequeue(2));
        assert!(!l.dequeue(2));
        l.enqueue(2);
        assert_eq!(l.queued(), [1, 3, 2]);
        l.enqueue_first(2);
        assert_eq!(l.queued(), [2, 1, 3]);
    }

    #[test]
    fn moving_leaves_running_downloads_alone() {
        let mut l = list(5);
        // 1 runs; 2 to 5 wait.
        let w = [2, 3, 4, 5];
        assert_eq!(l.move_in_queue(4, Place::Top, &w), Some(1));
        assert_eq!(l.queued(), [1, 4, 2, 3, 5]);
        assert_eq!(l.move_in_queue(4, Place::Down, &[4, 2, 3, 5]), Some(2));
        assert_eq!(l.queued(), [1, 2, 4, 3, 5]);
        assert_eq!(l.move_in_queue(2, Place::Nth(99), &[2, 4, 3, 5]), Some(4));
        assert_eq!(l.queued(), [1, 4, 3, 5, 2]);
        assert_eq!(l.move_in_queue(4, Place::Up, &[4, 3, 5, 2]), Some(1));
        assert_eq!(l.move_in_queue(1, Place::Top, &[4, 3, 5, 2]), None);
    }
}
