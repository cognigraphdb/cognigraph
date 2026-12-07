//! Failed sign-in throttling.
//!
//! A sign-in is refused, without checking the password, once the same
//! account has failed `limit` times (`COGNIGRAPH_LOGIN_FAILURE_LIMIT`,
//! default [`PER_ACCOUNT_AND_SOURCE`]) from the same source address, or the
//! source has failed four times as often for any accounts, within the last
//! [`WINDOW_SECS`]; a limit of 0 switches the throttle off. Keying the account on its source keeps
//! a stranger from locking a known account out from elsewhere; the source
//! limit stops one address trying many names. A successful sign-in clears
//! that account's failures from that source. The table is bounded: expired
//! entries go first, then the stalest.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::net::IpAddr;
use std::sync::Mutex;

use crate::panic_boundary::Recover;

/// Failures of one account from one source that start the refusal, unless
/// configured otherwise.
pub(crate) const PER_ACCOUNT_AND_SOURCE: usize = 5;
/// How many times the account limit one source may fail across accounts.
const SOURCE_FACTOR: usize = 4;
#[cfg(test)]
pub(crate) const PER_SOURCE: usize = PER_ACCOUNT_AND_SOURCE * SOURCE_FACTOR;
/// How long a failure counts.
pub(crate) const WINDOW_SECS: u64 = 15 * 60;
/// Entries kept in each table.
const CAPACITY: usize = 100_000;

type Account = (String, Option<IpAddr>);

pub struct LoginThrottle {
    /// Failures of one account from one source; 0 is off.
    per_account: usize,
    per_source: usize,
    capacity: usize,
    tables: Mutex<Tables>,
}

#[derive(Default)]
struct Tables {
    accounts: HashMap<Account, VecDeque<u64>>,
    sources: HashMap<Option<IpAddr>, VecDeque<u64>>,
}

impl Default for LoginThrottle {
    fn default() -> Self {
        Self::new(PER_ACCOUNT_AND_SOURCE)
    }
}

/// Drop failures that left the window; the times are in arrival order.
fn expire(times: &mut VecDeque<u64>, now: u64) {
    while times.front().is_some_and(|at| at + WINDOW_SECS <= now) {
        times.pop_front();
    }
}

/// Seconds until `times` holds fewer than `limit` failures, if it is full.
fn wait(times: Option<&mut VecDeque<u64>>, limit: usize, now: u64) -> Option<u64> {
    let times = times?;
    expire(times, now);
    (times.len() >= limit).then(|| times[times.len() - limit] + WINDOW_SECS - now)
}

/// Record a failure at `now`, keeping `table` within `capacity` keys.
fn record<K: Hash + Eq + Clone>(
    table: &mut HashMap<K, VecDeque<u64>>,
    key: &K,
    now: u64,
    capacity: usize,
) {
    if !table.contains_key(key) && table.len() >= capacity {
        table.retain(|_, times| {
            expire(times, now);
            !times.is_empty()
        });
        if table.len() >= capacity
            && let Some(stalest) = table
                .iter()
                .min_by_key(|(_, times)| times.back().copied().unwrap_or(0))
                .map(|(key, _)| key.clone())
        {
            table.remove(&stalest);
        }
    }
    table.entry(key.clone()).or_default().push_back(now);
}

impl LoginThrottle {
    /// A throttle that refuses after `limit` failures of an account from
    /// one source; 0 switches it off.
    pub(crate) fn new(limit: usize) -> Self {
        Self::sized(limit, CAPACITY)
    }

    fn sized(limit: usize, capacity: usize) -> Self {
        Self {
            per_account: limit,
            per_source: limit.saturating_mul(SOURCE_FACTOR),
            capacity: capacity.max(1),
            tables: Mutex::new(Tables::default()),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self::sized(PER_ACCOUNT_AND_SOURCE, capacity)
    }

    /// Seconds to wait before `account` may try again from `source`, or
    /// `None` when the attempt may go ahead.
    pub(crate) fn refused(&self, account: &str, source: Option<IpAddr>, now: u64) -> Option<u64> {
        if self.per_account == 0 {
            return None;
        }
        let mut tables = self.tables.lock().recover();
        let key = (account.to_owned(), source);
        let by_account = wait(tables.accounts.get_mut(&key), self.per_account, now);
        let by_source = wait(tables.sources.get_mut(&source), self.per_source, now);
        by_account.max(by_source)
    }

    pub(crate) fn failed(&self, account: &str, source: Option<IpAddr>, now: u64) {
        if self.per_account == 0 {
            return;
        }
        let mut tables = self.tables.lock().recover();
        let tables = &mut *tables;
        record(
            &mut tables.accounts,
            &(account.to_owned(), source),
            now,
            self.capacity,
        );
        record(&mut tables.sources, &source, now, self.capacity);
    }

    pub(crate) fn succeeded(&self, account: &str, source: Option<IpAddr>) {
        self.tables
            .lock()
            .recover()
            .accounts
            .remove(&(account.to_owned(), source));
    }

    #[cfg(test)]
    fn source_failures(&self, source: Option<IpAddr>, now: u64) -> usize {
        let mut tables = self.tables.lock().recover();
        tables.sources.get_mut(&source).map_or(0, |times| {
            expire(times, now);
            times.len()
        })
    }

    #[cfg(test)]
    fn sizes(&self) -> (usize, usize) {
        let tables = self.tables.lock().recover();
        (tables.accounts.len(), tables.sources.len())
    }
}

#[cfg(test)]
#[path = "login_throttle_tests.rs"]
mod tests;
