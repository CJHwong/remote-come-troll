//! A remote name selects one route, so the configuration defines each name once.
use rc_troll_config::{Config, Edit, Editor};
use std::{fs, path::PathBuf};

const TWO_ENTRIES: &str = "[[remote]]\nname = 'office'\n[[remote]]\nname = 'office'\n";
const ALIAS_OVERRIDE: &str = "remotes = ['office']\n[[remote]]\nname = 'office'\n";

fn write(dir: &tempfile::TempDir, text: &str) -> PathBuf {
    let path = dir.path().join("config.toml");
    fs::write(&path, text).unwrap();
    path
}

#[test]
fn a_remote_name_defined_twice_is_refused_at_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, TWO_ENTRIES);
    let error = Config::load(Some(&path)).unwrap_err();
    assert!(error.contains("\"office\""), "{error}");
    assert!(error.contains(&path.display().to_string()), "{error}");
}

#[test]
fn an_alias_with_one_entry_is_an_override_not_a_duplicate() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, ALIAS_OVERRIDE);
    assert_eq!(Config::load(Some(&path)).unwrap().remote.len(), 1);
}

#[test]
fn the_editor_opens_a_duplicate_but_refuses_to_save_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, TWO_ENTRIES);
    let mut editor = Editor::open(Some(&path)).unwrap();
    let error = editor.save(Edit::RefuseOnPrompt(false)).unwrap_err();
    assert!(error.contains("\"office\""), "{error}");
    assert_eq!(fs::read_to_string(&path).unwrap(), TWO_ENTRIES);
}

#[test]
fn the_editor_saves_again_after_the_owner_renames_the_entry() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, TWO_ENTRIES);
    let renamed = TWO_ENTRIES.replacen("name = 'office'", "name = 'lab'", 1);
    fs::write(&path, &renamed).unwrap();
    let mut editor = Editor::open(Some(&path)).unwrap();
    editor.save(Edit::RefuseOnPrompt(false)).unwrap();
    assert_eq!(Config::load(Some(&path)).unwrap().remote.len(), 2);
}

#[test]
fn removing_a_name_defined_twice_is_refused_and_the_file_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, TWO_ENTRIES);
    let before = fs::read_to_string(&path).unwrap();
    let mut editor = Editor::open(Some(&path)).unwrap();
    let error = editor.save(Edit::Remove("office")).unwrap_err();
    assert!(error.contains("\"office\""), "{error}");
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
}
