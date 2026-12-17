#!/usr/bin/env bash

# Runs the Postman collection committed under tests/postman/ with newman
# (docker-compose-integration.yml). The exit code of the `newman` service is the exit code of
# this script, so CI fails on the first failing request (`--bail`). No Postman account or API
# key is needed.
#
# The API under test is the image named by IMAGE_REF. CI sets it to the published
# ghcr.io/mairie360/mairie360-api:dev-<sha> image (the one promoted to staging and prod); when it is
# empty (local usage) the image is built from development.Dockerfile as mairie360-api:local.

# SMOKE=1 (pull requests, `pr_smoke` of CICD's APIs_cicd.yml, MAIR-1440): newman plays only the
# folders of SMOKE_FOLDERS (independent journeys: they set no variable another folder reads) and
# stops before the WebSocket journey and the "OpenAPI coverage" request, which need the whole
# collection. Without SMOKE the full collection runs, as on main and in the staging gates.
SMOKE_FOLDERS=(
    "Service"
    "Every secured operation refuses a missing JWT"
    "Auth"
    "Project"
)
NEWMAN_FOLDER_ARGS=""
if [ "${SMOKE:-}" = "1" ]; then
    for folder in "${SMOKE_FOLDERS[@]}"; do
        NEWMAN_FOLDER_ARGS+=" --folder \"${folder}\""
    done
    echo "==> SMOKE=1: newman plays only:${NEWMAN_FOLDER_ARGS}"
fi
export NEWMAN_FOLDER_ARGS

COMPOSE_FILE="docker-compose-integration.yml"
SERVICE_NAME="newman"

if [ -z "${IMAGE_REF:-}" ]; then
    echo "==> [0/4] IMAGE_REF is empty: building mairie360-api:local from development.Dockerfile..."
    IMAGE_REF="mairie360-api:local"
    docker build -f development.Dockerfile -t "$IMAGE_REF" . || exit 1
fi
export IMAGE_REF
echo "==> API image under test: $IMAGE_REF"

# Fresh Ed25519 key pair for this run: the API gets its public key, the runners tokens signed with
# it like the authentication API signs them (MAIR-680, test_secrets.sh).
# shellcheck source=test_secrets.sh
source "$(dirname "$0")/test_secrets.sh" || exit 1
# The collection's callers (the Postman sandbox cannot sign EdDSA): the seeded Admin (user 1), a
# plain agent (user 2, init-test.sql), a token claiming Core's kid but signed with another key, and
# an expired one.
JWT_ADMIN="$ADMIN_JWT"
JWT_AGENT="$(sign_jwt 2 user 3600)" || exit 1
# A second plain user (user 3, init-test.sql): the third party of the chat journeys.
JWT_THIRD="$(sign_jwt 3 user 3600)" || exit 1
# A Responsable (user 4, init-test.sql): manages the templates it created, not the Admin's.
JWT_RESPONSABLE="$(sign_jwt 4 user 3600)" || exit 1
JWT_FORGED="$(sign_jwt 1 admin 3600 "$(openssl genpkey -algorithm ed25519 2>/dev/null)")" || exit 1
JWT_EXPIRED="$(sign_jwt 1 admin -3600)" || exit 1
# A user that does not exist (the cross-project task list answers 404 to its token, MAIR-262).
JWT_GHOST="$(sign_jwt 2147483647 user 3600)" || exit 1
export JWT_ADMIN JWT_AGENT JWT_THIRD JWT_RESPONSABLE JWT_FORGED JWT_EXPIRED JWT_GHOST

# MAIR-1275: the bundle of document templates the stack publishes to its fake bucket, built like
# the CI of mairie360/Templates builds it, from the templates the API embeds, versioned
# `integration` so the collection can tell it from the embedded copy.
BUNDLE_DIR="$(dirname "$0")/.templates-bundle"
EMBEDDED="$(dirname "$0")/crates/documents/embedded"
rm -rf "$BUNDLE_DIR" && mkdir -p "$BUNDLE_DIR/content" || exit 1
cp -R "$EMBEDDED/templates" "$EMBEDDED/fonts" "$BUNDLE_DIR/content/" || exit 1
printf '{"format": 1, "version": "integration", "commit": null}\n' > "$BUNDLE_DIR/content/manifest.json"
tar -czf "$BUNDLE_DIR/bundle.tar.gz" -C "$BUNDLE_DIR/content" manifest.json templates fonts || exit 1

echo "==> [1/4] Starting the stack and the newman collection..."
# Fresh database on every run (MAIR-474): a volume left by a previous run would hand the
# stack its rows (rows the scan deleted, the previous volume seed) instead of the seed under test.
docker compose -f "$COMPOSE_FILE" down -v --remove-orphans > /dev/null 2>&1
docker compose -f "$COMPOSE_FILE" up -d

echo "==> [2/4] Waiting for the newman collection to finish..."
docker compose -f "$COMPOSE_FILE" wait "$SERVICE_NAME"
EXIT_CODE=$?

# newman cannot open a WebSocket, so the journey over GET /api/v1/chats/ws (frames, ACL,
# eviction) runs next, on the same stack, once the collection passed.
if [ "$EXIT_CODE" -eq 0 ] && [ "${SMOKE:-}" != "1" ]; then
    echo "==> [2/4] Running the WebSocket journey..."
    docker compose -f "$COMPOSE_FILE" --profile journey run --rm ws-journey
    EXIT_CODE=$?
fi

echo "==> [3/4] Report (logs)..."
docker compose -f "$COMPOSE_FILE" logs "$SERVICE_NAME"

echo "==> [4/4] Cleaning up the containers..."
docker compose -f "$COMPOSE_FILE" --profile journey down -v --remove-orphans
rm -rf "$BUNDLE_DIR"

echo "----------------------------------------"
echo "Final exit code: $EXIT_CODE"
echo "----------------------------------------"

exit $EXIT_CODE
