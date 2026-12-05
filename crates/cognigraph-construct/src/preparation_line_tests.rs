//! Preparation revision 2 keeps line structure: one LF between the lines of a
//! paragraph, one blank line between packed paragraphs, and a split piece is
//! rejoined by the whitespace it was cut at. Revision 1 output is pinned by
//! `preparation_tests.rs` and the M23 golden fixture.
use super::*;

fn options(max_chunk_bytes: usize, revision: PreparationRevision) -> PreparationOptions {
    PreparationOptions {
        max_document_count: 8,
        max_document_bytes: 4096,
        max_total_document_bytes: 8192,
        max_normalized_document_bytes: 8192,
        max_total_normalized_bytes: 16384,
        max_chunk_bytes,
        max_chunk_count: 64,
        max_total_prepared_bytes: 16384,
        yield_every_documents: 1,
        revision,
    }
}

fn document(bytes: &str) -> RawDocumentBytes {
    RawDocumentBytes {
        id: "doc".into(),
        title: String::new(),
        bytes: bytes.as_bytes().to_vec(),
    }
}

async fn texts(raw: &str, max_chunk_bytes: usize, revision: PreparationRevision) -> Vec<String> {
    prepare_documents(&[document(raw)], options(max_chunk_bytes, revision))
        .await
        .unwrap()
        .into_iter()
        .map(|chunk| chunk.text)
        .collect()
}

#[tokio::test]
async fn lines_keep_one_lf_and_paragraphs_keep_one_blank_line() {
    let raw = "\u{feff}Cafe\u{301}\r\n\r\n  First\t sentence.   Second sentence!\r\nNext  line";
    assert_eq!(
        texts(raw, 128, PreparationRevision::V2).await,
        ["Caf\u{e9}\n\nFirst sentence. Second sentence!\nNext line"]
    );
    assert_eq!(
        texts(raw, 128, PreparationRevision::V1).await,
        ["Caf\u{e9} First sentence. Second sentence! Next line"]
    );
}

#[tokio::test]
async fn several_blank_lines_and_blank_edges_collapse_to_one_paragraph_break() {
    assert_eq!(
        texts(
            "\n\n  Heading  \n \n\t\n\nBody one\n\n\n",
            128,
            PreparationRevision::V2
        )
        .await,
        ["Heading\n\nBody one"]
    );
}

#[tokio::test]
async fn the_paragraph_break_counts_two_bytes_against_the_chunk_budget() {
    let raw = "aaaa\n\nbbbb";
    assert_eq!(texts(raw, 9, PreparationRevision::V1).await, ["aaaa bbbb"]);
    assert_eq!(
        texts(raw, 9, PreparationRevision::V2).await,
        ["aaaa", "bbbb"]
    );
    assert_eq!(
        texts(raw, 10, PreparationRevision::V2).await,
        ["aaaa\n\nbbbb"]
    );
}

#[tokio::test]
async fn split_pieces_rejoin_with_the_line_break_they_were_cut_at() {
    // The sentence cut after "A." leaves "bbbbbbb ccccccc", which splits at the
    // space; "A." and "bbbbbbb" then pack into one chunk.
    assert_eq!(
        texts("A.\nbbbbbbb ccccccc", 10, PreparationRevision::V2).await,
        ["A.\nbbbbbbb", "ccccccc"]
    );
    assert_eq!(
        texts("A. bbbbbbb ccccccc", 10, PreparationRevision::V2).await,
        ["A. bbbbbbb", "ccccccc"]
    );
    assert_eq!(
        texts("A.\nbbbbbbb ccccccc", 10, PreparationRevision::V1).await,
        ["A. bbbbbbb", "ccccccc"]
    );
}

#[tokio::test]
async fn chunks_never_start_or_end_with_a_line_break() {
    let raw = "one two\nthree four\n\nfive six seven\neight";
    for max in 4..=40 {
        for text in texts(raw, max, PreparationRevision::V2).await {
            assert!(text.len() <= max, "{max}: {text:?}");
            assert!(!text.starts_with(char::is_whitespace), "{max}: {text:?}");
            assert!(!text.ends_with(char::is_whitespace), "{max}: {text:?}");
            assert!(!text.contains("\n\n\n"), "{max}: {text:?}");
        }
    }
}

#[tokio::test]
async fn single_line_documents_prepare_identically_under_both_revisions() {
    for (raw, max) in [
        ("éééééééé", 5),
        ("Alpha beta. Gamma delta! Epsilon", 12),
        ("  spaced\t out  text  ", 64),
    ] {
        assert_eq!(
            texts(raw, max, PreparationRevision::V1).await,
            texts(raw, max, PreparationRevision::V2).await,
            "{raw:?}"
        );
    }
}

#[tokio::test]
async fn the_aggregate_normalized_limit_counts_the_revision_two_separators() {
    let bounded = |revision| PreparationOptions {
        max_total_normalized_bytes: 3,
        ..options(32, revision)
    };
    assert!(
        prepare_documents(&[document("a\n\nb")], bounded(PreparationRevision::V1))
            .await
            .is_ok()
    );
    assert_eq!(
        prepare_documents(&[document("a\n\nb")], bounded(PreparationRevision::V2)).await,
        Err(PreparationError::TotalNormalizedBytesExceeded {
            max_total_normalized_bytes: 3
        })
    );
    // Lines inside one paragraph cost one byte under both revisions.
    for revision in [PreparationRevision::V1, PreparationRevision::V2] {
        assert!(
            prepare_documents(&[document("a\nb")], bounded(revision))
                .await
                .is_ok()
        );
    }
}
