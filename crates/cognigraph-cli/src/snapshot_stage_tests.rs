//! A source that changes while it is copied is refused, whatever changed it.

use super::*;

/// Appends to the source while it is being copied.
struct Meddler<'a>(&'a Path, Vec<u8>);

impl Write for Meddler<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut source = std::fs::OpenOptions::new().append(true).open(self.0)?;
        source.write_all(b" ")?;
        self.1.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_source_that_changes_during_the_copy_is_refused_by_name() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(br#"{"collections":{}}"#).unwrap();
    let mut input = File::open(file.path()).unwrap();
    let mut copy = Vec::new();
    copy_unchanged("backup.json", &mut input, &mut copy).unwrap();
    assert_eq!(copy, std::fs::read(file.path()).unwrap());

    let mut input = File::open(file.path()).unwrap();
    let mut meddler = Meddler(file.path(), Vec::new());
    let error = copy_unchanged("backup.json", &mut input, &mut meddler).unwrap_err();
    assert!(error.contains("backup.json changed while"), "{error}");
    assert!(!error.contains("TMPDIR"), "{error}");
}
