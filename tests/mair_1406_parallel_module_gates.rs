//! MAIR-1406: the staging promotion of mairie360/CICD runs the ZAP scan and the k6 load test as a
//! matrix, one job per module. `scripts/test-modules.sh <zap|k6>` lists the modules (the keys of
//! `tests/modules.json`), and each job runs `security_test.sh` / `performance_test.sh` with
//! `TEST_MODULES=<module>`. These guards fail when the list printed for CI is not the one the
//! scripts loop over, when `TEST_MODULES` does not narrow a run to exactly its modules, or when a
//! failed module no longer fails the run under its name. No Docker: a stub `docker` records what
//! the security script would start.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(name: &str) -> String {
    fs::read_to_string(root().join(name)).unwrap_or_else(|err| panic!("{name}: {err}"))
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("utf-8 stdout")
}

/// The modules of `tests/modules.json`, in file order (the order the scripts run them locally).
fn modules_in_file_order() -> Vec<String> {
    read("tests/modules.json")
        .lines()
        .filter_map(|line| {
            let name = line.strip_prefix("  \"")?.split_once("\": [")?.0;
            Some(name.to_owned())
        })
        .collect()
}

/// Runs `scripts/test-modules.sh <args>` from `dir`.
fn test_modules(dir: &Path, args: &[&str]) -> Output {
    Command::new("bash")
        .arg(root().join("scripts/test-modules.sh"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("bash scripts/test-modules.sh")
}

/// Runs `select_modules "<legacy>"` of `scripts/modules.sh` with `TEST_MODULES` set or unset.
fn select(test_modules: Option<&str>, legacy: &str) -> Output {
    let mut command = Command::new("bash");
    command
        .arg("-c")
        .arg("source scripts/modules.sh && select_modules \"$1\"")
        .arg("select")
        .arg(legacy)
        .current_dir(root())
        .env_remove("TEST_MODULES");
    if let Some(value) = test_modules {
        command.env("TEST_MODULES", value);
    }
    command.output().expect("bash scripts/modules.sh")
}

fn lines(output: &Output) -> Vec<String> {
    stdout(output).lines().map(str::to_owned).collect()
}

fn git_status() -> String {
    let output = Command::new("git")
        .args(["status", "--porcelain", "--ignored"])
        .current_dir(root())
        .output()
        .expect("git status");
    stdout(&output)
}

#[test]
fn mair_1406_test_modules_lists_the_modules_of_modules_json() {
    let expected = modules_in_file_order();
    assert!(expected.len() > 1, "tests/modules.json: {expected:?}");
    assert_eq!(expected[0], "server", "the probes run first");
    let before = git_status();
    for kind in ["zap", "k6"] {
        let output = test_modules(&root(), &[kind]);
        assert!(output.status.success(), "{kind}: {output:?}");
        let text = stdout(&output);
        assert!(text.ends_with('\n'), "{kind}: {text:?}");
        let names = lines(&output);
        assert_eq!(names, expected, "{kind}");
        for name in &names {
            assert!(
                !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{kind}: module name {name:?} is not [a-z0-9-]+"
            );
        }
    }
    // Run from elsewhere, it still reads the file of the repo.
    let output = test_modules(&root().join("tests"), &["k6"]);
    assert_eq!(lines(&output), expected, "{output:?}");
    assert_eq!(
        git_status(),
        before,
        "scripts/test-modules.sh left files behind"
    );
}

#[test]
fn mair_1406_test_modules_refuses_an_unknown_kind() {
    for args in [&[][..], &["zip"][..], &["ZAP"][..]] {
        let output = test_modules(&root(), args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(stdout(&output).is_empty(), "{args:?}: {output:?}");
    }
}

#[test]
fn mair_1406_test_modules_narrows_the_run() {
    let all = modules_in_file_order();
    let cases: [(Option<&str>, &str, Vec<&str>); 9] = [
        (Some("core"), "", vec!["core"]),
        (Some("core,project"), "", vec!["core", "project"]),
        (Some("core project"), "", vec!["core", "project"]),
        (
            Some(" project, core ,project "),
            "",
            vec!["project", "core"],
        ),
        // The variable of the CI matrix wins over the local one.
        (Some("calendar"), "message", vec!["calendar"]),
        // Unset or empty: the local variable, as before MAIR-1406.
        (None, "message elearning", vec!["message", "elearning"]),
        (Some(""), "message", vec!["message"]),
        (
            Some("all"),
            "message",
            all.iter().map(String::as_str).collect(),
        ),
        (None, "", all.iter().map(String::as_str).collect()),
    ];
    for (test_modules, legacy, expected) in cases {
        let output = select(test_modules, legacy);
        assert!(output.status.success(), "{test_modules:?}: {output:?}");
        assert_eq!(lines(&output), expected, "{test_modules:?} / {legacy:?}");
    }
    for (test_modules, legacy) in [(Some("nope"), ""), (Some("core,nope"), ""), (None, "nope")] {
        let output = select(test_modules, legacy);
        assert!(!output.status.success(), "{test_modules:?}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("nope"), "{stderr}");
    }
}

/// Both scripts take their modules from `scripts/modules.sh`, with their local variable as the
/// fallback, before building anything, and hard-code no list of their own.
#[test]
fn mair_1406_scripts_loop_over_the_shared_list() {
    for (script, variable, loop_variable) in [
        ("security_test.sh", "SECURITY_MODULES", "ZAP_MODULE"),
        ("performance_test.sh", "PERF_MODULES", "K6_MODULE"),
    ] {
        let text = read(script);
        let source = text
            .find("source \"$(dirname \"$0\")/scripts/modules.sh\" || exit 1")
            .unwrap_or_else(|| panic!("{script} does not source scripts/modules.sh"));
        let select = text
            .find(&format!(
                "MODULES=\"$(select_modules \"${{{variable}:-}}\")\" || exit 1"
            ))
            .unwrap_or_else(|| panic!("{script} does not select its modules"));
        let build = text.find("docker build").expect("docker build");
        assert!(
            source < select && select < build,
            "{script}: select before the build"
        );
        assert!(
            text.contains(&format!("for {loop_variable} in $MODULES; do")),
            "{script} does not loop over MODULES"
        );
        assert!(
            text.contains(&format!(
                "echo \"==> ${loop_variable}: exit code $MODULE_EXIT\""
            )),
            "{script} does not name the module of each pass"
        );
        assert!(
            !text.contains("MODULES:-server"),
            "{script} hard-codes a module list"
        );
    }
}

/// A scratch directory holding the stub `docker` and the run's working directory.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs `security_test.sh` with a stub `docker` on the PATH that logs each call with the module
/// it was made for and makes `wait` exit with `wait_exit` for `failing_module`.
fn security_run(test_modules: &str, failing_module: &str, wait_exit: u8) -> (Output, String) {
    let scratch = Scratch(
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "mair-1406-{}-{test_modules}-{failing_module}",
            std::process::id()
        )),
    );
    let bin = scratch.0.join("bin");
    let work = scratch.0.join("work");
    fs::create_dir_all(&bin).unwrap();
    // The CICD test files are "already checked out": no clone.
    fs::create_dir_all(work.join("cicd-repo/tests/k6")).unwrap();
    fs::write(work.join("cicd-repo/tests/k6/coverage.js"), "").unwrap();
    let log = scratch.0.join("docker.log");
    let docker = bin.join("docker");
    fs::write(
        &docker,
        format!(
            "#!/usr/bin/env bash\necho \"$ZAP_MODULE $*\" >> '{}'\n\
             if [ \"$4\" = wait ] && [ \"$ZAP_MODULE\" = '{failing_module}' ]; then exit {wait_exit}; fi\n",
            log.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new("bash")
        .arg(root().join("security_test.sh"))
        .current_dir(&work)
        .env("PATH", path)
        .env("IMAGE_REF", "mairie360-api:stub")
        .env("TEST_MODULES", test_modules)
        .env_remove("SECURITY_MODULES")
        .output()
        .expect("bash security_test.sh");
    let calls = fs::read_to_string(&log).unwrap_or_default();
    (output, calls)
}

/// The modules a stub run started a stack for, in order.
fn started(calls: &str) -> Vec<&str> {
    calls
        .lines()
        .filter(|line| line.ends_with(" up -d"))
        .map(|line| line.split(' ').next().unwrap_or_default())
        .collect()
}

#[test]
fn mair_1406_test_modules_runs_exactly_that_module() {
    let (output, calls) = security_run("core", "", 0);
    assert!(output.status.success(), "{output:?}\n{calls}");
    assert_eq!(started(&calls), ["core"], "{calls}");
    // A fresh stack for the pass, torn down with its volumes afterwards.
    let core: Vec<&str> = calls.lines().collect();
    assert!(core[0].ends_with("down -v --remove-orphans"), "{calls}");
    assert!(
        core.last().unwrap().ends_with("down -v --remove-orphans"),
        "{calls}"
    );

    let (output, calls) = security_run("project,calendar", "", 0);
    assert!(output.status.success(), "{output:?}\n{calls}");
    assert_eq!(started(&calls), ["project", "calendar"], "{calls}");

    // `all` does not hide an unknown name, whatever the order.
    for requested in ["bogus", "all bogus", "bogus all", "all,bogus"] {
        let (output, calls) = security_run(requested, "", 0);
        assert!(!output.status.success(), "{requested}: {output:?}");
        assert!(
            calls.is_empty(),
            "{requested}: an unknown module started docker: {calls}"
        );
    }
}

#[test]
fn mair_1406_a_failed_module_fails_the_run_under_its_name() {
    let (output, calls) = security_run("message", "message", 3);
    assert_eq!(output.status.code(), Some(3), "{output:?}\n{calls}");
    let text = stdout(&output);
    assert!(text.contains("==> message: exit code 3"), "{text}");
    assert!(text.contains("(failed modules: message)"), "{text}");
}
