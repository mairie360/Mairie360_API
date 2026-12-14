# shellcheck shell=bash

# Module passes of the ZAP scan (security_test.sh) and the k6 load test (performance_test.sh),
# sourced by both scripts and by scripts/test-modules.sh (MAIR-1406). The modules are the keys of
# tests/modules.json, in file order: that file is the only list (it also says which paths belong to
# which module, see tests/mair_1233_module_runs.rs).

MODULES_JSON="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/tests/modules.json"

# Prints every module, one per line, in the order of tests/modules.json.
all_modules() {
    jq -r 'keys_unsorted[]' "$MODULES_JSON"
}

# Prints the modules a run must test, one per line. TEST_MODULES (set by the CI matrix, one module
# per job) wins; otherwise the script's own variable given as $1 (SECURITY_MODULES or PERF_MODULES,
# kept for local use); otherwise every module. Names are separated by commas or spaces and `all`
# means every module. An unknown name fails (non-zero, message on stderr) instead of running nothing.
select_modules() {
    local requested="${TEST_MODULES:-${1:-}}"
    local known
    known="$(all_modules)" || return 1
    requested="${requested//,/ }"
    local name selected="" every=""
    # Every name is checked before `all` applies: `all bogus` fails like `bogus all`.
    for name in $requested; do
        if [ "$name" = "all" ]; then
            every=1
            continue
        fi
        if ! grep -qxF -- "$name" <<< "$known"; then
            echo "Unknown module '$name' (known: $(paste -sd ' ' <<< "$known"))" >&2
            return 1
        fi
        grep -qxF -- "$name" <<< "$selected" || selected="$selected$name"$'\n'
    done
    if [ -n "$every" ] || [ -z "$selected" ]; then
        printf '%s\n' "$known"
    else
        printf '%s' "$selected"
    fi
}
