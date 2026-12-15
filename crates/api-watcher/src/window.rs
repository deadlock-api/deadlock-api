/// A count that fades exponentially with time constant `tau_ms`: recent requests weigh most, and
/// one that stops sending drops out without bookkeeping per time slot.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Decayed {
    value: f64,
    at_ms: u64,
}

impl Decayed {
    pub(crate) fn add(&mut self, now_ms: u64, amount: f64, tau_ms: u64) {
        self.value = self.get(now_ms, tau_ms) + amount;
        self.at_ms = self.at_ms.max(now_ms);
    }

    pub(crate) fn get(&self, now_ms: u64, tau_ms: u64) -> f64 {
        let elapsed = now_ms.saturating_sub(self.at_ms);
        if elapsed == 0 || tau_ms == 0 {
            return self.value;
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "durations far below 2^52 ms are exact"
        )]
        let decay = (-(elapsed as f64) / tau_ms as f64).exp();
        self.value * decay
    }
}

/// Slots of a [`SlidingSum`]: the sum covers between `period - period/SLOTS` and `period`.
const SLOTS: u64 = 60;

/// The total added within the last `period_ms`, in [`SLOTS`] slots.
#[derive(Debug, Clone)]
pub(crate) struct SlidingSum {
    slot_ms: u64,
    slots: Vec<u64>,
    /// The absolute slot (`time / slot_ms`) the newest addition went into.
    head: u64,
    total: u64,
}

impl SlidingSum {
    pub(crate) fn new(period_ms: u64) -> Self {
        Self {
            slot_ms: period_ms.div_ceil(SLOTS).max(1),
            slots: vec![0; usize::try_from(SLOTS).unwrap_or(60)],
            head: 0,
            total: 0,
        }
    }

    /// Drops the slots that fell out of the window by `now_ms`.
    fn advance(&mut self, now_ms: u64) {
        let slot = now_ms.checked_div(self.slot_ms).unwrap_or(0);
        if slot <= self.head {
            return;
        }
        let passed = slot.saturating_sub(self.head).min(SLOTS);
        for step in 1..=passed {
            let index = self.head.saturating_add(step) % SLOTS;
            if let Some(old) = usize::try_from(index)
                .ok()
                .and_then(|i| self.slots.get_mut(i))
            {
                self.total = self.total.saturating_sub(*old);
                *old = 0;
            }
        }
        self.head = slot;
    }

    pub(crate) fn add(&mut self, now_ms: u64, amount: u64) {
        self.advance(now_ms);
        let index = (now_ms.checked_div(self.slot_ms).unwrap_or(0)).max(self.head) % SLOTS;
        if let Some(slot) = usize::try_from(index)
            .ok()
            .and_then(|i| self.slots.get_mut(i))
        {
            *slot = slot.saturating_add(amount);
            self.total = self.total.saturating_add(amount);
        }
    }

    pub(crate) fn sum(&mut self, now_ms: u64) -> u64 {
        self.advance(now_ms);
        self.total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decays() {
        let mut d = Decayed::default();
        d.add(0, 10.0, 1000);
        assert!((d.get(0, 1000) - 10.0).abs() < 1e-9);
        assert!((d.get(1000, 1000) - 10.0 / core::f64::consts::E).abs() < 1e-9);
        d.add(1000, 1.0, 1000);
        assert!((d.get(1000, 1000) - (10.0 / core::f64::consts::E + 1.0)).abs() < 1e-9);
    }

    #[test]
    fn sliding_sum_forgets_old_slots() {
        let mut s = SlidingSum::new(60_000);
        s.add(0, 5);
        s.add(30_000, 7);
        assert_eq!(s.sum(30_000), 12);
        assert_eq!(s.sum(60_500), 7);
        assert_eq!(s.sum(90_500), 0);
        s.add(500_000, 3);
        assert_eq!(s.sum(500_000), 3);
        // A late event (from another replica's clock) lands in the newest slot.
        s.add(499_000, 1);
        assert_eq!(s.sum(500_000), 4);
    }
}
