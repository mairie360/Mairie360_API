//! MAIR-1489: `sign_jwt_file` of `test_secrets.sh` signs the tokens of the k6 handlers in one node
//! process (one openssl run per token took 3 minutes for the ~8 100 tokens of
//! `performance_test.sh`). The tokens must stay what `sign_jwt` signs: same header and claims,
//! and a signature the public key of the run verifies.

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

/// Runs `script` in bash with `test_secrets.sh` sourced from the repository root.
fn run(script: &str) -> (String, Duration) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let started = Instant::now();
    let output = Command::new("bash")
        .arg("-c")
        .arg(format!("set -eo pipefail; source ./test_secrets.sh; {script}"))
        .current_dir(root)
        .output()
        .expect("bash runs");
    assert!(
        output.status.success(),
        "script failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    (String::from_utf8(output.stdout).expect("utf-8 output"), started.elapsed())
}

#[test]
fn mair_1489_file_tokens_match_sign_jwt_and_verify_with_the_public_key() {
    let script = r#"
dir="$(mktemp -d)"; trap 'rm -rf "$dir"' EXIT
sign_jwt_file "$dir/tokens.json" user 3600 2 3
reference="$(sign_jwt 2 user 3600)"
printf '%s' "$reference" > "$dir/reference.jwt"
printf '%s\n' "$JWT_PUBLIC_KEY" > "$dir/public.pem"
DIR="$dir" node -e '
const fs = require("node:fs");
const assert = require("node:assert");
const dir = process.env.DIR;
const tokens = JSON.parse(fs.readFileSync(`${dir}/tokens.json`, "utf8"));
const reference = fs.readFileSync(`${dir}/reference.jwt`, "utf8");
const decode = (part) => JSON.parse(Buffer.from(part, "base64url").toString());
const [refHeader, refPayload] = reference.split(".").slice(0, 2).map(decode);
const [header, payload, signature] = tokens["2"].split(".");
assert.deepStrictEqual(Object.keys(tokens), ["2", "3"]);
assert.deepStrictEqual(decode(header), refHeader);
assert.strictEqual(decode(tokens["3"].split(".")[1]).sub, "3");
const { exp: refExp, ...refClaims } = refPayload;
const { exp, ...claims } = decode(payload);
assert.deepStrictEqual(claims, refClaims);
assert.ok(Math.abs(exp - refExp) <= 5, "exp differs");
fs.writeFileSync(`${dir}/message`, `${header}.${payload}`);
fs.writeFileSync(`${dir}/signature`, Buffer.from(signature, "base64url"));
console.log("PARITY");
'
openssl pkeyutl -verify -pubin -inkey "$dir/public.pem" -rawin -in "$dir/message" -sigfile "$dir/signature"
"#;
    let (stdout, _) = run(script);
    assert!(stdout.contains("PARITY"), "{stdout}");
    assert!(stdout.contains("Signature Verified Successfully"), "{stdout}");
}

#[test]
fn mair_1489_signs_the_tokens_of_performance_test_in_seconds() {
    // The ranges of the k6 handlers: ~8 100 tokens, 3 minutes with one openssl run per token.
    let script = r#"
dir="$(mktemp -d)"; trap 'rm -rf "$dir"' EXIT
sign_jwt_file "$dir/tokens.json" user 7200 1 2 3 4 $(seq 100001 102000) $(seq 200001 202000) $(seq 300001 302000) $(seq 400001 402000)
node -e 'console.log("COUNT", Object.keys(JSON.parse(require("node:fs").readFileSync(process.argv[1]))).length)' "$dir/tokens.json"
"#;
    let (stdout, elapsed) = run(script);
    assert!(stdout.contains("COUNT 8004"), "{stdout}");
    assert!(elapsed < Duration::from_secs(30), "signing took {elapsed:?}");
}
