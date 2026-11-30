#!/bin/sh
# Entry point of the ZAP container (docker-compose-security.yml): narrows the contract served by
# the API to the module named by ZAP_MODULE, then runs zap-api-scan.py on it with the arguments
# given. security_test.sh scans the modules one after the other, so ZAP never holds the requests
# and alerts of the whole API at once.
set -e
python3 /zap/wrk/module_spec.py "${SPEC_URL:?SPEC_URL must be set}" /zap/wrk/modules.json \
    "${ZAP_MODULE:?ZAP_MODULE must be set}" /zap/wrk/module-spec.json
exec zap-api-scan.py -t module-spec.json "$@"
