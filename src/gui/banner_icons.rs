use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::gui::atlas::BANNER_ICON_SLOTS;

/// Bakes handed out per frame, so a chest of new icons doesn't stutter.
const BAKES_PER_FRAME: usize = 4;

#[derive(Default)]
struct Icons {
    slots: HashMap<String, usize>,
    /// Per slot: its key, whether its pixels are in, and the frame it was last asked for.
    keys: Vec<String>,
    ready: Vec<bool>,
    used: Vec<u64>,
    pending: Vec<(usize, String)>,
    edge: u32,
    frame: u64,
}

impl Icons {
    fn request(&mut self, key: &str, edge: u32) {
        if self.edge != edge {
            self.edge = edge;
            self.slots.clear();
            self.keys.clear();
            self.ready.clear();
            self.used.clear();
            self.pending.clear();
        }

        if let Some(&slot) = self.slots.get(key) {
            self.used[slot] = self.frame;
            return;
        }

        let slot = if self.keys.len() < BANNER_ICON_SLOTS {
            self.keys.push(String::new());
            self.ready.push(false);
            self.used.push(0);
            self.keys.len() - 1
        } else {
            // The least recently asked-for slot, never one drawn this frame.
            let Some(slot) = (0..self.used.len())
                .filter(|&s| self.used[s] < self.frame)
                .min_by_key(|&s| self.used[s])
            else {
                return;
            };
            self.slots.remove(&self.keys[slot]);
            self.pending.retain(|(s, _)| *s != slot);
            slot
        };
        self.slots.insert(key.to_string(), slot);
        self.keys[slot] = key.to_string();
        self.ready[slot] = false;
        self.used[slot] = self.frame;
        self.pending.push((slot, key.to_string()));
    }

    fn slot(&self, key: &str) -> Option<usize> {
        let slot = *self.slots.get(key)?;
        self.ready[slot].then_some(slot)
    }

    /// Ends the frame and hands out the next few bakes.
    fn take_pending(&mut self) -> Vec<(usize, String)> {
        self.frame += 1;
        let n = self.pending.len().min(BAKES_PER_FRAME);
        self.pending.drain(..n).collect()
    }

    /// A bake lands only if its slot still holds the key it was baked for.
    fn mark_ready(&mut self, slot: usize, key: &str) {
        if self.keys.get(slot).is_some_and(|k| k == key) {
            self.ready[slot] = true;
        }
    }
}

static ICONS: OnceLock<Mutex<Icons>> = OnceLock::new();

fn icons() -> MutexGuard<'static, Icons> {
    match ICONS.get_or_init(Default::default).lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub fn request(key: &str, edge: u32) {
    icons().request(key, edge);
}

pub fn slot(key: &str) -> Option<usize> {
    icons().slot(key)
}

pub fn take_pending() -> (u32, Vec<(usize, String)>) {
    let mut icons = icons();
    (icons.edge, icons.take_pending())
}

pub fn mark_ready(slot: usize, key: &str) {
    icons().mark_ready(slot, key);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_claims_one_slot_and_answers_once_baked() {
        let mut icons = Icons::default();
        icons.request("red_banner!creeper.15", 16);
        icons.request("red_banner!creeper.15", 16);
        assert_eq!(icons.slots.len(), 1);
        assert_eq!(icons.pending.len(), 1);

        assert_eq!(icons.slot("red_banner!creeper.15"), None);
        icons.ready[0] = true;
        assert_eq!(icons.slot("red_banner!creeper.15"), Some(0));
    }

    #[test]
    fn a_full_block_evicts_the_oldest_but_never_this_frames() {
        let mut icons = Icons::default();
        for i in 0..BANNER_ICON_SLOTS + 4 {
            icons.request(&format!("white_banner!border.{i:02}"), 16);
        }
        // All asked for in one frame: none of them is evicted.
        assert_eq!(icons.slots.len(), BANNER_ICON_SLOTS);
        assert_eq!(icons.pending.len(), BANNER_ICON_SLOTS);

        icons.take_pending();
        icons.request("white_banner!border.01", 16);
        icons.request("new", 16);
        assert_eq!(icons.slots.len(), BANNER_ICON_SLOTS);
        assert!(icons.slots.contains_key("white_banner!border.01"));
        assert!(!icons.slots.contains_key("white_banner!border.00"));
        assert_eq!(icons.slots["new"], 0);
    }

    #[test]
    fn a_reused_slot_never_shows_the_old_keys_icon() {
        let mut icons = Icons::default();
        for i in 0..BANNER_ICON_SLOTS {
            icons.request(&format!("k{i}"), 16);
        }
        let first = icons.take_pending();
        assert_eq!(first.len(), BAKES_PER_FRAME);
        assert_eq!(first[0], (0, "k0".to_string()));

        // k0's bake is in flight when its slot goes to another key.
        icons.request("other", 16);
        icons.mark_ready(0, "k0");
        assert_eq!(icons.slot("other"), None);
        assert_eq!(icons.slot("k0"), None);

        // k0 is gone from the queue too; "other" bakes into slot 0.
        let mut queued = Vec::new();
        loop {
            let batch = icons.take_pending();
            if batch.is_empty() {
                break;
            }
            queued.extend(batch);
        }
        assert!(queued.iter().all(|(_, k)| k != "k0"));
        assert!(queued.contains(&(0, "other".to_string())));
        icons.mark_ready(0, "other");
        assert_eq!(icons.slot("other"), Some(0));
    }

    #[test]
    fn a_scale_change_rebakes_the_block() {
        let mut icons = Icons::default();
        icons.request("red_banner!creeper.15", 16);
        icons.ready[0] = true;
        assert_eq!(icons.slot("red_banner!creeper.15"), Some(0));

        icons.request("red_banner!creeper.15", 32);
        assert_eq!(icons.slot("red_banner!creeper.15"), None);
        assert_eq!(icons.pending.len(), 1);
    }
}
