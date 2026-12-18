#!/usr/bin/env bash

# Runs the k6 load test (docker-compose-performance.yml) against the API. The exit code of the
# `k6-perf-test` service is the exit code of this script: a crossed threshold fails CI.
#
# The API under test is the image named by IMAGE_REF. CI sets it to the published
# ghcr.io/mairie360/mairie360-api:dev-<sha> image (the one promoted to staging and prod); when it is
# empty (local usage) the image is built from development.Dockerfile as mairie360-api:local.

COMPOSE_FILE="docker-compose-performance.yml"
SERVICE_NAME="k6-perf-test"

# Modules to test, chosen before anything is built so that an unknown name fails at once (see the
# loop below).
# shellcheck source=scripts/modules.sh
source "$(dirname "$0")/scripts/modules.sh" || exit 1
MODULES="$(select_modules "${PERF_MODULES:-}")" || exit 1
echo "==> k6 modules: $(echo "$MODULES" | tr '\n' ' ')"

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
# Tokens of the seeded callers of the k6 handlers (k6 cannot sign Ed25519): the Admin, users 2, 3 and 4
# (init-test.sql) and the accounts of the init-perf/<module>.sql seeds. Keep the ranges in step with the
# top of the k6/<module>.js files.
JWT_TOKENS_FILE="$(mktemp --suffix=.json)"
chmod 644 "$JWT_TOKENS_FILE"  # read by the k6 container user
export JWT_TOKENS_FILE
echo "==> Signing the k6 callers' tokens..."
sign_jwt_file "$JWT_TOKENS_FILE" user 7200 1 2 3 4 $(seq 100001 102000) $(seq 103001 103100) $(seq 200001 202000) $(seq 300001 302000) $(seq 400001 402000) $(seq 500001 502000) || exit 1

# Shared CI test files (OpenAPI coverage gate, MAIR-194: ZAP hook and k6 coverage module). CI
# checks mairie360/CICD out as cicd-repo/; locally it is cloned once at the cicd_version pinned in
# .github/workflows/cicd.yml (override with CICD_VERSION, e.g. a branch not released yet).
CICD_DIR="cicd-repo"
if [ ! -f "$CICD_DIR/tests/k6/coverage.js" ]; then
    CICD_VERSION="${CICD_VERSION:-$(sed -n 's/^[[:space:]]*cicd_version:[[:space:]]*\([^[:space:]#]*\).*/\1/p' .github/workflows/cicd.yml | head -n 1)}"
    echo "==> Fetching mairie360/CICD $CICD_VERSION into $CICD_DIR/..."
    rm -rf "$CICD_DIR"
    git clone --quiet --depth 1 --branch "$CICD_VERSION" https://github.com/mairie360/CICD "$CICD_DIR" || exit 1
fi

# Same CPUs as the CI runner (MAIR-474): ubuntu-latest gives 4 vCPU to the API, Postgres, Redis
# and k6 together. Every service of the stack is pinned to the first min(PERF_CPUS, nproc) CPUs
# (PERF_CPUS defaults to 4), so a local run measures what CI will; on the runner it changes nothing.
PERF_CPUS="${PERF_CPUS:-4}"
CPUS=$(nproc)
[ "$CPUS" -gt "$PERF_CPUS" ] && CPUS="$PERF_CPUS"
CPUSET_FILE="$(mktemp --suffix=.yml)"
trap 'rm -f "$CPUSET_FILE" "$JWT_TOKENS_FILE"' EXIT
{
    echo "services:"
    # The compose file requires K6_MODULE; the list of services is the same for every module.
    for service in $(K6_MODULE=server docker compose -f "$COMPOSE_FILE" config --services); do
        printf '  %s:\n    cpuset: "0-%d"\n' "$service" "$((CPUS - 1))"
    done
} > "$CPUSET_FILE"
echo "==> Stack pinned to $CPUS CPUs (PERF_CPUS=$PERF_CPUS)"

# One module at a time: each gets a fresh stack seeded with its own volume (init-perf/<module>.sql)
# and a k6 run of its handlers only, so that Postgres and k6 never hold the load of every module at
# once. The modules are those of tests/modules.json (scripts/modules.sh); TEST_MODULES narrows the
# list (e.g. `TEST_MODULES=core ./performance_test.sh`, one module per job of the CI matrix,
# MAIR-1406), as PERF_MODULES still does locally.
EXIT_CODE=0
FAILED=""
for K6_MODULE in $MODULES; do
    export K6_MODULE
    echo "==> [$K6_MODULE 1/4] Starting the stack and the k6 load test..."
    # Fresh database on every run: a volume left by a previous run would hand the stack its rows
    # (rows the scan deleted, the seed of another module) instead of the seed under test.
    docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" down -v --remove-orphans > /dev/null 2>&1
    docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" up -d

    echo "==> [$K6_MODULE 2/4] Waiting for the k6 load test to finish..."
    docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" wait "$SERVICE_NAME"
    MODULE_EXIT=$?

    echo "==> [$K6_MODULE 3/4] Report (logs)..."
    docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" logs "$SERVICE_NAME"

    echo "==> [$K6_MODULE 4/4] Cleaning up the containers..."
    docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" down -v --remove-orphans

    echo "==> $K6_MODULE: exit code $MODULE_EXIT"
    if [ "$MODULE_EXIT" -ne 0 ]; then
        EXIT_CODE=$MODULE_EXIT
        FAILED="$FAILED $K6_MODULE"
    fi
done

echo "----------------------------------------"
echo "Final exit code: $EXIT_CODE${FAILED:+ (failed modules:$FAILED)}"
echo "----------------------------------------"

exit $EXIT_CODE
