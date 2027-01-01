//! Wrong passwords slow down, and never lock. Each wrong answer for an account doubles the wait before the
//! next one is looked at: 1, 2, 4, up to 8 seconds. So a stranger can slow a sign-in, and can't shut anybody out.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

const LONGEST: Duration = Duration::from_secs(8);
/// After this long without a wrong answer, it begins again.
const FORGETS: Duration = Duration::from_secs(15 * 60);
/// Names that are remembered. More come only from somebody who tries many.
const NAMES: usize = 10_000;
/// Passwords that are looked at together, each of them costs memory and time.
const TOGETHER: usize = 4;

#[derive(Clone)]
pub struct SignIn {
    wrong: Arc<Mutex<HashMap<String, (u32, Instant)>>>,
    places: Arc<Semaphore>,
}

impl Default for SignIn {
    fn default() -> Self {
        Self {
            wrong: Arc::default(),
            places: Arc::new(Semaphore::new(TOGETHER)),
        }
    }
}

impl SignIn {
    /// How long this account waits now. It counts as wrong until `right` says otherwise, so many at once
    /// wait too.
    fn wait(&self, account: &str, now: Instant) -> Duration {
        let mut wrong = self.wrong.lock().expect("no panic while it is held");
        if wrong.len() >= NAMES {
            wrong.retain(|_, (_, at)| now.duration_since(*at) < FORGETS);
        }
        if wrong.len() >= NAMES && !wrong.contains_key(account) {
            return LONGEST;
        }
        let (times, at) = wrong.entry(account.to_owned()).or_insert((0, now));
        if now.duration_since(*at) >= FORGETS {
            *times = 0;
        }
        let wait = match *times {
            0 => Duration::ZERO,
            n => Duration::from_secs(1 << (n - 1).min(3)).min(LONGEST),
        };
        (*times, *at) = (*times + 1, now);
        wait
    }

    fn right(&self, account: &str) {
        let mut wrong = self.wrong.lock().expect("no panic while it is held");
        wrong.remove(account);
    }

    /// Runs one sign-in after its wait. `try_it` says if the password was right.
    pub async fn slowly<T, E>(
        &self,
        email: &str,
        try_it: impl Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        let account = email.trim().to_lowercase();
        tokio::time::sleep(self.wait(&account, Instant::now())).await;
        let place = self.places.acquire().await;
        let tried = try_it.await;
        drop(place);
        if tried.is_ok() {
            self.right(&account);
        }
        tried
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_wrong_one_waits_longer_and_nobody_is_locked_out() {
        let (sign_in, start) = (SignIn::default(), Instant::now());
        let waits = |account: &str, at: Instant| sign_in.wait(account, at).as_secs();
        let sam: Vec<u64> = (0..6).map(|_| waits("sam", start)).collect();
        assert_eq!(sam, [0, 1, 2, 4, 8, 8]);
        // Another account isn't slowed.
        assert_eq!(waits("lee", start), 0);
        sign_in.right("sam");
        assert_eq!(waits("sam", start), 0);
        assert_eq!(waits("sam", start), 1);
        assert_eq!(waits("sam", start + FORGETS), 0);
    }

    #[test]
    fn many_names_fill_no_memory() {
        let (sign_in, start) = (SignIn::default(), Instant::now());
        for n in 0..NAMES {
            sign_in.wait(&n.to_string(), start);
        }
        assert_eq!(sign_in.wait("one more", start), LONGEST);
        assert_eq!(sign_in.wait("one more", start + FORGETS), Duration::ZERO);
        assert!(sign_in.wrong.lock().unwrap().len() < 10);
    }
}
