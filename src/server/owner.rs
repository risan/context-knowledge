use std::sync::{Arc, Mutex, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use axum::http::StatusCode;

use crate::owner;
use crate::server::{ApiError, AppState};
use crate::store::{Store, StoreError};

pub const FREE_FAILURES: u32 = 3;
pub const BASE_DELAY: Duration = Duration::from_secs(2);
pub const MAX_DELAY: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerCheck {
    Accepted,
    Busy,
    Throttled(Duration),
    NotSet,
    Wrong,
}

#[derive(Debug, Default)]
pub struct Throttle {
    failures: u32,
    blocked_until: Option<Instant>,
}

impl Throttle {
    pub fn check(&self, now: Instant) -> Result<(), Duration> {
        match self.blocked_until {
            Some(until) if now < until => Err(until - now),
            _ => Ok(()),
        }
    }

    pub fn record_failure(&mut self, now: Instant) {
        self.failures = self.failures.saturating_add(1);
        if self.failures <= FREE_FAILURES {
            return;
        }

        let doublings = (self.failures - FREE_FAILURES - 1).min(16);
        let delay = BASE_DELAY.saturating_mul(1u32 << doublings).min(MAX_DELAY);
        self.blocked_until = Some(now + delay);
    }

    pub fn record_success(&mut self) {
        self.failures = 0;
        self.blocked_until = None;
    }
}

#[derive(Debug)]
pub struct OwnerGate {
    throttle: Mutex<Throttle>,
}

impl Default for OwnerGate {
    fn default() -> OwnerGate {
        OwnerGate::new()
    }
}

impl OwnerGate {
    pub fn new() -> OwnerGate {
        OwnerGate {
            throttle: Mutex::new(Throttle::default()),
        }
    }

    pub fn check_blocking(
        &self,
        store: &Mutex<Store>,
        password: &str,
    ) -> Result<OwnerCheck, StoreError> {
        let mut throttle = match self.throttle.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => return Ok(OwnerCheck::Busy),
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        };

        if let Err(remaining) = throttle.check(Instant::now()) {
            return Ok(OwnerCheck::Throttled(remaining));
        }

        let hash = {
            let store = store.lock().unwrap_or_else(PoisonError::into_inner);
            store.owner_password_hash()?
        };
        let Some(hash) = hash else {
            return Ok(OwnerCheck::NotSet);
        };

        if owner::verify_password(password, &hash) {
            throttle.record_success();

            Ok(OwnerCheck::Accepted)
        } else {
            throttle.record_failure(Instant::now());

            Ok(OwnerCheck::Wrong)
        }
    }

    pub async fn verify(
        self: &Arc<Self>,
        state: &AppState,
        password: Option<String>,
    ) -> Result<(), ApiError> {
        let Some(password) = password.filter(|password| !password.is_empty()) else {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "owner_password_required",
                "missing owner password",
            ));
        };

        let gate = Arc::clone(self);
        let store = Arc::clone(&state.store);
        let check = tokio::task::spawn_blocking(move || gate.check_blocking(&store, &password))
            .await
            .map_err(|error| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "store_error",
                    format!("the owner password check failed: {error}"),
                )
            })??;

        match check {
            OwnerCheck::Accepted => Ok(()),
            OwnerCheck::Busy => Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "owner_throttled",
                "another owner password check is in progress; retry in 1 s",
            )),
            OwnerCheck::Throttled(remaining) => {
                let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);

                Err(ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "owner_throttled",
                    format!("too many wrong owner passwords; retry in {seconds} s"),
                ))
            }
            OwnerCheck::NotSet => Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "owner_password_not_set",
                "no owner password is set; run ck owner set-password on the server host",
            )),
            OwnerCheck::Wrong => Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "owner_password_invalid",
                "wrong owner password",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::store::Store;

    fn gate_with(password: &str) -> (OwnerGate, Mutex<Store>) {
        let mut store = Store::open_in_memory().unwrap();
        store
            .set_owner_password_hash(&crate::owner::hash_password(password).unwrap())
            .unwrap();

        (OwnerGate::new(), Mutex::new(store))
    }

    #[test]
    fn first_three_failures_are_free() {
        let now = Instant::now();
        let mut throttle = Throttle::default();

        for failure in 1..=3 {
            assert!(throttle.check(now).is_ok(), "failure {failure}");
            throttle.record_failure(now);
        }

        assert_eq!(throttle.failures, 3);
        assert!(throttle.check(now).is_ok());
    }

    #[test]
    fn fourth_failure_blocks_2s_then_doubles_up_to_300s() {
        let delays = [2u64, 4, 8, 16, 32, 64, 128, 256, 300, 300, 300];
        let now = Instant::now();
        let mut throttle = Throttle::default();

        for failure in 1..=3 {
            throttle.record_failure(now);
            assert!(throttle.check(now).is_ok(), "failure {failure}");
        }

        for (index, delay) in delays.iter().enumerate() {
            throttle.record_failure(now);

            assert_eq!(
                throttle.check(now),
                Err(Duration::from_secs(*delay)),
                "failure {}",
                index + 4
            );
        }
    }

    #[test]
    fn blocked_check_reports_remaining_time() {
        let now = Instant::now();
        let mut throttle = Throttle::default();

        for _ in 0..4 {
            throttle.record_failure(now);
        }

        assert_eq!(
            throttle.check(now + Duration::from_millis(500)),
            Err(Duration::from_millis(1500))
        );
    }

    #[test]
    fn success_resets_the_counter() {
        let now = Instant::now();
        let mut throttle = Throttle::default();

        for _ in 0..4 {
            throttle.record_failure(now);
        }
        throttle.record_success();

        assert_eq!(throttle.failures, 0);
        assert!(throttle.check(now).is_ok());
        for failure in 1..=3 {
            throttle.record_failure(now);
            assert!(throttle.check(now).is_ok(), "failure {failure}");
        }
    }

    #[test]
    fn busy_gate_refuses_without_reading_the_store() {
        let gate = OwnerGate::new();
        let store = Mutex::new(Store::open_in_memory().unwrap());
        let guard = gate.throttle.lock().unwrap();

        assert_eq!(
            gate.check_blocking(&store, "anything").unwrap(),
            OwnerCheck::Busy
        );
        drop(guard);

        assert_eq!(
            gate.check_blocking(&store, "anything").unwrap(),
            OwnerCheck::NotSet
        );
    }

    #[test]
    fn throttled_gate_refuses_even_the_right_password() {
        let (gate, store) = gate_with("right password!");
        {
            let mut throttle = gate.throttle.lock().unwrap();
            let now = Instant::now();

            for _ in 0..4 {
                throttle.record_failure(now);
            }
        }

        match gate.check_blocking(&store, "right password!").unwrap() {
            OwnerCheck::Throttled(_) => {}
            other => panic!("expected Throttled, got {other:?}"),
        }
    }

    #[test]
    fn right_and_wrong_passwords_update_the_counter() {
        let (gate, store) = gate_with("right password!");

        assert_eq!(
            gate.check_blocking(&store, "right password!").unwrap(),
            OwnerCheck::Accepted
        );
        assert_eq!(
            gate.check_blocking(&store, "wrong password!").unwrap(),
            OwnerCheck::Wrong
        );
        assert_eq!(
            gate.check_blocking(&store, "right password!").unwrap(),
            OwnerCheck::Accepted
        );
        assert_eq!(gate.throttle.lock().unwrap().failures, 0);

        for _ in 0..4 {
            assert_eq!(
                gate.check_blocking(&store, "wrong password!").unwrap(),
                OwnerCheck::Wrong
            );
        }

        match gate.check_blocking(&store, "right password!").unwrap() {
            OwnerCheck::Throttled(_) => {}
            other => panic!("expected Throttled, got {other:?}"),
        }
    }
}
