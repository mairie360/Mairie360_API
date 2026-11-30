# Mairie 360 API

The single business API of **Mairie 360** (actix-web + utoipa + `mairie360_api_lib`). It serves, as
modules of one server, what `Core_API`, `Project_API`, `Calendar_API`, `Message_API`,
`ELearning_API` and `Compliance_API` served as separate services.

Authentication is a service of its own, `Auth_API`: it serves every `/api/v1/auth/*` route and
`POST /api/v1/sessions/refresh`, signs the session tokens and shares the Postgres database and the
Redis of this API. This API only checks those tokens (`JWT_PUBLIC_KEY`, no private key) and serves
the accounts, the sessions of a signed-in agent, the second factors and the passkeys. It connects
to Postgres as one role, `mairie360_api` (`DB_USER` / `DB_PASSWORD`), which can neither read a
password hash nor open or renew a session.

| Variable | Role |
| --- | --- |
| `AUTH_API_URL` | Base URL of the authentication API inside the cluster. Required. |
| `INTERNAL_API_TOKEN` | Service secret both APIs hold (at least 32 characters), sent as `X-Internal-Token`. Required. |

With them the API asks `POST {AUTH_API_URL}/internal/v1/passwords/verify` whether a password is the
current one, before a password change, an e-mail change or the removal of a second factor.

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
source ./test_secrets.sh        # key pair, second-factor key and service secret of the stacks
docker compose up --watch       # dev stack: API (hot reload), authentication API, Postgres, Liquibase, Redis, nginx
./integration_test.sh           # newman replaying tests/postman/collection.json on the full stack
./security_test.sh              # ZAP scan of the served OpenAPI document
./performance_test.sh           # k6, one handler per operation
```

Every stack runs the published authentication API next to this one (service `auth`,
`http://localhost:3007` in the dev stack). The dev stack answers on
`http://api.development.mairie360.fr` (through nginx) and `http://localhost:3000`. Swagger UI (`/swagger-ui/`) and `/api-docs/openapi.json` are served only
when `API_DOCS_ENABLED=true`, which the dev and test stacks set.

## CI

`.github/workflows/cicd.yml` calls the reusable `mairie360/CICD` `APIs_cicd.yml` workflow: lint,
build and tests on pull requests; on `main`, the `dev-<sha>` image, the contract package and the
integration, ZAP and k6 stacks.
