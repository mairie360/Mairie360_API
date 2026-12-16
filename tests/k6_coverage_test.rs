//! The k6 scripts (`load-test.js` and the `k6/<module>.js` files it composes) must hold exactly one
//! handler per operation of the published contract: the k6
//! `OpenAPI` coverage gate (mairie360/CICD `coverage.js`) aborts the performance stack otherwise, and
//! that stack only runs after the merge (nightly gates, staging promotion). This test catches the
//! drift in `cargo test`, before the merge.
use std::collections::BTreeSet;

use mairie360_api::endpoints::swagger::ApiDoc;

const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

/// The `'METHOD /path'` (or double-quoted) keys of the handler maps of `load-test.js`, in file
/// order (a key written twice appears twice: JavaScript silently keeps the last one).
fn load_test_handler_keys() -> Vec<String> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<_> = std::fs::read_dir(root.join("k6"))
        .expect("the k6 folder is readable")
        .map(|entry| entry.expect("k6 entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "js"))
        .collect();
    files.sort();
    files.push(root.join("load-test.js"));
    let script: String = files
        .iter()
        .map(|path| {
            std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
        })
        .collect();
    script
        .lines()
        .filter_map(|line| {
            // `'METHOD /path'` or `"METHOD /path"`: JavaScript treats both as the same key.
            let line = line.trim_start();
            let quote = line.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
            let (key, rest) = line[1..].split_once(quote)?;
            let method = key.split(' ').next()?;
            (rest.starts_with(':') && METHODS.contains(&method)).then(|| key.to_string())
        })
        .collect()
}

fn load_test_handlers() -> BTreeSet<String> {
    load_test_handler_keys().into_iter().collect()
}

/// The `METHOD /path` of every operation of the contract.
fn contract_operations() -> BTreeSet<String> {
    let document = ApiDoc::openapi();
    document["paths"]
        .as_object()
        .expect("paths")
        .iter()
        .flat_map(|(path, operations)| {
            operations
                .as_object()
                .expect("operations")
                .keys()
                .map(move |method| format!("{} {path}", method.to_uppercase()))
        })
        .filter(|operation| METHODS.iter().any(|m| operation.starts_with(m)))
        .collect()
}

#[test]
fn mair_812_load_test_handlers_match_the_contract() {
    let handlers = load_test_handlers();
    let operations = contract_operations();
    let stale: Vec<_> = handlers.difference(&operations).collect();
    let missing: Vec<_> = operations.difference(&handlers).collect();
    assert!(
        stale.is_empty() && missing.is_empty(),
        "the k6 scripts are out of sync with the contract.\n\
         Handlers of no operation (removed routes): {stale:?}\n\
         Operations without a handler: {missing:?}"
    );
}

#[test]
fn mair_812_load_test_has_one_handler_per_operation() {
    let mut seen = BTreeSet::new();
    let duplicated: BTreeSet<_> = load_test_handler_keys()
        .into_iter()
        .filter(|key| !seen.insert(key.clone()))
        .collect();
    assert!(
        duplicated.is_empty(),
        "the k6 scripts define these handlers twice (only the last one runs): {duplicated:?}"
    );
}

/// The handlers written in a `readHandlers` / `writeHandlers` map, as `(map, file, key)`. A map
/// starts at `export const <map> = {` or `<map>: {` and ends at the first line closing it at the
/// same indentation.
fn handler_maps() -> Vec<(String, String, String)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<_> = std::fs::read_dir(root.join("k6"))
        .expect("the k6 folder is readable")
        .map(|entry| entry.expect("k6 entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "js"))
        .collect();
    files.push(root.join("load-test.js"));
    let mut found = Vec::new();
    for path in files {
        let script = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("{}: {err}", path.display()));
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let mut open: Option<(String, usize)> = None;
        for line in script.lines() {
            let indent = line.len() - line.trim_start().len();
            let trimmed = line.trim();
            if let Some((_, start)) = &open {
                if indent == *start && trimmed.starts_with('}') {
                    open = None;
                    continue;
                }
            }
            if open.is_none() {
                for map in ["readHandlers", "writeHandlers"] {
                    if trimmed == format!("export const {map} = {{")
                        || trimmed == format!("{map}: {{")
                    {
                        open = Some((map.to_string(), indent));
                    }
                }
                continue;
            }
            let Some(quote) = trimmed.chars().next().filter(|c| matches!(c, '\'' | '"')) else {
                continue;
            };
            let Some((key, rest)) = trimmed[1..].split_once(quote) else {
                continue;
            };
            let method = key.split(' ').next().unwrap_or_default();
            if rest.starts_with(':') && METHODS.contains(&method) {
                let map = open
                    .as_ref()
                    .map(|(map, _)| map.clone())
                    .unwrap_or_default();
                found.push((map, name.clone(), key.to_string()));
            }
        }
    }
    found
}

/// `load-test.js` runs the GET operations from `readHandlers` and the others from
/// `writeHandlers`: a handler in the other map is never run, and k6 aborts at init on an
/// operation without a handler (the download of an attachment, written in `writeHandlers`).
#[test]
fn every_handler_is_in_the_map_of_its_method() {
    let maps = handler_maps();
    assert!(maps.iter().any(|(map, _, _)| map == "readHandlers"));
    assert!(maps.iter().any(|(map, _, _)| map == "writeHandlers"));
    let misplaced: Vec<_> = maps
        .iter()
        .filter(|(map, _, key)| (map == "readHandlers") != key.starts_with("GET "))
        .collect();
    assert!(
        misplaced.is_empty(),
        "these handlers are in a map load-test.js never runs for their method: {misplaced:?}"
    );
}
