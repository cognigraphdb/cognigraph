//! Moves the stores of an earlier format before anything opens them.
//!
//! That can take minutes, and whoever watches the server would start it again
//! and again if it answered nothing for so long. Once a store has to be moved,
//! and until the server is ready, `/health` therefore answers with the status
//! `upgrading`, and everything else with 503.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use cognigraph_core::{CogniGraphError, Result};
use cognigraph_native::{STORE_FORMAT, earlier_format, upgrade_store};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::config::Config;
use crate::error::AppError;
use crate::routes::health;
use crate::serve::{self, ServeLimits};

/// Beside the stores of tenants: the format that all of them have. Without it
/// each start would open every one of them, also those that nobody asks for.
#[cfg(feature = "enterprise")]
const FORMAT_FILE: &str = "_store_format";

/// Refuses the store of a tenant that has an earlier format. A request opens
/// it, which must not wait for a move, and neither must those of all other
/// tenants. It was put there after the stores were looked at, so the next
/// start looks at all of them again.
#[cfg(feature = "enterprise")]
pub(crate) fn refuse_earlier(path: &Path) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    // Whoever opens it is told why it cannot be read.
    let Ok(Some(version)) = earlier_format(path) else {
        return Ok(());
    };
    tracing::warn!(
        "{} has the earlier format {version} and is not opened; the next start moves it",
        path.display()
    );
    if let Some(dir) = path.parent()
        && let Err(error) = std::fs::remove_file(dir.join(FORMAT_FILE))
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("could not remove {FORMAT_FILE}: {error}");
    }
    Err(CogniGraphError::ConnectionError(format!(
        "the store of this tenant has the earlier format {version}; the server moves it to the \
         current one when it starts again, and `cognigraph store upgrade` does without that"
    )))
}

/// The stores that may have an earlier format.
pub(crate) struct Stores {
    paths: Vec<PathBuf>,
    /// The file that remembers that none has.
    format_file: Option<PathBuf>,
}

impl Stores {
    pub fn of(config: &Config) -> Self {
        #[cfg(feature = "enterprise")]
        if let Some(dir) = &config.data_dir {
            return Self::of_tenants(Path::new(dir));
        }
        let mut paths: Vec<_> = config.native_path.iter().map(PathBuf::from).collect();
        paths.retain(|path| path.is_file());
        Self {
            paths,
            format_file: None,
        }
    }

    #[cfg(feature = "enterprise")]
    fn of_tenants(dir: &Path) -> Self {
        let format_file = dir.join(FORMAT_FILE);
        let none = Self {
            paths: Vec::new(),
            format_file: None,
        };
        let known = std::fs::read_to_string(&format_file).unwrap_or_default();
        // A directory that was put back from before the upgrade may still have
        // the file. Each start opens the control store, which tells it.
        let control = earlier_format(&dir.join(crate::tenancy::CONTROL_STORE));
        if known.trim() == STORE_FORMAT.to_string() && !matches!(control, Ok(Some(_))) {
            return none;
        }
        let paths = std::fs::read_dir(dir).and_then(|entries| {
            let paths = entries.map(|entry| entry.map(|entry| entry.path()));
            paths.collect::<std::io::Result<Vec<_>>>()
        });
        let mut paths = match paths {
            Ok(paths) => paths,
            Err(error) => {
                tracing::warn!("could not list the stores in {}: {error}", dir.display());
                return none;
            }
        };
        paths.retain(|path| {
            let name = path.file_name().and_then(|name| name.to_str());
            name.is_some_and(crate::tenancy::is_store_file)
        });
        paths.sort();
        Self {
            paths,
            format_file: Some(format_file),
        }
    }

    /// Leaves the stores that have to be moved. One that cannot be opened is
    /// not among them: whoever uses it is told why.
    fn retain_earlier(&mut self) {
        let mut all_known = true;
        self.paths.retain(|path| match earlier_format(path) {
            Ok(version) => version.is_some(),
            Err(error) => {
                tracing::warn!("could not read the format of {}: {error}", path.display());
                all_known = false;
                false
            }
        });
        if !all_known {
            self.format_file = None;
        }
    }

    fn remember(&self) {
        if let Some(path) = &self.format_file
            && let Err(error) = std::fs::write(path, format!("{STORE_FORMAT}\n"))
        {
            tracing::warn!("could not write {}: {error}", path.display());
        }
    }
}

/// Answers for a server that is not ready yet.
pub(crate) struct Upgrading {
    listener: std::net::TcpListener,
    stop: oneshot::Sender<()>,
    answering: JoinHandle<()>,
}

/// Moves those of `stores` that have an earlier format. Gives `None` if there
/// is none; else what answers at `addr` until the server does.
pub(crate) async fn upgrade(
    stores: Stores,
    addr: SocketAddr,
    limits: ServeLimits,
) -> Result<Option<Upgrading>> {
    let move_store = |path: &Path| {
        #[cfg(not(feature = "enterprise"))]
        crate::edition::validate_file(path)?;
        upgrade_store(path).map(drop)
    };
    upgrade_with(stores, addr, limits, move_store).await
}

async fn upgrade_with(
    mut stores: Stores,
    addr: SocketAddr,
    limits: ServeLimits,
    move_store: impl Fn(&Path) -> Result<()> + Send + 'static,
) -> Result<Option<Upgrading>> {
    let stores = blocking(move || {
        stores.retain_earlier();
        stores
    });
    let stores = stores.await;
    if stores.paths.is_empty() {
        stores.remember();
        return Ok(None);
    }
    let upgrading = Upgrading::start(addr, limits).await?;
    let moved = blocking(move || {
        stores.paths.iter().try_for_each(|path| move_store(path))?;
        stores.remember();
        Ok(())
    });
    moved.await.map(|()| Some(upgrading))
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let done = tokio::task::spawn_blocking(work).await;
    done.unwrap_or_else(|panicked| std::panic::resume_unwind(panicked.into_panic()))
}

impl Upgrading {
    async fn start(addr: SocketAddr, limits: ServeLimits) -> Result<Self> {
        let refused = |error: std::io::Error| {
            CogniGraphError::ConnectionError(format!("cannot listen on {addr}: {error}"))
        };
        let bound = TcpListener::bind(addr).await.map_err(refused)?;
        let listener = bound.into_std().map_err(refused)?;
        let answering = listener.try_clone().and_then(TcpListener::from_std);
        let answering = answering.map_err(refused)?;
        let limits = ServeLimits {
            // An open connection must not hold up the start.
            shutdown_timeout: limits.shutdown_timeout.min(Duration::from_secs(1)),
            ..limits
        };
        let (stop, stopped) = oneshot::channel::<()>();
        let stopped = async {
            stopped.await.ok();
        };
        let told_to_stop = serve::stop_signal();
        let answering = tokio::spawn(async move {
            tokio::select! {
                _ = serve::serve(answering, answers(), limits, stopped, || async {}) => {}
                () = told_to_stop => {
                    tracing::info!("stopped; a store that was being moved is as it was");
                    std::process::exit(0);
                }
            }
        });
        Ok(Self {
            listener,
            stop,
            answering,
        })
    }

    /// Ends the answers, and gives the listener to the server.
    pub async fn finish(self) -> TcpListener {
        drop(self.stop);
        self.answering.await.expect("the answers do not panic");
        TcpListener::from_std(self.listener).expect("the listener is open")
    }
}

fn answers() -> Router {
    let not_ready = || async {
        let text = "the server is moving its stores to a new format; /health answers meanwhile";
        AppError(CogniGraphError::ConnectionError(text.into()))
    };
    Router::new()
        .route("/health", get(|| async { health::alive("upgrading") }))
        .fallback(not_ready)
}

#[cfg(test)]
#[path = "upgrading_tests.rs"]
pub(crate) mod tests;
