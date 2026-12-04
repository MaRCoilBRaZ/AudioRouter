//! Pure output registration, monotonic ID allocation, and test-tone expiry tracking.

use std::collections::HashSet;

use crate::engine::{MAX_OUTPUTS, OutputId, TestToneTarget};

/// Pure registry managing monotonic [`OutputId`] allocation, capacity limits,
/// duplicate device rejection, and insertion-ordered active entries.
#[derive(Debug)]
pub struct OutputRegistry<T> {
    next_id: u64,
    max_outputs: usize,
    pending: Vec<(OutputId, String)>,
    active: Vec<ActiveEntry<T>>,
}

#[derive(Debug)]
pub struct ActiveEntry<T> {
    pub id: OutputId,
    pub device_id: String,
    pub value: T,
}

impl<T> Default for OutputRegistry<T> {
    fn default() -> Self {
        Self::new(MAX_OUTPUTS)
    }
}

impl<T> OutputRegistry<T> {
    /// Creates an empty registry allowing at most `max_outputs` simultaneous outputs.
    pub fn new(max_outputs: usize) -> Self {
        Self {
            next_id: 0,
            max_outputs,
            pending: Vec::new(),
            active: Vec::new(),
        }
    }

    /// Reserves a fresh monotonic [`OutputId`] for `device_id` after verifying
    /// capacity and duplicate constraints across both active and pending outputs.
    pub fn reserve(&mut self, device_id: &str, display_name: &str) -> anyhow::Result<OutputId> {
        let total = self.active.len() + self.pending.len();
        if total >= self.max_outputs {
            anyhow::bail!("maximum number of outputs ({}) reached", self.max_outputs);
        }

        if self.contains_device(device_id) {
            anyhow::bail!(
                "output device \"{display_name}\" ({device_id}) is already registered in the engine"
            );
        }

        let id = OutputId(self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("output id counter exhausted"))?;
        self.pending.push((id, device_id.to_string()));
        Ok(id)
    }

    /// Cancels a pending reservation (e.g. if stream open fails); the allocated ID is never reused.
    pub fn cancel_pending(&mut self, id: OutputId) {
        if let Some(pos) = self.pending.iter().position(|(pid, _)| *pid == id) {
            self.pending.remove(pos);
        }
    }

    /// Promotes a previously reserved output into the active insertion-ordered list.
    pub fn commit_pending(&mut self, id: OutputId, value: T) -> anyhow::Result<()> {
        let pos = self
            .pending
            .iter()
            .position(|(pid, _)| *pid == id)
            .ok_or_else(|| anyhow::anyhow!("missing pending output reservation for id {}", id.0))?;
        let (_, device_id) = self.pending.remove(pos);
        self.active.push(ActiveEntry {
            id,
            device_id,
            value,
        });
        Ok(())
    }

    /// Removes an active output by [`OutputId`], preserving the order of remaining entries.
    pub fn remove(&mut self, id: OutputId) -> Option<T> {
        let pos = self.active.iter().position(|e| e.id == id)?;
        Some(self.active.remove(pos).value)
    }

    /// Returns `true` if `device_id` is currently active or pending.
    pub fn contains_device(&self, device_id: &str) -> bool {
        self.active.iter().any(|e| e.device_id == device_id)
            || self.pending.iter().any(|(_, did)| did == device_id)
    }

    /// Returns a shared reference to the active entry for `id`.
    pub fn get(&self, id: OutputId) -> Option<&T> {
        self.active
            .iter()
            .find(|e| e.id == id)
            .map(|e| &e.value)
    }

    /// Returns a mutable reference to the active entry for `id`.
    pub fn get_mut(&mut self, id: OutputId) -> Option<&mut T> {
        self.active
            .iter_mut()
            .find(|e| e.id == id)
            .map(|e| &mut e.value)
    }

    /// Iterates over active entries in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (OutputId, &str, &T)> {
        self.active
            .iter()
            .map(|e| (e.id, e.device_id.as_str(), &e.value))
    }

    /// Iterates mutably over active entries in insertion order.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (OutputId, &str, &mut T)> {
        self.active
            .iter_mut()
            .map(|e| (e.id, e.device_id.as_str(), &mut e.value))
    }

    /// Returns the number of currently active outputs.
    #[cfg(test)]
    pub fn active_len(&self) -> usize {
        self.active.len()
    }

    /// Validates a batch of device IDs up front before opening any streams.
    pub fn validate_initial_batch(device_ids: &[String], max_outputs: usize) -> anyhow::Result<()> {
        if device_ids.len() > max_outputs {
            anyhow::bail!(
                "expected 0..={max_outputs} outputs, got {}",
                device_ids.len()
            );
        }
        let mut seen = HashSet::with_capacity(device_ids.len());
        for dev_id in device_ids {
            if !seen.insert(dev_id.as_str()) {
                anyhow::bail!("duplicate output device in configuration: {dev_id}");
            }
        }
        Ok(())
    }
}

/// Pure control-side tracker for active test-tone target and optional QPC deadline.
#[derive(Debug, Default, Clone, Copy)]
pub struct TestToneTracker {
    active: Option<(TestToneTarget, Option<f64>)>,
}

impl TestToneTracker {
    /// Sets or replaces the currently active test tone.
    pub fn start(&mut self, target: TestToneTarget, now_s: f64, duration_s: Option<f64>) {
        match duration_s {
            Some(d) if !d.is_finite() || d <= 0.0 => {
                self.active = None;
            }
            Some(d) => {
                self.active = Some((target, Some(now_s + d)));
            }
            None => {
                self.active = Some((target, None));
            }
        }
    }

    /// Stops any active test tone immediately.
    pub fn stop(&mut self) {
        self.active = None;
    }

    /// Queries the currently active target at `now_s`, clearing expired finite durations.
    pub fn active_at(&mut self, now_s: f64) -> Option<TestToneTarget> {
        let (target, deadline) = self.active?;
        if let Some(exp) = deadline
            && now_s >= exp
        {
            self.active = None;
            return None;
        }
        Some(target)
    }

    /// Clears the tracked tone if it specifically targeted `id`.
    pub fn clear_if_target(&mut self, id: OutputId) -> bool {
        if matches!(self.active, Some((TestToneTarget::Output(tid), _)) if tid == id) {
            self.active = None;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_strictly_increasing_and_never_reused() {
        let mut reg = OutputRegistry::new(MAX_OUTPUTS);

        let id0 = reg.reserve("dev-a", "A").unwrap();
        reg.commit_pending(id0, "val-a").unwrap();
        let id1 = reg.reserve("dev-b", "B").unwrap();
        reg.commit_pending(id1, "val-b").unwrap();

        assert_eq!(id0, OutputId(0));
        assert_eq!(id1, OutputId(1));

        // Remove first output and cancel a pending output; IDs must still advance monotonically.
        assert_eq!(reg.remove(id0), Some("val-a"));
        let id2 = reg.reserve("dev-c", "C").unwrap();
        reg.cancel_pending(id2);
        let id3 = reg.reserve("dev-a", "A").unwrap();
        reg.commit_pending(id3, "val-a2").unwrap();

        assert_eq!(id2, OutputId(2));
        assert_eq!(id3, OutputId(3));

        let ordered_ids: Vec<OutputId> = reg.iter().map(|(id, _, _)| id).collect();
        assert_eq!(ordered_ids, vec![OutputId(1), OutputId(3)]);
    }

    #[test]
    fn rejects_duplicate_device_in_active_or_pending_state() {
        let mut reg = OutputRegistry::new(MAX_OUTPUTS);

        let id0 = reg.reserve("dev-dup", "Speaker").unwrap();
        // Duplicate while pending must fail.
        let err_pending = reg.reserve("dev-dup", "Speaker").unwrap_err();
        assert!(err_pending.to_string().contains("already registered"));

        // Duplicate while active must also fail.
        reg.commit_pending(id0, "active").unwrap();
        let err_active = reg.reserve("dev-dup", "Speaker").unwrap_err();
        assert!(err_active.to_string().contains("already registered"));

        // Removing the device allows adding it again with a fresh ID.
        reg.remove(id0).unwrap();
        let id1 = reg.reserve("dev-dup", "Speaker").unwrap();
        assert_eq!(id1, OutputId(1));
    }

    #[test]
    fn rejects_exceeding_max_outputs() {
        let mut reg = OutputRegistry::new(MAX_OUTPUTS);
        for i in 0..MAX_OUTPUTS {
            let id = reg
                .reserve(&format!("dev-{i}"), &format!("Out {i}"))
                .unwrap();
            reg.commit_pending(id, i).unwrap();
        }
        assert_eq!(reg.active_len(), MAX_OUTPUTS);

        let err = reg.reserve("dev-overflow", "Overflow").unwrap_err();
        assert!(err.to_string().contains("maximum number of outputs"));
    }

    #[test]
    fn test_tone_tracker_expires_after_duration() {
        let mut tracker = TestToneTracker::default();
        tracker.start(TestToneTarget::All, 10.0, Some(3.0));
        assert_eq!(tracker.active_at(10.0), Some(TestToneTarget::All));
        assert_eq!(tracker.active_at(12.999), Some(TestToneTarget::All));
        assert_eq!(tracker.active_at(13.0), None);
        assert_eq!(tracker.active_at(14.0), None);
    }
}
