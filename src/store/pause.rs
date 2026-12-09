//! Provider pauses after an out-of-credit answer (HTTP 402), kept in server
//! memory: a restart forgets them, and the next 402 pauses again.

use std::collections::{BTreeMap, HashMap};

use jiff::{SignedDuration, Timestamp};

use crate::api::ProviderPauseView;

const WAIT_MINUTES: [i64; 5] = [5, 10, 20, 40, 60];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pause {
    level: usize,
    since: Timestamp,
    next_try: Timestamp,
}

impl Pause {
    fn at_level(level: usize, now: Timestamp) -> Pause {
        Pause {
            level,
            since: now,
            next_try: now + SignedDuration::from_mins(WAIT_MINUTES[level]),
        }
    }

    /// Only a step claimed once the wait was over tells something new about
    /// the balance; an unknown claim time counts as before.
    fn claimed_after_the_wait(&self, claimed_at: Option<Timestamp>) -> bool {
        claimed_at.is_some_and(|claimed_at| claimed_at >= self.next_try)
    }
}

#[derive(Debug, Default)]
pub struct ProviderPauses {
    pauses: BTreeMap<String, Pause>,
    /// Claim time per lease, for every step claimed through this store.
    claims: HashMap<String, Timestamp>,
}

impl ProviderPauses {
    /// A step answered HTTP 402: starts a pause, or makes it longer when the
    /// step was claimed after the current wait.
    pub fn out_of_credit(&mut self, provider: &str, claimed_at: Option<Timestamp>, now: Timestamp) {
        let next = match self.pauses.get(provider) {
            None => Pause::at_level(0, now),
            Some(pause) if pause.claimed_after_the_wait(claimed_at) => {
                Pause::at_level((pause.level + 1).min(WAIT_MINUTES.len() - 1), now)
            }
            Some(_) => return,
        };
        self.pauses.insert(provider.to_string(), next);
    }

    /// The provider returned a completed HTTP success: a step claimed after the
    /// wait clears the pause.
    pub fn answered(&mut self, provider: &str, claimed_at: Option<Timestamp>) {
        let clears = self
            .pauses
            .get(provider)
            .is_some_and(|pause| pause.claimed_after_the_wait(claimed_at));
        if clears {
            self.pauses.remove(provider);
        }
    }

    pub fn is_paused(&self, provider: &str, now: Timestamp) -> bool {
        self.pauses
            .get(provider)
            .is_some_and(|pause| now < pause.next_try)
    }

    pub fn next_try(&self, provider: &str) -> Option<Timestamp> {
        self.pauses.get(provider).map(|pause| pause.next_try)
    }

    pub fn record_claim(&mut self, lease: &str, now: Timestamp) {
        self.claims.insert(lease.to_string(), now);
    }

    pub fn claimed_at(&self, lease: &str) -> Option<Timestamp> {
        self.claims.get(lease).copied()
    }

    pub fn forget(&mut self, lease: &str) {
        self.claims.remove(lease);
    }

    /// Drops claim times older than `max_age`: their leases have expired.
    pub fn prune(&mut self, now: Timestamp, max_age: SignedDuration) {
        self.claims
            .retain(|_, claimed_at| *claimed_at + max_age >= now);
    }

    pub fn views(&self) -> Vec<ProviderPauseView> {
        self.pauses
            .iter()
            .map(|(provider, pause)| ProviderPauseView {
                provider: provider.clone(),
                reason: "out_of_credit".to_string(),
                since: pause.since,
                next_try_at: pause.next_try,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};

    use super::*;

    const START: &str = "2026-12-09T10:00:00Z";

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn plus(time: Timestamp, minutes: i64) -> Timestamp {
        time + SignedDuration::from_mins(minutes)
    }

    fn next_try(pauses: &ProviderPauses, provider: &str) -> Option<Timestamp> {
        pauses
            .views()
            .into_iter()
            .find(|view| view.provider == provider)
            .map(|view| view.next_try_at)
    }

    #[test]
    fn waits_run_5_10_20_40_60_60() {
        let mut pauses = ProviderPauses::default();
        let mut now = at(START);
        pauses.out_of_credit("fake", Some(now), now);
        let mut waits = Vec::new();
        for _ in 0..6 {
            let next = next_try(&pauses, "fake").unwrap();
            waits.push(next.duration_since(now).as_secs() / 60);
            assert!(pauses.is_paused("fake", plus(next, -1)));
            assert!(!pauses.is_paused("fake", next));
            now = next;
            pauses.out_of_credit("fake", Some(now), now);
        }

        assert_eq!(waits, vec![5, 10, 20, 40, 60, 60]);
        assert!(!pauses.is_paused("other", now));
    }

    #[test]
    fn reports_from_steps_claimed_before_the_pause_change_nothing() {
        let mut pauses = ProviderPauses::default();
        let claimed = plus(at(START), -1);

        for minute in 0..3 {
            pauses.out_of_credit("fake", Some(claimed), plus(at(START), minute));
        }

        assert_eq!(next_try(&pauses, "fake"), Some(plus(at(START), 5)));
    }

    #[test]
    fn success_after_the_wait_clears_and_resets() {
        let mut pauses = ProviderPauses::default();
        pauses.out_of_credit("fake", Some(at(START)), at(START));
        pauses.out_of_credit("fake", Some(plus(at(START), 5)), plus(at(START), 5));
        assert_eq!(next_try(&pauses, "fake"), Some(plus(at(START), 15)));

        pauses.answered("fake", Some(plus(at(START), 15)));

        assert!(pauses.views().is_empty());
        pauses.out_of_credit("fake", Some(plus(at(START), 20)), plus(at(START), 20));
        assert_eq!(next_try(&pauses, "fake"), Some(plus(at(START), 25)));
    }

    #[test]
    fn success_from_before_the_pause_keeps_it() {
        let mut pauses = ProviderPauses::default();
        pauses.out_of_credit("fake", Some(at(START)), at(START));

        pauses.answered("fake", Some(plus(at(START), -1)));
        pauses.answered("fake", Some(plus(at(START), 1)));

        assert_eq!(next_try(&pauses, "fake"), Some(plus(at(START), 5)));
    }

    #[test]
    fn unknown_claim_time_counts_as_before() {
        let mut pauses = ProviderPauses::default();
        pauses.out_of_credit("fake", None, at(START));
        assert_eq!(next_try(&pauses, "fake"), Some(plus(at(START), 5)));

        pauses.out_of_credit("fake", None, plus(at(START), 6));
        pauses.answered("fake", None);

        assert_eq!(next_try(&pauses, "fake"), Some(plus(at(START), 5)));
    }

    #[test]
    fn claim_times_are_pruned_after_twice_the_step_timeout() {
        let mut pauses = ProviderPauses::default();
        pauses.record_claim("l1", at(START));
        pauses.record_claim("l2", plus(at(START), 1));
        let max_age = SignedDuration::from_secs(120);

        pauses.prune(at(START) + SignedDuration::from_secs(120), max_age);
        assert_eq!(pauses.claimed_at("l1"), Some(at(START)));

        pauses.prune(at(START) + SignedDuration::from_secs(121), max_age);
        assert_eq!(pauses.claimed_at("l1"), None);
        assert_eq!(pauses.claimed_at("l2"), Some(plus(at(START), 1)));

        pauses.forget("l2");
        assert_eq!(pauses.claimed_at("l2"), None);
    }

    #[test]
    fn views_name_the_reason_and_times() {
        let mut pauses = ProviderPauses::default();
        pauses.out_of_credit("fake", Some(at(START)), at(START));

        let views = pauses.views();

        assert_eq!(views.len(), 1);
        assert_eq!(views[0].provider, "fake");
        assert_eq!(views[0].reason, "out_of_credit");
        assert_eq!(views[0].since, at(START));
        assert_eq!(views[0].next_try_at, plus(at(START), 5));
    }
}
