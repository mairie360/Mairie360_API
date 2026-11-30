# Mairie 360 API

The single business API of **Mairie 360** (actix-web + utoipa + `mairie360_api_lib`). It serves, as
modules of one server, what `Core_API`, `Project_API`, `Calendar_API`, `Message_API`,
`ELearning_API` and `Compliance_API` served as separate services.

| | |
| --- | --- |
| Crate / binary | `mairie360_api` |
| Image | `ghcr.io/mairie360/mairie360-api` |
| Contract package | `@mairie360/mairie360-api-openapi` |
| Dev port | `3000` |

## Layout

A Cargo workspace: the root package is the server (bootstrap, probes, merged OpenAPI document,
test stacks) and each module is a library crate under `crates/<module>`. See `CLAUDE.md` for the
conventions (routes, tests, stacks, logs).

## Commands

```bash
cargo lint_check                # fmt --all -- --check
cargo check_code                # clippy --all-targets --all-features -- -D warnings
cargo test                      # needs Docker and pull access to ghcr.io/mairie360
cargo cov_test                  # tests + 60 % line coverage gate
cargo open_api > openapi.json   # the merged OpenAPI document
docker compose up --watch       # dev stack: API (hot reload), Postgres, Liquibase, Redis, nginx
./integration_test.sh           # newman replaying tests/postman/collection.json on the full stack
./security_test.sh              # ZAP scan of the served OpenAPI document
./performance_test.sh           # k6, one handler per operation
```

The dev stack answers on `http://api.development.mairie360.fr` (through nginx) and
`http://localhost:3000`. Swagger UI (`/swagger-ui/`) and `/api-docs/openapi.json` are served only
when `API_DOCS_ENABLED=true`, which the dev and test stacks set.

## CI

`.github/workflows/cicd.yml` calls the reusable `mairie360/CICD` `APIs_cicd.yml` workflow: lint,
build and tests on pull requests; on `main`, the `dev-<sha>` image, the contract package and the
integration, ZAP and k6 stacks.
