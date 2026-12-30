use cognigraph_core::{IndexDef, IndexType};

use super::Form;

#[test]
fn an_index_over_the_vector_or_its_marker_needs_the_stored_row() {
    let over = |fields: &[&str]| IndexDef {
        fields: fields.iter().map(|field| field.to_string()).collect(),
        unique: false,
        sparse: false,
        index_type: IndexType::Persistent,
        name: None,
    };
    let (plain, near) = (over(&["a", "b.embedding"]), over(&["embeddings"]));
    assert_eq!(Form::for_indexes([]), Form::Read);
    assert_eq!(Form::for_indexes([&plain, &near]), Form::Read);
    for fields in [
        &["embedding"][..],
        &["a", "embedding"],
        &["embedding.0"],
        &["_vector.dimension"],
    ] {
        assert_eq!(Form::for_indexes([&plain, &over(fields)]), Form::Stored);
    }
}
