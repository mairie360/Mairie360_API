//! MAIR-1440: pull requests run a smoke subset of the newman collection (`SMOKE=1`, `pr_smoke` of
//! mairie360/CICD's `APIs_cicd.yml`). The subset must stay playable on its own: every folder it
//! names exists, none reads a variable another folder sets, and it never includes the closing
//! "OpenAPI coverage" request, which fails unless the whole collection ran.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde_json::Value;

fn read(name: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(name))
        .unwrap_or_else(|err| panic!("{name}: {err}"))
}

fn smoke_folders() -> Vec<String> {
    let script = read("integration_test.sh");
    let block = script
        .split("SMOKE_FOLDERS=(")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .expect("SMOKE_FOLDERS array in integration_test.sh");
    block
        .lines()
        .filter_map(|line| line.trim().strip_prefix('"')?.strip_suffix('"'))
        .map(str::to_owned)
        .collect()
}

fn collection() -> Value {
    serde_json::from_str(&read("tests/postman/collection.json")).expect("collection.json")
}

/// Names set by `pm.collectionVariables.set` / `pm.environment.set` / `pm.variables.set` anywhere
/// in `value`, and names read as `{{name}}`.
fn variables(value: &Value, set: &mut HashSet<String>, used: &mut HashSet<String>) {
    match value {
        Value::String(text) => {
            for part in text.split("{{").skip(1) {
                if let Some(name) = part.split("}}").next() {
                    used.insert(name.trim().to_owned());
                }
            }
            for call in [
                "collectionVariables.set(",
                "environment.set(",
                "variables.set(",
            ] {
                for part in text.split(call).skip(1) {
                    let name: String = part
                        .trim_start_matches(['\'', '"', ' '])
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                        .collect();
                    set.insert(name);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| variables(item, set, used)),
        Value::Object(map) => map.values().for_each(|item| variables(item, set, used)),
        _ => {}
    }
}

#[test]
fn the_smoke_subset_names_existing_folders_and_never_the_coverage_request() {
    let collection = collection();
    let names: HashSet<&str> = collection["item"]
        .as_array()
        .expect("items")
        .iter()
        .filter_map(|item| item["name"].as_str())
        .collect();
    let folders = smoke_folders();
    assert!(!folders.is_empty(), "the smoke subset is empty");
    for folder in &folders {
        assert!(names.contains(folder.as_str()), "unknown folder {folder:?}");
        assert!(
            !folder.contains("coverage"),
            "{folder:?} needs the whole collection"
        );
    }
}

#[test]
fn a_smoke_folder_reads_no_variable_set_by_another_folder() {
    let collection = collection();
    let folders = smoke_folders();
    let mut set_elsewhere = HashSet::new();
    let mut used_by_smoke = HashSet::new();
    for item in collection["item"].as_array().expect("items") {
        let name = item["name"].as_str().unwrap_or_default();
        let mut set = HashSet::new();
        let mut used = HashSet::new();
        variables(item, &mut set, &mut used);
        if folders.iter().any(|folder| folder == name) {
            for variable in &used {
                // A folder may use what it sets itself or what the environment provides.
                if !set.contains(variable) {
                    used_by_smoke.insert(variable.clone());
                }
            }
        } else {
            set_elsewhere.extend(set);
        }
    }
    let environment = read("tests/postman/environment.json");
    let shared: Vec<&String> = used_by_smoke
        .iter()
        .filter(|variable| {
            set_elsewhere.contains(*variable) && !environment.contains(variable.as_str())
        })
        .collect();
    assert!(
        shared.is_empty(),
        "smoke folders read variables set by other folders: {shared:?}"
    );
}

#[test]
fn the_compose_file_and_the_script_pass_the_folders_to_newman() {
    assert!(read("docker-compose-integration.yml").contains("${NEWMAN_FOLDER_ARGS:-}"));
    let script = read("integration_test.sh");
    assert!(script.contains("SMOKE:-}\" = \"1\""));
    assert!(script.contains("export NEWMAN_FOLDER_ARGS"));
    // The WebSocket journey and the coverage request need the full collection.
    assert!(script.contains("[ \"${SMOKE:-}\" != \"1\" ]"));
}
