#!/usr/bin/env bash

# Lists the module passes of one gate, one name per line and nothing else on stdout (MAIR-1406).
# The staging promotion of mairie360/CICD runs one ZAP or k6 job per name, with TEST_MODULES set to
# it. Usage: scripts/test-modules.sh <zap|k6>. Read-only: needs bash and jq, no Docker.

set -euo pipefail

case "${1:-}" in
    zap | k6) ;;
    *)
        echo "Usage: $0 <zap|k6>" >&2
        exit 2
        ;;
esac

# shellcheck source=scripts/modules.sh
source "$(dirname "$0")/modules.sh"
# ZAP and k6 split the API the same way.
all_modules
