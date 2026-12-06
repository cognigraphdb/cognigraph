//! Only a `.env` file that exists and fails is refused.

use super::*;

fn write(path: &Path, text: &str) {
    fs::write(path, text).expect("write fixture");
}

#[test]
fn the_nearest_file_wins_and_the_search_walks_upward() {
    let root = tempfile::tempdir().expect("tempdir");
    let deep = root.path().join("a/b/c");
    fs::create_dir_all(&deep).expect("dirs");

    write(&root.path().join(".env"), "A=1\n");
    assert_eq!(find(&deep), Some(root.path().join(".env")));

    write(&root.path().join("a/b/.env"), "A=2\n");
    assert_eq!(find(&deep), Some(root.path().join("a/b/.env")));
    write(&deep.join(".env"), "A=3\n");
    assert_eq!(find(&deep), Some(deep.join(".env")));
}

#[test]
fn a_directory_named_env_is_not_a_file_and_the_search_goes_on() {
    let root = tempfile::tempdir().expect("tempdir");
    let child = root.path().join("child");
    fs::create_dir_all(child.join(".env")).expect("dirs");
    write(&root.path().join(".env"), "A=1\n");
    assert_eq!(find(&child), Some(root.path().join(".env")));
}

#[test]
fn nothing_found_loads_nothing_and_is_not_an_error() {
    let root = tempfile::tempdir().expect("tempdir");
    let deep = root.path().join("x/y");
    fs::create_dir_all(&deep).expect("dirs");
    // The real ancestors of a temporary directory may hold a `.env`; only
    // the result for a fresh tree whose own levels hold none is asserted.
    if find(&deep).is_none() {
        assert_eq!(load_from(&deep), Ok(None));
    }
}

#[test]
fn a_file_that_does_not_parse_is_refused_with_its_path() {
    let root = tempfile::tempdir().expect("tempdir");
    // Broken on the first line, so nothing reaches the process environment.
    write(&root.path().join(".env"), "THIS IS NOT A SETTING\nB=2\n");
    let error = load_from(root.path()).expect_err("refused");
    assert!(error.starts_with(&root.path().join(".env").display().to_string()));
    assert!(error.contains("could not be read"), "{error}");
}

#[cfg(unix)]
mod permissions {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
    }

    /// Root ignores permission bits, so the locked cases are only asserted
    /// where the lock holds.
    fn locked_out(directory: &Path) -> bool {
        fs::metadata(directory.join(FILE_NAME))
            .is_err_and(|error| error.kind() == ErrorKind::PermissionDenied)
    }

    #[test]
    fn a_directory_that_cannot_be_searched_ends_the_search_without_error() {
        // The container's working directory: the runtime user may not look
        // inside it. A file further up must not be taken in its place.
        let root = tempfile::tempdir().expect("tempdir");
        let locked = root.path().join("home");
        fs::create_dir(&locked).expect("dir");
        write(&root.path().join(".env"), "A=1\n");
        set_mode(&locked, 0o000);
        let applies = locked_out(&locked);
        let found = find(&locked);
        let loaded = load_from(&locked);
        set_mode(&locked, 0o755);
        if applies {
            assert_eq!(found, None);
            assert_eq!(loaded, Ok(None));
        }
    }

    #[test]
    fn a_file_that_exists_but_cannot_be_read_is_refused() {
        let root = tempfile::tempdir().expect("tempdir");
        let file = root.path().join(".env");
        write(&file, "A=1\n");
        set_mode(&file, 0o000);
        let readable = fs::read(&file).is_ok();
        let loaded = load_from(root.path());
        set_mode(&file, 0o644);
        if !readable {
            let error = loaded.expect_err("refused");
            assert!(error.contains("could not be read"), "{error}");
        }
    }
}

#[test]
fn a_loaded_file_is_reported_by_path() {
    let root = tempfile::tempdir().expect("tempdir");
    let file = root.path().join(".env");
    write(&file, "DOTENV_FILE_TEST_LOADED=1\n");
    #[cfg(unix)]
    fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600)).expect("chmod");
    assert_eq!(load_from(root.path()), Ok(Some(file)));
}

#[cfg(unix)]
mod ownership {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_file_writable_by_group_or_others_in_an_ancestor_is_refused() {
        let root = tempfile::tempdir().expect("tempdir");
        let deep = root.path().join("work/dir");
        fs::create_dir_all(&deep).expect("dirs");
        let file = root.path().join(".env");
        write(&file, "DOTENV_FILE_TEST_SHARED=1\n");
        for mode in [0o664, 0o646, 0o666] {
            fs::set_permissions(&file, fs::Permissions::from_mode(mode)).expect("chmod");
            let error = load_from(&deep).expect_err("refused");
            assert!(error.starts_with(&file.display().to_string()), "{error}");
            assert!(error.contains("group or others"), "{mode:o}: {error}");
        }
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("chmod");
        assert_eq!(load_from(&deep), Ok(Some(file)));
    }

    #[test]
    fn only_this_user_or_root_may_own_the_file() {
        let path = Path::new("/srv/app/.env");
        // Another non-root user's file, at any distance above the start.
        let error = check_ownership(path, 1001, 0o600, 1000).expect_err("refused");
        assert!(error.starts_with("/srv/app/.env"), "{error}");
        assert!(error.contains("1001") && error.contains("1000"), "{error}");
        // This user's and root's files are accepted.
        assert_eq!(check_ownership(path, 1000, 0o600, 1000), Ok(()));
        assert_eq!(check_ownership(path, 0, 0o644, 1000), Ok(()));
        // Root running the server accepts only root's own files.
        assert!(check_ownership(path, 1000, 0o600, 0).is_err());
        // Ownership does not excuse a shared write bit.
        assert!(check_ownership(path, 1000, 0o620, 1000).is_err());
        assert!(check_ownership(path, 0, 0o602, 1000).is_err());
    }

    #[test]
    fn this_users_own_file_passes_the_real_check() {
        let root = tempfile::tempdir().expect("tempdir");
        let file = root.path().join(".env");
        write(&file, "DOTENV_FILE_TEST_OWN=1\n");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).expect("chmod");
        assert_eq!(trusted(&file), Ok(()));
    }
}
