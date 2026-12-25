//! `NEW` of an insert is the document the statement stored, whatever becomes
//! of it before the statement answers.

use serde_json::json;

use super::meddler::{Meddler, delete, merge};

const INSERTS: [&str; 2] = [
    "INSERT {_key: \"a\", n: 1} INTO c RETURN [NEW._key, NEW._id, NEW.n]",
    "UPSERT {_key: \"a\"} INSERT {_key: \"a\", n: 1} UPDATE {n: 6} IN c \
        RETURN [NEW._key, NEW._id, NEW.n]",
];

#[tokio::test]
async fn new_is_not_the_version_somebody_wrote_after_the_insert() {
    for query in INSERTS {
        let store =
            Meddler::new("c", &[])
                .await
                .after_insert(vec![merge("c", "a", json!({"n": 5}))]);
        assert_eq!(
            store.run(query).await.unwrap(),
            [json!(["a", "c/a", 1])],
            "{query}"
        );
        assert_eq!(store.stored("c", "a", "n").await, 5);
    }
}

#[tokio::test]
async fn new_is_there_when_the_document_was_deleted_after_the_insert() {
    for query in INSERTS {
        let store = Meddler::new("c", &[])
            .await
            .after_insert(vec![delete("c", "a")]);
        assert_eq!(
            store.run(query).await.unwrap(),
            [json!(["a", "c/a", 1])],
            "{query}"
        );
        assert!(store.keys("c").await.is_empty());
    }
}
