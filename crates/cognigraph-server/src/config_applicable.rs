//! Settings that cannot take effect in the configured mode.
//!
//! Each is refused rather than ignored: the operator wrote the control down
//! and would otherwise run without it. The configuration guide lists the
//! combinations that are accepted although they change nothing, and why.

use cognigraph_cache::CacheStore;
use cognigraph_core::settings::SettingError;
use cognigraph_native::{StorageMode, VectorMode};

use super::Config;

fn refusal(name: &str, problem: impl Into<String>) -> SettingError {
    SettingError {
        name: name.to_owned(),
        problem: problem.into(),
    }
}

impl Config {
    /// A refusal for each setting that is set (`set` answers for a name
    /// with a nonempty value) but has no effect with the rest of the
    /// configuration.
    pub(super) fn inapplicable(&self, set: &dyn Fn(&str) -> bool) -> Vec<SettingError> {
        let mut found = Vec::new();
        let persistent = self.native_path.is_some() || self.data_dir.is_some();

        if !persistent {
            for name in [
                "COGNIGRAPH_STORAGE_MODE",
                "COGNIGRAPH_VECTOR_MODE",
                "COGNIGRAPH_CACHE_BYTES",
                "COGNIGRAPH_PAGE_CACHE_BYTES",
            ] {
                if set(name) {
                    found.push(refusal(
                        name,
                        "has no effect: the store is in memory because neither \
                         COGNIGRAPH_NATIVE_PATH nor COGNIGRAPH_DATA_DIR is set",
                    ));
                }
            }
        } else if self.storage_mode == StorageMode::Paged && self.vector_mode != VectorMode::Sidecar
        {
            // The store refuses this when it opens; refused here, it stops the
            // start before any store is opened, tenant stores included.
            found.push(refusal(
                "COGNIGRAPH_STORAGE_MODE",
                "paged requires COGNIGRAPH_VECTOR_MODE=sidecar (the vector mode defaults \
                 to embedded): paged storage keeps no vectors in the store",
            ));
        } else if set("COGNIGRAPH_CACHE_BYTES") && self.storage_mode != StorageMode::Paged {
            found.push(refusal(
                "COGNIGRAPH_CACHE_BYTES",
                "has no effect: only paged storage (COGNIGRAPH_STORAGE_MODE=paged) \
                 keeps a document cache",
            ));
        }

        // A Community build refuses the data directory itself, which settles
        // both of the next two.
        #[cfg(feature = "enterprise")]
        if self.native_path.is_some() && self.data_dir.is_some() {
            found.push(refusal(
                "COGNIGRAPH_NATIVE_PATH",
                "cannot be used with COGNIGRAPH_DATA_DIR, which takes its place; set one \
                 storage root (with the container image, which sets a store path, clear it \
                 with COGNIGRAPH_NATIVE_PATH= )",
            ));
        }

        #[cfg(feature = "enterprise")]
        if self.data_dir.is_some() && self.query_cache.backend == CacheStore::Persistent {
            found.push(refusal(
                "COGNIGRAPH_QUERY_CACHE_BACKEND",
                "persistent has no effect with COGNIGRAPH_DATA_DIR: each tenant's query \
                 cache is kept in memory",
            ));
        }

        if self.query_cache.backend == CacheStore::Memory && self.query_cache.path.is_some() {
            found.push(refusal(
                "COGNIGRAPH_QUERY_CACHE_PATH",
                "has no effect: only COGNIGRAPH_QUERY_CACHE_BACKEND=persistent uses a file",
            ));
        }

        if set("COGNIGRAPH_JWT_TTL_SECS") && self.jwt_secret.is_none() {
            found.push(refusal(
                "COGNIGRAPH_JWT_TTL_SECS",
                "has no effect: sessions are issued only when COGNIGRAPH_JWT_SECRET is set",
            ));
        }

        #[cfg(feature = "enterprise")]
        if self.data_dir.is_none() {
            for name in [
                "COGNIGRAPH_MAX_OPEN_TENANT_STORES",
                "COGNIGRAPH_TENANT_STORE_IDLE_SECS",
            ] {
                if set(name) {
                    found.push(refusal(
                        name,
                        "has no effect: tenant stores exist only in multi-tenant mode \
                         (COGNIGRAPH_DATA_DIR)",
                    ));
                }
            }
        }

        #[cfg(not(feature = "enterprise"))]
        for name in super::names::SERVER_ENTERPRISE {
            if set(name) {
                found.push(refusal(
                    name,
                    "enterprise_feature_required: this Community build does not read it",
                ));
            }
        }

        found
    }
}
