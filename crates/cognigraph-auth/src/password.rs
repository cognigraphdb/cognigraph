//! Password hashing and verification.
//!
//! Argon2 is deliberately slow and allocates its memory parameter on every
//! call, so the work runs on Tokio's blocking pool, a bounded number of
//! calls at a time: a burst of sign-ins neither pins the async workers that
//! serve every other request nor allocates without limit. A sign-in for a
//! name with no account verifies against a dummy hash, so its answer takes
//! as long as a wrong password for a real account.

use std::sync::{Arc, LazyLock};

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};
use cognigraph_core::{CogniGraphError, Result};
use tokio::sync::Semaphore;

/// Runs blocking work, at most `permits` calls at a time. A permit is held
/// by the work itself, so a caller that gives up does not free it early.
pub(crate) struct Pool {
    permits: Arc<Semaphore>,
}

impl Pool {
    pub(crate) fn new(permits: usize) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(permits.max(1))),
        }
    }

    pub(crate) async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T> {
        let permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| CogniGraphError::BackendError("password pool closed".into()))?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work()
        })
        .await
        .map_err(|error| CogniGraphError::BackendError(format!("password work failed: {error}")))
    }
}

/// One hashing call per available core, at most four: each holds Argon2's
/// memory parameter (19 MiB by default) while it runs.
static POOL: LazyLock<Pool> = LazyLock::new(|| {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    Pool::new(cores.clamp(1, 4))
});

/// A hash of a random password, made once, for names with no account.
static DUMMY: LazyLock<String> = LazyLock::new(|| {
    hash_now(&uuid::Uuid::new_v4().to_string()).expect("hashing a random password")
});

fn auth_err(message: String) -> CogniGraphError {
    CogniGraphError::AuthError(message)
}

fn hash_now(password: &str) -> Result<String> {
    // Argon2 generates a fresh salt with the OS RNG and retains PHC parameters.
    Ok(Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|e| auth_err(format!("password hashing failed: {e}")))?
        .to_string())
}

fn matches_now(stored: &str, password: &str) -> Result<bool> {
    let parsed =
        PasswordHash::new(stored).map_err(|e| auth_err(format!("stored hash invalid: {e}")))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

/// The PHC string for a new password.
pub(crate) async fn hash(password: &str) -> Result<String> {
    let password = password.to_owned();
    POOL.run(move || hash_now(&password)).await?
}

/// Whether `password` verifies against the stored PHC string. An unparsable
/// hash is an error, not a mismatch.
pub(crate) async fn matches(stored: &str, password: &str) -> Result<bool> {
    let (stored, password) = (stored.to_owned(), password.to_owned());
    POOL.run(move || matches_now(&stored, &password)).await?
}

/// The cost of a verification without an account to verify against.
pub(crate) async fn verify_nothing(password: &str) -> Result<()> {
    let password = password.to_owned();
    POOL.run(move || matches_now(&DUMMY, &password).map(|_| ()))
        .await?
}

#[cfg(test)]
#[path = "password_tests.rs"]
mod tests;
