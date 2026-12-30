//! The sidecar file holds everything a current file needs to be searched:
//! slots, keys, model names and the rows of other lengths. A file of another
//! revision, an older format or a damaged trailer is not reused.

use std::sync::Arc;

use uuid::Uuid;

use super::{SidecarEntry, SidecarView, VectorSidecar};

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cg-vector-file-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn build(dir: &TempDir, revision: Uuid) -> std::path::PathBuf {
    let path = dir.0.join("data.vectors");
    drop(
        VectorSidecar::build(
            &path,
            revision,
            2,
            vec![
                SidecarEntry::new("a".into(), &[1.0, 0.0], Some("model-a")),
                SidecarEntry::new("b".into(), &[0.0, 1.0], None),
                SidecarEntry::new("c".into(), &[0.6, 0.8], Some("model-a")),
            ],
            vec![SidecarEntry::new(
                "w".into(),
                &[0.0, 0.0, 1.0],
                Some("model-w"),
            )],
        )
        .unwrap(),
    );
    path
}

#[test]
fn a_reopened_file_searches_like_the_one_built() {
    let dir = TempDir::new();
    let revision = Uuid::new_v4();
    let path = build(&dir, revision);
    let sidecar = Arc::new(VectorSidecar::open_if_current(&path, revision).unwrap());

    assert_eq!(sidecar.keys, ["a", "b", "c"]);
    assert_eq!(sidecar.applied_revision(), revision);
    let mut dimensions = sidecar.view().unwrap().dimensions();
    dimensions.sort();
    assert_eq!(dimensions, [2, 3]);
    let keys = |hits: Vec<(f64, String)>| hits.into_iter().map(|(_, k)| k).collect::<Vec<_>>();
    assert_eq!(
        keys(
            sidecar
                .view()
                .unwrap()
                .scan_top(&[0.0, 1.0], 1, None, |_| true)
        ),
        ["b"]
    );
    assert_eq!(
        keys(
            sidecar
                .view()
                .unwrap()
                .scan_top(&[0.0, 1.0], 3, Some("model-a"), |_| true)
        ),
        ["c", "a"]
    );
    assert_eq!(
        keys(
            sidecar
                .view()
                .unwrap()
                .scan_top(&[0.0, 0.0, 1.0], 3, Some("model-w"), |_| true)
        ),
        ["w"]
    );
    assert!(
        sidecar
            .view()
            .unwrap()
            .scan_top(&[0.0, 0.0, 1.0], 3, Some("model-a"), |_| true)
            .is_empty()
    );
}

#[test]
fn only_a_file_of_the_same_revision_and_format_is_reused() {
    let dir = TempDir::new();
    let revision = Uuid::new_v4();
    let path = build(&dir, revision);
    assert!(VectorSidecar::open_if_current(&path, revision).is_some());
    assert!(VectorSidecar::open_if_current(&path, Uuid::new_v4()).is_none());

    let built = std::fs::read(&path).unwrap();
    let mut older = built.clone();
    older[..8].copy_from_slice(b"CGVEC2\0\0");
    std::fs::write(&path, older).unwrap();
    assert!(VectorSidecar::open_if_current(&path, revision).is_none());

    std::fs::write(&path, &built[..built.len() - 1]).unwrap();
    assert!(VectorSidecar::open_if_current(&path, revision).is_none());

    let mut longer = built.clone();
    longer.push(0);
    std::fs::write(&path, longer).unwrap();
    assert!(VectorSidecar::open_if_current(&path, revision).is_none());

    std::fs::write(&path, &built).unwrap();
    assert!(VectorSidecar::open_if_current(&path, revision).is_some());
}

#[test]
fn a_slot_of_another_length_is_refused_at_build() {
    let dir = TempDir::new();
    let error = VectorSidecar::build(
        &dir.0.join("data.vectors"),
        Uuid::new_v4(),
        2,
        vec![SidecarEntry::new("a".into(), &[1.0, 0.0, 0.0], None)],
        Vec::new(),
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("`a` has 3"), "{error}");
}

#[test]
fn the_applied_revision_moves_only_when_marked() {
    let dir = TempDir::new();
    let revision = Uuid::new_v4();
    let sidecar = Arc::new(VectorSidecar::open(&build(&dir, revision)).unwrap());
    sidecar.apply_delta("d", Some(&[1.0, 1.0]), None).unwrap();
    assert_eq!(sidecar.applied_revision(), revision);
    let next = Uuid::new_v4();
    sidecar.mark_applied(next);
    assert_eq!(sidecar.applied_revision(), next);
}

#[test]
fn a_view_keeps_the_rows_it_was_taken_with() {
    let dir = TempDir::new();
    let sidecar = Arc::new(VectorSidecar::open(&build(&dir, Uuid::new_v4())).unwrap());
    let found = |query: &[f64], view: &SidecarView| {
        let hits = view.scan_top(query, 9, None, |_| true);
        let keys: Vec<String> = hits.into_iter().map(|(_, key)| key).collect();
        keys.join(" ")
    };
    let (short, long) = (&[1.0, 0.0], &[0.0, 0.0, 1.0]);
    let first = sidecar.view().unwrap();
    // `b` and `w` change their lengths, `c` goes and `d` comes.
    sidecar.apply_delta("b", Some(long), None).unwrap();
    sidecar.apply_delta("w", Some(&[2.0, 1.0]), None).unwrap();
    let second = sidecar.view().unwrap();
    sidecar.apply_delta("c", None, None).unwrap();
    sidecar.apply_delta("d", Some(&[3.0, 1.0]), None).unwrap();
    let third = sidecar.view().unwrap();
    for (view, shorts, longs) in [
        (first, "a c b", "w"),
        (second, "a w c", "b"),
        (third, "a d w", "b"),
    ] {
        assert_eq!(found(short, &view), shorts);
        assert_eq!(found(long, &view), longs);
    }
}

/// A write that leaves the vector of a row alone changes no score, wherever
/// the row is: in the file, held apart in it, or written since.
#[test]
fn a_row_whose_vector_is_kept_scores_as_before() {
    let dir = TempDir::new();
    let revision = Uuid::new_v4();
    let path = build(&dir, revision);
    let sidecar = Arc::new(VectorSidecar::open_if_current(&path, revision).unwrap());
    let vector = Some(&[0.3, 0.1][..]);
    sidecar.apply_delta("d", vector, Some("model-a")).unwrap();
    sidecar.apply_delta("c", None, None).unwrap();
    let find = |query: &[f64], model| {
        let view = sidecar.view().unwrap();
        view.scan_top(query, 10, model, |_| true)
    };
    let (near, wide) = ([0.7, 0.2], [0.1, 0.2, 0.9]);
    let before = [find(&near, None), find(&wide, None)];
    assert_eq!([before[0].len(), before[1].len()], [3, 1]);

    let models = [
        ("a", Some("model-a")),
        ("b", None),
        ("c", Some("model-a")),
        ("d", Some("model-a")),
        ("w", Some("model-w")),
        ("absent", None),
    ];
    for _ in 0..2 {
        for (key, model) in models {
            sidecar.keep_row(key, model).unwrap();
        }
        assert_eq!([find(&near, None), find(&wide, None)], before);
        assert_eq!(find(&near, Some("model-a")).len(), 2);
    }

    // The name of the model may change without the vector.
    for (key, _) in models {
        sidecar.keep_row(key, Some("model-n")).unwrap();
    }
    assert_eq!(find(&near, Some("model-n")), before[0]);
    assert_eq!(find(&wide, Some("model-n")), before[1]);
    assert_eq!(find(&near, Some("model-a")), []);
}
