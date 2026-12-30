//! A server that has to move stores says so until it is ready, moves every
//! store that it would open later, and looks at them once.

use std::sync::mpsc;

#[cfg(feature = "enterprise")]
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use redb::{Database, TableDefinition};
use serde_json::Value;

use super::*;

const LIMITS: ServeLimits = ServeLimits {
    header_read_timeout: Duration::from_secs(10),
    send_timeout: Duration::from_secs(10),
    max_connections: 100,
    shutdown_timeout: Duration::from_secs(10),
};

/// A store as format 3 has it, with one document that has a vector.
pub(crate) fn earlier_store(path: &Path) {
    earlier_store_of(path, "docs");
}

fn earlier_store_of(path: &Path, collection: &str) {
    drop(NativeBackend::open(path).unwrap());
    let store = Database::open(path).unwrap();
    let txn = store.begin_write().unwrap();
    {
        let meta = TableDefinition::<&str, u32>::new("meta");
        let mut meta = txn.open_table(meta).unwrap();
        meta.insert("schema_version", 3).unwrap();
        let documents = TableDefinition::<&str, &str>::new("documents");
        let mut documents = txn.open_table(documents).unwrap();
        let row = format!("{collection}\0d");
        documents
            .insert(row.as_str(), r#"{"_key":"d","embedding":[0.5,2]}"#)
            .unwrap();
        let collections = TableDefinition::<&str, u8>::new("collections");
        let mut collections = txn.open_table(collections).unwrap();
        collections.insert(collection, 0).unwrap();
        collections.insert("side_views", 0).unwrap();
    }
    let vectors = TableDefinition::<&str, &[u8]>::new("vectors");
    assert!(txn.delete_table(vectors).unwrap());
    txn.commit().unwrap();
}

fn one(path: &Path) -> Stores {
    Stores {
        paths: vec![path.to_path_buf()],
        format_file: None,
    }
}

/// An address that nothing listens on.
fn free_address() -> SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap()
}

async fn answer(addr: SocketAddr, path: &str) -> (u16, Value) {
    let response = reqwest::get(format!("http://{addr}{path}")).await.unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap())
}

async fn assert_upgrading(addr: SocketAddr) {
    let (status, health) = answer(addr, "/health").await;
    assert_eq!((status, &health["status"]), (200, &"upgrading".into()));
    assert_eq!(health["version"], env!("CARGO_PKG_VERSION"));
    for path in ["/", "/health/database", "/metrics", "/api/documents/docs/d"] {
        let (status, body) = answer(addr, path).await;
        assert_eq!(status, 503, "{path}");
        let error = body["error"].as_str().unwrap();
        assert!(error.contains("new format"), "{path}: {error}");
    }
}

#[tokio::test]
async fn a_server_says_that_it_moves_a_store_until_it_is_ready() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.redb");
    earlier_store(&path);
    let addr = free_address();
    let (started, has_started) = mpsc::channel();
    let (go_on, may_go_on) = mpsc::channel::<()>();
    let move_store = move |path: &Path| {
        started.send(()).unwrap();
        may_go_on.recv().unwrap();
        upgrade_store(path).map(drop)
    };
    let upgrading = tokio::spawn(upgrade_with(one(&path), addr, LIMITS, move_store));
    blocking(move || has_started.recv().unwrap()).await;
    assert_upgrading(addr).await;
    assert_eq!(earlier_format(&path).unwrap(), Some(3));

    go_on.send(()).unwrap();
    let upgrading = upgrading.await.unwrap().unwrap().expect("a store is moved");
    assert_eq!(earlier_format(&path).unwrap(), None);
    // It still has to open its stores.
    assert_upgrading(addr).await;

    let listener = upgrading.finish().await;
    assert_eq!(listener.local_addr().unwrap(), addr);
    let ready = Router::new().route("/health", get(|| async { health::alive("ok") }));
    let (stop, stopped) = oneshot::channel::<()>();
    let served = tokio::spawn(serve::serve(
        listener,
        ready,
        LIMITS,
        async { stopped.await.unwrap() },
        || async {},
    ));
    assert_eq!(answer(addr, "/health").await.1["status"], "ok");
    stop.send(()).unwrap();
    served.await.unwrap();
}

#[tokio::test]
async fn a_server_with_nothing_to_move_does_not_listen_early() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.redb");
    drop(NativeBackend::open(&path).unwrap());
    let nothing = |_: &Path| panic!("nothing is moved");
    // No one could listen on it twice.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = taken.local_addr().unwrap();
    let upgraded = upgrade_with(one(&path), addr, LIMITS, nothing).await;
    assert!(upgraded.unwrap().is_none());
    // What cannot be opened is left to whoever opens it.
    std::fs::write(&path, "no store").unwrap();
    let upgraded = upgrade_with(one(&path), addr, LIMITS, nothing).await;
    assert!(upgraded.unwrap().is_none());
}

#[tokio::test]
async fn a_move_that_fails_stops_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.redb");
    earlier_store(&path);
    let full = |_: &Path| Err(CogniGraphError::BackendError("no space left".into()));
    let failed = upgrade_with(one(&path), free_address(), LIMITS, full).await;
    assert!(failed.err().unwrap().to_string().contains("no space left"));

    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = taken.local_addr().unwrap();
    let failed = upgrade(one(&path), addr, LIMITS).await.err().unwrap();
    assert!(failed.to_string().contains(&addr.to_string()), "{failed}");
    assert_eq!(earlier_format(&path).unwrap(), Some(3), "not begun");
}

/// The Enterprise build of the version before still opens it.
#[cfg(not(feature = "enterprise"))]
#[tokio::test]
async fn a_store_that_this_edition_cannot_use_is_not_moved() {
    let dir = tempfile::tempdir().unwrap();
    for collection in ["side_views", "_cognigraph_jobs"] {
        let path = dir.path().join(format!("{collection}.redb"));
        earlier_store_of(&path, collection);
        let refused = upgrade(one(&path), free_address(), LIMITS).await;
        let error = refused.err().expect(collection).to_string();
        assert!(error.contains("Enterprise build"), "{error}");
        assert_eq!(earlier_format(&path).unwrap(), Some(3), "{collection}");
    }
    // Without documents such a collection is no hindrance.
    let path = dir.path().join("store.redb");
    earlier_store(&path);
    let upgrading = upgrade(one(&path), free_address(), LIMITS).await.unwrap();
    drop(upgrading.expect("it is moved").finish().await);
    assert_eq!(earlier_format(&path).unwrap(), None);
}

/// All stores are noted as moved, and then files from before come back.
#[cfg(feature = "enterprise")]
#[tokio::test]
async fn a_store_that_is_put_back_is_moved_by_a_start_and_not_by_a_request() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let note = || std::fs::write(path(FORMAT_FILE), format!("{STORE_FORMAT}\n")).unwrap();
    let start = async || {
        let stores = Stores::of_tenants(dir.path());
        let upgrading = upgrade(stores, free_address(), LIMITS).await.unwrap();
        match upgrading {
            Some(upgrading) => drop(upgrading.finish().await),
            None => return false,
        }
        true
    };
    drop(NativeBackend::open(path(crate::tenancy::CONTROL_STORE)).unwrap());
    earlier_store(&path("acme.redb"));
    note();
    assert!(!start().await, "no start looks at every store");

    let refused = refuse_earlier(&path("acme.redb")).unwrap_err();
    assert!(matches!(refused, CogniGraphError::ConnectionError(_)));
    let refused = refused.to_string();
    assert!(refused.contains("format 3"), "{refused}");
    assert!(refused.contains("cognigraph store upgrade"), "{refused}");
    assert_eq!(earlier_format(&path("acme.redb")).unwrap(), Some(3));
    // The next start does look, and moves it.
    assert!(!path(FORMAT_FILE).exists());
    assert!(start().await);
    refuse_earlier(&path("acme.redb")).unwrap();
    assert!(path(FORMAT_FILE).exists());

    // The control store is opened by each start, and tells of the others.
    for name in ["beta.redb", crate::tenancy::CONTROL_STORE] {
        let _ = std::fs::remove_file(path(name));
        earlier_store(&path(name));
    }
    assert!(start().await);
    for name in ["beta.redb", crate::tenancy::CONTROL_STORE] {
        assert_eq!(earlier_format(&path(name)).unwrap(), None, "{name}");
    }

    // A tenant without a store gets one, and a broken one says so when opened.
    note();
    refuse_earlier(&path("new.redb")).unwrap();
    std::fs::write(path("broken.redb"), "no store").unwrap();
    refuse_earlier(&path("broken.redb")).unwrap();
    assert!(path(FORMAT_FILE).exists());
}

#[cfg(feature = "enterprise")]
#[test]
fn stores_that_cannot_be_listed_are_not_noted_as_moved() {
    let dir = tempfile::tempdir().unwrap();
    let stores = Stores::of_tenants(&dir.path().join("absent"));
    assert!(stores.paths.is_empty() && stores.format_file.is_none());
}

#[cfg(feature = "enterprise")]
#[tokio::test]
async fn the_stores_of_all_tenants_are_moved_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    for name in ["acme.redb", "beta-2.redb", "_control.redb"] {
        earlier_store(&path(name));
    }
    drop(NativeBackend::open(path("current.redb")).unwrap());
    std::fs::write(path("broken.redb"), "no store").unwrap();
    for other in [
        "acme.redb.old",
        "Gamma.redb",
        "acme.quarantined.redb",
        "x.redb.1.vectors",
    ] {
        std::fs::write(path(other), "another file").unwrap();
    }
    let upgrade = || upgrade(Stores::of_tenants(dir.path()), free_address(), LIMITS);
    let upgrading = upgrade().await.unwrap().expect("stores are moved");
    drop(upgrading.finish().await);
    for name in ["acme.redb", "beta-2.redb", "_control.redb"] {
        assert_eq!(earlier_format(&path(name)).unwrap(), None, "{name}");
        let store = NativeBackend::open(path(name)).unwrap();
        let doc = store.get_document("docs", "d").await.unwrap().unwrap();
        assert_eq!(doc["_vector"]["dimension"], 2, "{name}");
    }

    // One of them is not known yet, so all are looked at again.
    assert!(!path(FORMAT_FILE).exists());
    std::fs::remove_file(path("broken.redb")).unwrap();
    assert!(upgrade().await.unwrap().is_none());
    assert!(path(FORMAT_FILE).exists());
    assert!(Stores::of_tenants(dir.path()).paths.is_empty());

    // The next format is another one.
    std::fs::write(path(FORMAT_FILE), "3").unwrap();
    assert_eq!(Stores::of_tenants(dir.path()).paths.len(), 4);
}
