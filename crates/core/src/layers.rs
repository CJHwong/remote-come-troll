//! Cargo keeps other crates out of this one. This test keeps the order inside it.
use std::{fs, path::Path};

fn sources(folder: &Path, found: &mut Vec<(String, String)>) {
    for entry in fs::read_dir(folder).expect("a source folder") {
        let path = entry.expect("a source entry").path();
        if path.is_dir() {
            sources(&path, found);
            continue;
        }
        let text = fs::read_to_string(&path).expect("a source file");
        found.push((path.display().to_string(), text));
    }
}

#[test]
fn entities_import_no_outer_layer() {
    let entities = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/l1_entities");
    let mut found = Vec::new();
    sources(&entities, &mut found);
    assert!(!found.is_empty(), "the check read no file");
    for (path, text) in found {
        assert!(
            !text.contains("l2_use_cases"),
            "{path} names an outer layer"
        );
    }
}
