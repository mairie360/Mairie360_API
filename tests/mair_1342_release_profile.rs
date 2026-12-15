//! MAIR-1342: the release profile links with thin LTO, one codegen unit and no symbols, and keeps `panic = unwind`.

const MANIFEST: &str = include_str!("../Cargo.toml");

/// The `key = value` settings of `[profile.release]`, whatever the line endings of the checkout:
/// comments (whole-line or after a value) are dropped and quoted keys are unquoted.
fn release_profile() -> Vec<(String, String)> {
    let manifest = MANIFEST.replace("\r\n", "\n");
    manifest
        .split("\n[profile.release]\n")
        .nth(1)
        .expect("Cargo.toml has a [profile.release] section")
        .split("\n[")
        .next()
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            // The values of this section hold no `#`, so everything after one is a comment.
            let line = line.split('#').next().unwrap_or_default().trim();
            let (key, value) = line.split_once('=')?;
            Some((
                key.trim().trim_matches(['"', '\'']).to_owned(),
                value.trim().to_owned(),
            ))
        })
        .collect()
}

#[test]
fn mair_1342_the_release_profile_enables_lto_one_codegen_unit_and_strip() {
    let profile = release_profile();
    for (key, value) in [
        ("opt-level", "3"),
        ("lto", "\"thin\""),
        ("codegen-units", "1"),
        ("strip", "true"),
    ] {
        assert!(
            profile.iter().any(|(k, v)| k == key && v == value),
            "{key} = {value} missing from {profile:?}"
        );
    }
}

#[test]
fn mair_1342_a_panicking_handler_does_not_abort_the_process() {
    assert!(
        !release_profile().iter().any(|(key, _)| key == "panic"),
        "with panic = abort a panicking handler would stop the process instead of its worker"
    );
}
