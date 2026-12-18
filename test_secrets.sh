#!/usr/bin/env bash
# Sourced by integration_test.sh, security_test.sh, performance_test.sh and gdpr_marker_test.sh
# (MAIR-428, MAIR-680).
#
# The authentication API of the stack signs the session JWTs with an Ed25519 key (`alg` EdDSA,
# `kid` = RFC 7638 thumbprint of the public key, `iss` mairie360-core, `aud` mairie360) and this
# API checks them with the public key; there is no JWT_SECRET and every HS256 token is refused.
# Each run gets a fresh key pair (unless JWT_PRIVATE_KEY and JWT_PUBLIC_KEY are both exported):
# the private key goes to the authentication API alone, and this script signs with it the tokens
# the runners need, the way that API signs them. No key or token valid anywhere is committed.
#
# Exports JWT_PRIVATE_KEY, JWT_PUBLIC_KEY, TOTP_ENCRYPTION_KEY, INTERNAL_API_TOKEN,
# COMPLIANCE_API_TOKEN and ADMIN_JWT
# (user 1, the Admin seeded by liquibase, valid 2 hours) and defines sign_jwt and sign_jwt_file.
# Needs openssl 3, and node for sign_jwt_file.

if [ -z "${JWT_PRIVATE_KEY:-}" ] || [ -z "${JWT_PUBLIC_KEY:-}" ]; then
    JWT_PRIVATE_KEY="$(openssl genpkey -algorithm ed25519 2>/dev/null)" || return 1
    JWT_PUBLIC_KEY="$(printf '%s\n' "$JWT_PRIVATE_KEY" | openssl pkey -pubout)" || return 1
fi
# Both keys go to the authentication API of the stack; this API only gets the public one.
export JWT_PRIVATE_KEY JWT_PUBLIC_KEY

# Seals the second-factor secrets (base64 of 32 bytes), fresh per run: the Core module and the
# authentication API open the same secrets, so both get it.
if [ -z "${TOTP_ENCRYPTION_KEY:-}" ]; then
    TOTP_ENCRYPTION_KEY="$(openssl rand -base64 32)" || return 1
fi
export TOTP_ENCRYPTION_KEY

# Service secret of the internal routes of the authentication API (`/internal/v1`), which this API
# presents to have a password checked: both get it. At least 32 characters.
if [ -z "${INTERNAL_API_TOKEN:-}" ]; then
    INTERNAL_API_TOKEN="$(openssl rand -hex 32)" || return 1
fi
export INTERNAL_API_TOKEN

# Service secret of the compliance service, which this API presents to have an account erased:
# both get it. At least 32 characters.
if [ -z "${COMPLIANCE_API_TOKEN:-}" ]; then
    COMPLIANCE_API_TOKEN="$(openssl rand -hex 32)" || return 1
fi
export COMPLIANCE_API_TOKEN

# Base64url without padding, from stdin.
b64url() {
    openssl base64 -A | tr '+/' '-_' | tr -d '='
}

# `kid` of the session tokens: RFC 7638 thumbprint of the Ed25519 public key (the last 32 bytes of
# its DER), computed like mairie360_api_lib does.
JWT_KID="$(printf '{"crv":"Ed25519","kty":"OKP","x":"%s"}' \
    "$(printf '%s\n' "$JWT_PUBLIC_KEY" | openssl pkey -pubin -outform DER | tail -c 32 | b64url)" \
    | openssl dgst -sha256 -binary | b64url)" || return 1

# sign_jwt <sub> <role> <ttl-seconds> [private key PEM]: EdDSA JWT with the claims of a session
# token ({ sub, role, exp, iss, aud }, no `sid`), under the `kid` of the run. The optional key signs
# a forgery: a token claiming that `kid` but signed with another key, which the API must refuse.
sign_jwt() {
    local key="${4:-$JWT_PRIVATE_KEY}" header payload input signature
    header="$(printf '{"alg":"EdDSA","typ":"JWT","kid":"%s"}' "$JWT_KID" | b64url)"
    payload="$(printf '{"sub":"%s","role":"%s","exp":%d,"iss":"mairie360-core","aud":"mairie360"}' \
        "$1" "$2" "$(($(date +%s) + $3))" | b64url)"
    # `pkeyutl -rawin` (Ed25519) reads its input from a file, not from a pipe.
    input="$(mktemp)"
    printf '%s.%s' "$header" "$payload" >"$input"
    signature="$(openssl pkeyutl -sign -rawin -in "$input" -inkey <(printf '%s\n' "$key") | b64url)"
    rm -f "$input"
    [ -n "$signature" ] || return 1
    printf '%s.%s.%s' "$header" "$payload" "$signature"
}

# sign_jwt_file <file> <role> <ttl-seconds> <sub>...: writes { "<sub>": "<EdDSA JWT>", ... } to
# <file>, for k6, whose WebCrypto cannot sign Ed25519. Signed by one node process (thousands of
# tokens: one openssl run per token took minutes), with the same header and claims as sign_jwt.
sign_jwt_file() {
    local file="$1" role="$2" ttl="$3"
    shift 3
    # The key reaches this node process only (a prefix assignment: it is not exported, the template keeps
    # it out of the environment of the services).
    JWT_KID="$JWT_KID" JWT_PRIVATE_KEY="$JWT_PRIVATE_KEY" node -e '
const crypto = require("node:crypto");
const fs = require("node:fs");
const [file, role, ttl, ...subs] = process.argv.slice(1);
const key = crypto.createPrivateKey(process.env.JWT_PRIVATE_KEY);
const b64url = (value) => Buffer.from(value).toString("base64url");
const header = b64url(JSON.stringify({ alg: "EdDSA", typ: "JWT", kid: process.env.JWT_KID }));
const exp = Math.floor(Date.now() / 1000) + Number(ttl);
const tokens = {};
for (const sub of subs) {
  const payload = b64url(JSON.stringify({ sub, role, exp, iss: "mairie360-core", aud: "mairie360" }));
  const signature = crypto.sign(null, Buffer.from(`${header}.${payload}`), key).toString("base64url");
  tokens[sub] = `${header}.${payload}.${signature}`;
}
fs.writeFileSync(file, `${JSON.stringify(tokens)}\n`);
' "$file" "$role" "$ttl" "$@"
}

ADMIN_JWT="$(sign_jwt 1 admin 7200)" || return 1
export ADMIN_JWT
