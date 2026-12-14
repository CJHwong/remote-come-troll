//! A blank config file is not an owner decision to remove every configured key.
use rc_troll_config::Config;
use std::{fs, path::PathBuf};

fn write(dir: &tempfile::TempDir, text: &str) -> PathBuf {
    let path = dir.path().join("config.toml");
    fs::write(&path, text).unwrap();
    path
}

#[test]
fn a_zero_length_file_is_a_blank_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "");
    let config = Config::load(Some(&path)).unwrap();
    assert!(config.blank_source);
}

#[test]
fn a_whitespace_only_file_is_a_blank_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, " \n\t\n");
    let config = Config::load(Some(&path)).unwrap();
    assert!(config.blank_source);
}

#[test]
fn an_explicit_empty_allow_list_is_not_a_blank_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "[connect]\nallow = []\n");
    let config = Config::load(Some(&path)).unwrap();
    assert!(!config.blank_source);
    assert!(config.connect.allow.is_empty());
}
