//! The canonical check of verified artifact bytes compares the canonical
//! form as it is written: it holds one JSON tree of the artifact, and any
//! difference, including a missing or an extra trailing byte, is refused.

use super::*;
use crate::alloc_probe::thread_peak;

fn corpus(chunks: usize) -> PreparedChunkCorpusArtifact {
    PreparedChunkCorpusArtifact {
        schema_version: 1,
        space_type: "medical".into(),
        corpus_revision_id: "corpus-v1".into(),
        preprocessing_digest: format!("sha256:{}", "1".repeat(64)),
        chunks: (0..chunks)
            .map(|index| PreparedChunkArtifact {
                id: format!("chunk-{index:06}"),
                title: String::new(),
                text: format!("Acme supplies Compound {index}."),
            })
            .collect(),
    }
}

#[test]
fn the_canonical_check_holds_one_json_tree() {
    let corpus = corpus(20_000);
    let canonical = cognigraph_governance::canonical_json_bytes(&corpus).unwrap();
    let (tree, tree_bytes) = thread_peak(|| serde_json::to_value(&corpus).unwrap());
    drop(tree);
    let (checked, peak) =
        thread_peak(|| require_canonical_json("test corpus", &canonical, &corpus));
    checked.unwrap();
    // Half the canonical byte length covers the map nodes of the tree being
    // built; a second tree, or a buffer of the canonical bytes, does not.
    assert!(
        peak < tree_bytes + canonical.len() / 2,
        "the canonical check held {peak} bytes at once; one JSON tree is {tree_bytes} bytes, the canonical bytes {}",
        canonical.len()
    );
}

#[test]
fn bytes_short_of_long_of_or_different_from_the_canonical_form_are_refused() {
    let corpus = corpus(3);
    let canonical = cognigraph_governance::canonical_json_bytes(&corpus).unwrap();
    require_canonical_json("test corpus", &canonical, &corpus).unwrap();

    let short = &canonical[..canonical.len() - 1];
    assert!(require_canonical_json("test corpus", short, &corpus).is_err());
    assert!(require_canonical_json("test corpus", &[], &corpus).is_err());

    let mut long = canonical.clone();
    long.push(b' ');
    assert!(require_canonical_json("test corpus", &long, &corpus).is_err());

    let mut changed = canonical.clone();
    let middle = changed.len() / 2;
    changed[middle] ^= 1;
    let error = require_canonical_json("test corpus", &changed, &corpus).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("test corpus bytes are not exact canonical JSON"),
        "{error}"
    );
}
