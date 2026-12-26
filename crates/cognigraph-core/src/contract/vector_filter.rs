//! A vector search takes its nearest from the documents that pass its filter.

use serde_json::{Value, json};

use crate::{
    CollectionType, FieldPredicate, GraphBackend, PredicateOp, SearchHit, VectorSearchOpts,
};

fn field(path: &str, op: PredicateOp, value: Value) -> FieldPredicate {
    FieldPredicate {
        path: path.split('.').map(str::to_string).collect(),
        op,
        value,
    }
}

fn keys(hits: &[SearchHit]) -> Vec<&str> {
    let keys = hits.iter().map(|hit| hit.document["_key"].as_str());
    keys.map(Option::unwrap).collect()
}

/// Every predicate must hold, on the document as a read returns it, before
/// the nearest are counted; a document written since the first search is
/// filtered as it is now, and the model and the threshold hold as well.
pub async fn vector_filter_contract(backend: &dyn GraphBackend, prefix: &str) {
    let col = format!("{prefix}_vector_filter");
    backend.drop_collection(&col).await.ok();
    backend
        .ensure_collection(&col, CollectionType::Document)
        .await
        .unwrap();
    // `d00` is the nearest to the query and `d59` the furthest.
    let doc = |i: u32, lang: &str| {
        let angle = f64::from(i) / 60.0;
        json!({"_key": format!("d{i:02}"), "lang": lang, "n": i, "at": {"year": 2000 + i},
            "model_name": if i.is_multiple_of(2) { "even" } else { "odd" },
            "embedding": [angle.cos(), angle.sin(), 0.0]})
    };
    for i in 0..60 {
        let lang = if i >= 50 { "de" } else { "en" };
        backend.create_document(&col, doc(i, lang)).await.unwrap();
    }
    let search = async |limit, model: Option<&str>, threshold, filter: &[FieldPredicate]| {
        let opts = VectorSearchOpts {
            threshold,
            limit,
            model_name: model.map(str::to_string),
            filter: filter.to_vec(),
        };
        let query = [1.0, 0.0, 0.0];
        let hits = backend.vector_search(&col, &query, &opts).await.unwrap();
        // A backend may know the filter by now.
        let again = backend.vector_search(&col, &query, &opts).await.unwrap();
        assert_eq!(keys(&hits), keys(&again), "{filter:?}");
        assert!(
            hits.iter()
                .all(|hit| hit.document.get("embedding").is_none())
        );
        hits
    };
    let german = field("lang", PredicateOp::Eq, json!("de"));

    let hits = search(3, None, None, std::slice::from_ref(&german)).await;
    assert_eq!(keys(&hits), ["d50", "d51", "d52"]);
    assert!((hits[0].score - (50.0f64 / 60.0).cos()).abs() < 1e-12);
    // Fewer than asked for are all there are.
    let hits = search(30, None, None, std::slice::from_ref(&german)).await;
    assert_eq!(hits.len(), 10);
    assert_eq!(search(3, None, None, &[]).await.len(), 3);

    for (filter, wanted) in [
        (
            field("at.year", PredicateOp::Ge, json!(2055)),
            ["d55", "d56"],
        ),
        (
            field("n", PredicateOp::In, json!([57, 9, "x"])),
            ["d09", "d57"],
        ),
        (field("lang", PredicateOp::Ne, json!("en")), ["d50", "d51"]),
        (field("none", PredicateOp::Eq, json!(null)), ["d00", "d01"]),
        // A read leaves the stored vector out, and so does the filter.
        (
            field("embedding", PredicateOp::Eq, json!(null)),
            ["d00", "d01"],
        ),
    ] {
        let hits = search(2, None, None, std::slice::from_ref(&filter)).await;
        assert_eq!(keys(&hits), wanted, "{filter:?}");
    }
    let none = field("lang", PredicateOp::Eq, json!("fr"));
    assert!(search(3, None, None, &[none]).await.is_empty());

    // Two predicates, and the model and the threshold with them.
    let late = field("n", PredicateOp::Gt, json!(52));
    let hits = search(2, None, None, &[german.clone(), late.clone()]).await;
    assert_eq!(keys(&hits), ["d53", "d54"]);
    let hits = search(2, Some("even"), None, &[german.clone(), late]).await;
    assert_eq!(keys(&hits), ["d54", "d56"]);
    let least = (51.5f64 / 60.0).cos();
    let hits = search(9, None, Some(least), std::slice::from_ref(&german)).await;
    assert_eq!(keys(&hits), ["d50", "d51"]);

    // Written, changed and deleted since: a sidecar holds these beside its file.
    backend
        .replace_document(&col, "d50", doc(50, "en"))
        .await
        .unwrap();
    backend
        .replace_document(&col, "d10", doc(10, "de"))
        .await
        .unwrap();
    backend.delete_document(&col, "d51").await.unwrap();
    let mut new = doc(20, "de");
    new["_key"] = json!("new");
    backend.create_document(&col, new).await.unwrap();
    let hits = search(3, None, None, &[german]).await;
    assert_eq!(keys(&hits), ["d10", "new", "d52"]);
    backend.drop_collection(&col).await.unwrap();
}
