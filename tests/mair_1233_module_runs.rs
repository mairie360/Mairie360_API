//! MAIR-1233: the ZAP scan and the k6 load test run one module at a time. `tests/modules.json`
//! says which path prefixes belong to which module; these guards fail in `cargo test` when a
//! path of the contract belongs to no module (it would never be scanned), when a module has no
//! volume seed or no place in the scripts, or when a k6 file handles the route of another module
//! (it would abort the run of its own).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use mairie360_api::endpoints::swagger::ApiDoc;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(name: &str) -> String {
    fs::read_to_string(root().join(name)).unwrap_or_else(|err| panic!("{name}: {err}"))
}

/// Module name to path prefixes, from `tests/modules.json`.
fn modules() -> BTreeMap<String, Vec<String>> {
    serde_json::from_str(&read("tests/modules.json")).expect("tests/modules.json")
}

/// The module whose longest prefix matches `path` on a segment boundary: the rule of
/// `tests/zap/module_spec.py`.
fn owner<'a>(path: &str, modules: &'a BTreeMap<String, Vec<String>>) -> Option<&'a str> {
    let mut best: Option<(&str, usize)> = None;
    for (module, prefixes) in modules {
        for prefix in prefixes {
            let matches =
                path == prefix || path.starts_with(&format!("{}/", prefix.trim_end_matches('/')));
            if matches && best.is_none_or(|(_, length)| prefix.len() > length) {
                best = Some((module.as_str(), prefix.len()));
            }
        }
    }
    best.map(|(module, _)| module)
}

#[test]
fn mair_1233_every_path_of_the_contract_belongs_to_one_module() {
    let modules = modules();
    let spec = ApiDoc::openapi();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut orphans = Vec::new();
    for path in spec["paths"].as_object().expect("paths").keys() {
        match owner(path, &modules) {
            Some(module) => {
                seen.insert(module);
            }
            None => orphans.push(path.clone()),
        }
    }
    assert!(
        orphans.is_empty(),
        "paths of no module in tests/modules.json: {orphans:?}"
    );
    let empty: Vec<&String> = modules
        .keys()
        .filter(|module| !seen.contains(module.as_str()))
        .collect();
    assert!(empty.is_empty(), "modules without any path: {empty:?}");
    // The administration of ELearning sits under Core's `/admin`: the longest prefix wins.
    assert_eq!(
        owner("/api/v1/admin/elearning/users/", &modules),
        Some("elearning")
    );
    assert_eq!(owner("/api/v1/admin/users/", &modules), Some("core"));
    assert_eq!(owner("/api/v1/search", &modules), Some("server"));
    assert_eq!(owner("/api/v1/searchx", &modules), None);
}

/// Every module has its volume seed and is in the default list of both scripts.
#[test]
fn mair_1233_every_module_has_its_seed_and_its_runs() {
    let performance = read("performance_test.sh");
    let security = read("security_test.sh");
    for module in modules().keys() {
        assert!(
            root().join(format!("init-perf/{module}.sql")).is_file(),
            "init-perf/{module}.sql is missing"
        );
        for (script, text, variable) in [
            ("performance_test.sh", &performance, "PERF_MODULES:-"),
            ("security_test.sh", &security, "SECURITY_MODULES:-"),
        ] {
            let list = text
                .split(variable)
                .nth(1)
                .and_then(|rest| rest.split('}').next())
                .unwrap_or_else(|| panic!("{script} has no default module list"));
            assert!(
                list.split_whitespace().any(|name| name == module),
                "{script} does not run the module {module}"
            );
        }
    }
}

/// The `'METHOD /path'` handler keys of a k6 file.
fn handler_paths(file: &str) -> Vec<String> {
    const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];
    read(file)
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let quote = line.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
            let (key, rest) = line[1..].split_once(quote)?;
            let (method, path) = key.split_once(' ')?;
            (rest.starts_with(':') && METHODS.contains(&method)).then(|| path.to_owned())
        })
        .collect()
}

/// A k6 file only handles routes of its module: run alone (`K6_MODULE`), a module is checked
/// against the operations its file handles.
#[test]
fn mair_1233_each_k6_file_handles_the_routes_of_its_module_only() {
    let modules = modules();
    for module in modules.keys() {
        let file = if module == "server" {
            "load-test.js".to_owned()
        } else {
            format!("k6/{module}.js")
        };
        let paths = handler_paths(&file);
        assert!(!paths.is_empty(), "{file} handles no operation");
        for path in paths {
            assert_eq!(
                owner(&path, &modules),
                Some(module.as_str()),
                "{file} handles {path}"
            );
        }
    }
}
