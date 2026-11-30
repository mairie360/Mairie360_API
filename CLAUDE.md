# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

`Mairie360_API` is the single business API of Mairie 360. It replaces `Core_API`, `Project_API`,
`Calendar_API`, `Message_API`, `ELearning_API` and `Compliance_API`: each of them becomes a module
served by one actix server, documented by one OpenAPI document and published as one image
(`ghcr.io/mairie360/mairie360-api`) and one contract package (`@mairie360/mairie360-api-openapi`).
The dedicated auth API only signs users in and out; users, sessions, second factors, passkeys,
roles and groups are served here.

The repo is a **Cargo workspace**. The root package `mairie360_api` is the server: `src/main.rs`,
the probes, the merged `endpoints/swagger.rs::ApiDoc` and the test stacks. Each module is a library
crate under `crates/<module>` (`core`, `project`, `calendar`, `message`, `elearning`,
`compliance`), added to `[workspace] members` and to the server's dependencies when it is taken
over. A module keeps the layout it had as an API (`src/endpoints/` mirroring the URL path,
`src/database/<resource>/<op>/view.rs`) and exposes a `config()` the server mounts and a utoipa
document the server nests. Until the modules land, `v1` is an empty scope.

Routes keep the paths they had in the former APIs, under `/api/v1`. Where two APIs used the same
path, the module route moves under a sub-path of its own domain: `GET /api/v1/search` is the one
global search and each module's search sits under its domain, `/api/v1/admin/users` is Core's, and
the chat routes Message mounted on the bare `/api/v1/` get their own segment. `/health`, `/ready`,
Swagger UI and `/api-docs/openapi.json` exist once, for the whole API.

Each module keeps the Postgres role of its former API (Database's `api_roles.sql`) and gets an
`AppState` of its own, i.e. its own connection pool: `src/modules.rs::ModuleStates` builds them at
startup from `<MODULE>_DB_USER` / `<MODULE>_DB_PASSWORD` (`PROJECT_DB_USER`, ...; host, port and
database name are the shared `DB_*`), and the module's `endpoints::mount(cfg, Some(&state))` binds
every scope of the module to it. The server's own state (`DB_USER` / `DB_PASSWORD`, `core_api`)
serves what sits in front of the modules: the JWT gate, the rate limiter and the probes. A query
outside the grants of a module fails with `permission denied` whatever the other modules may do
(`tests/mair_1233_modules_test.rs`); the compose stacks pass one `-D<role>_password` per role to
Liquibase. `/ready` checks the pool of every module and names the one that does not answer
(`not ready: postgres (project)`).

Taking over a module: copy the API's `src/` (without `main.rs`) and `tests/` (without the
repo-level guards and `postman/`) into `crates/<module>`, keep its crate name (`project_api`), turn
its top-level `config()` functions into `scope()` functions mounted by `endpoints::mount`, move
the routes that collide, then add the crate to `[workspace] members`, the server's dependencies,
`ModuleStates`, `endpoints/v1/mod.rs`, the module list of `swagger.rs::ApiDoc`, both `Dockerfile`s
(one `COPY crates/<module>/Cargo.toml` line each) and every compose file. Its newman folders go
under one folder of `tests/postman/collection.json`, its k6 handlers into `load-test.js` and its
seeds into `init-test.sql` and `init-perf/<module>.sql`. `swagger.rs::merge_module` panics when two modules
document the same path or two different schemas under one name: rename, never ignore.

Modules taken over so far: **Project** (`crates/project`, role `project_api`; its search moved from
`/api/v1/search` to `/api/v1/projects/search`) and **Calendar** (`crates/calendar`, role
`calendar_api`; its search moved to `/api/v1/calendar/search`, and `/calendar` is now a scope
holding the calendar view and that search).

**Message** (`crates/message`, role `message_api`): every route it mounted on the bare `/api/v1/`
now sits under `/api/v1/chats/` (`/chats/`, `/chats/{chat_id}/…`, `/chats/direct/`, `/chats/unread/`,
`/chats/search`, `/chats/ws`). Its realtime side (the WebSocket connections of the instance, the
Redis relay between instances and the event listener) is started once by
`message_api::MessageModule::start`, called from `ModuleStates::from_env`; its scope carries both
the module's state and that realtime state. Because the WebSocket route is opened with values in
its query string, `main.rs` hides the query string from the request span (`hide_query` /
`restore_query`, `RedactedRootSpanBuilder`). `tests/websocket/journey.mjs` runs after newman in
the integration stack (`ws-journey`, profile `journey`), and `tests/mair_661_websocket_stacks.rs`
keeps the stacks covering the socket.

**ELearning** (`crates/elearning`, role `elearning_api`): `/api/v1/formations/**` is unchanged, its
search is `/api/v1/formations/search`, and its administration routes left `/api/v1/admin/` to Core:
they are `/api/v1/admin/elearning/{formations,stats,users}/…`, a scope mounted before Core's
`/admin`. `elearning_api::ElearningModule` holds the module's state and its file storage
(`S3_BUCKET`, `S3_REGION`, `S3_ENDPOINT`, `S3_ACCESS_KEY`, `S3_SECRET_KEY`, `S3_PRESIGN_TTL_SECS`:
required, the API refuses to start without them; it only signs URLs, the stacks use throwaway
credentials). Its `AdminMiddleware` reads the state of the application, so
`tests/routing_test.rs` gives one. A k6 module may export `readBudgets` for the reads that need a
budget of their own.

**Core** (`crates/core`, role `core_api`): users, sessions and authentication, roles, groups,
resource access and their administration, taken over whole (what belongs to the dedicated auth API
leaves later). Its routes keep their paths (`/auth`, `/sessions`, `/user`, `/groups`, `/roles`,
`/ressources`, `/admin`); its search is `/api/v1/user/search`. It runs on the state of the server
(same Postgres role, no second pool): `core_api::CoreModule::start` only reads its configuration
(e-mails through Resend, `RATE_LIMIT_ENABLED`, `TOTP_ENCRYPTION_KEY`, `WEBAUTHN_RP_ID` /
`WEBAUTHN_RP_ORIGIN`), starts the sweep of the session alerts and registers its own types in the
application. `POST /api/v1/sessions/refresh` needs no JWT and is configured before the `/api`
scope (`core_api::endpoints::public_config`). The image also ships `/app/invite-passwordless`.

- **Session check**: every module trusts the lib's `JwtMiddleware`, which reads the state of the
  session in Redis and asks the database only when Redis has no answer (key missing or Redis down).
  The server does not wrap Core's former `session_guard` (a database check on every request); the
  guard and its tests are still in the crate, unused by the server.
- **Rate limits**: see "Rate limiting" below; the sign-in, password and second-factor routes also
  keep the limits Core applies itself per address, per account and per user
  (`core_api::rate_limit`).
- **Stacks**: a fake Resend (WireMock, `tests/fake-resend/`) in every stack, and in the
  integration stack a `jwt-signer` (`tests/postman/jwt-signer.js`) that signs the JWTs the `Core`
  folder of the collection forges for the accounts it creates; that folder carries its own
  pre-request script. k6: `k6/core.js` declares two `coverageSets` (the GDPR exports at a low
  rate, the second-factor policy alone at the end), which `load-test.js` keeps out of the reads
  and writes. `tests/k6_coverage_test.rs` fails in `cargo test` when an operation of the contract
  has no k6 handler, or two.

**ZAP and k6 run one module at a time**, to keep the memory of a run low. `tests/modules.json`
maps each module (`server` for the probes and the global search, `core`, `project`, `calendar`,
`message`, `elearning`) to its path prefixes, the longest prefix winning.

- `security_test.sh` loops over the modules (`SECURITY_MODULES` narrows the list): a fresh stack
  per module and a ZAP scan of the contract narrowed to it (`tests/zap/scan_module.sh` and
  `module_spec.py`, mounted in the ZAP container; the coverage hook reads the same narrowed file).
- `performance_test.sh` loops the same way (`PERF_MODULES`): a fresh stack seeded with
  `init-test.sql` and `init-perf/<module>.sql`, then k6 with `K6_MODULE=<module>`, which keeps the
  handlers, fixtures and scenarios of that module and checks the coverage against its operations.
  Without `K6_MODULE` k6 runs every module together (stress runs by hand).
- A script fails when one module fails, and names the failed modules at the end.
- `tests/mair_1233_module_runs.rs` checks that every path of the contract belongs to one module,
  that each module has its seed and its place in both scripts, and that a k6 file only handles
  routes of its module. Adding a module: a line in `tests/modules.json`, `init-perf/<module>.sql`,
  `k6/<module>.js` and the two default lists.

**Rate limiting** (`src/rate_limit.rs`): there is no budget shared by every route. A caller (the
user, or the address of an anonymous caller) has one budget **per route**, a route being a method
and a path whose ids are replaced by `{}` (`GET /api/v1/projects/{}/tasks/{}/`). Every route gets
the default budget (`RATE_LIMIT_PER_SECOND`, default 20, bursts of `RATE_LIMIT_BURST`, default 50;
`0` disables the limiter, which the load, scan and replay stacks do), and `ROUTE_BUDGETS` gives a
route a budget of its own when its needs differ (costly or sensitive routes are tighter, searches
somewhat tighter, the chat routes the fronts poll looser): add a line there with the reason;
`tests/mair_1233_modules_test.rs` refuses a budget whose route is not in the contract. The contract
documents the `429` on every protected operation that does not document its own.

**Global search** (`src/endpoints/v1/search.rs`): `GET /api/v1/search` asks the search of every
module at once (`<module>::endpoints::v1::search::endpoint::search_items`, each on the state of its
module), merges the items (titles starting with the term first, then the most recent) and bounds
the whole answer by `limit`. A module that cannot search does not fail the others: the answer is
still `200` and `failed_modules` names it, so the client can tell the list is partial; only when
every module fails is the answer `500`. Each module keeps its own search under its domain.

The contract is merged as JSON (`swagger.rs::ApiDoc::openapi()` returns a `serde_json::Value`): a
schema two modules define differently under one name is renamed after its module in each of them
(`MessageUser`, `ProjectUser`) and every `$ref` follows; schemas that are identical or unique keep
their name.

Every former API documented a `global_search` operation and `GlobalSearch*` schemas of its own
shape: a module names them after itself in the merged contract (`#[schema(as = CalendarSearchItem)]`,
`operation_id = "search_calendar"`); `tests/mair_1233_modules_test.rs` refuses a duplicate
`operationId`.

Shared test accounts (`init-test.sql`): user 1 Admin, users 2 and 3 plain `User`, user 4
`Responsable` (`jwt_responsable` in newman, `RESPONSABLE_ID` in k6). A module whose former API
seeded the same ids with other roles is remapped to these when it is taken over (Calendar's
Responsable was user 3). The k6 handlers live in `k6/<module>.js` and are composed by
`load-test.js`; the GDPR marker, journey and erase steps of a module are appended to the shared
`gdpr-*.yaml` files.

## Commands

Same aliases as the siblings (`.cargo/config.toml`): `cargo lint_check`, `cargo lint_fix`,
`cargo check_code` (clippy `-D warnings`), `cargo test` (Docker + GHCR pull access, testcontainers
via `mairie360_api_lib::test_setup::queries_setup::get_shared_db`), `cargo cov_test` (60 % line
gate, only `main.rs` and `lib.rs` excluded: handlers and validation count, test them), `cargo open_api`
(OpenAPI JSON on stdout).

Tests run the code as the API's own Postgres role, like in staging (MAIR-556). `get_shared_db()` hands back the
**superuser** URL of the shared testcontainer, for fixtures only (creating, seeding, granting a probe table); the
code under test (`AppState`, query views) connects with `tests/common::api_db_url()`, i.e. the lib's
`get_shared_db_as(API_DB_ROLE)` (`http_setup::test_app_state_as` for endpoint tests). A query outside the grants of
Database's `api_grants.sql` then fails the test with `permission denied` (SQLSTATE `42501`): add the grant there,
never connect the code under test as the superuser. `tests/db_role_test.rs` checks the role is the one in use, not
a superuser, and is refused a table it is not granted (pick one for the new API's role). The compose stacks connect
the API as its role too (`-D<role>_password` passed to Liquibase, Database image `3.4.0` or later);
postgres, liquibase and the seeder keep the superuser.

Tests run in parallel (MAIR-1002): there is no `#[serial]`. The tests share the seeded database of
`get_shared_db()` and keep to rows of their own (unique markers). A test that depends on, or changes, what the
others see (a count of administrators, the whole `users` table, a sequence reset, a migration over every account)
takes a database of its own with `mairie360_api_lib::test_setup::isolated::isolated_db()`: a copy of the seeded
template (about 0.2 s), dropped when the guard is dropped, whose URLs are `db.url()` (superuser, fixtures) and
`db.url_as("<role>")`. `isolated_redis()` gives a Redis client with its own key prefix on one container shared by
the process. Only a test that sets a process environment variable keeps `#[serial(<group>)]`. The dependencies are
compiled with `opt-level = 3` (`[profile.dev.package."*"]`): the code of the crate stays in debug, which is what the
coverage measures, while argon2 and the TLS stack no longer dominate the run.

`tests/queries/mod.rs` is empty on purpose (MAIR-533): the `integration_test` binary has no test until the API gets its
first query view, and each view then adds a `mod <name>;` there with a test against the database. An empty binary proves
nothing; `routing_test.rs` fails when the contract has no operation, so a scaffold without routes cannot pass silently.

Access denials are tested, not assumed (MAIR-419): `tests/auth_gate_test.rs` checks the JWT gate in front of
`/api` (no token, forged, expired, malformed, unknown or archived account, percent-encoded path; an HS256 token or one without Core's audience since MAIR-680). The lib answers
`401` for a bad token and `404` for a well-signed token naming an unknown or archived account. Every new endpoint
adds its own negative tests next to the positive ones: non-admin on an admin route, another user reading /
modifying / deleting the resource, an id in the body that differs from the id in the URL.

End-to-end harnesses (what CI runs on `main` after the dev release; each spins up its own stack from a
standalone compose file, so env/image changes must be mirrored in all of them): `./integration_test.sh`
(`docker-compose-integration.yml`, newman replaying `tests/postman/collection.json` with
`tests/postman/environment.json`), `./security_test.sh` (ZAP), `./performance_test.sh` (k6). The
collection is a Postman v2.1 export; `integration_test.sh` signs its EdDSA JWTs with the run's key
(`test_secrets.sh`, the Postman sandbox cannot sign EdDSA) and the compose file passes them with `--env-var`:
`jwt_admin` for the seeded Admin, `jwt_agent` for user 2 from `init-test.sql`, plus `jwt_forged` (Core's `kid`,
another key) and `jwt_expired`; the pre-request script only forges `jwt_hs256`, which must be refused (MAIR-680).
A new API only adds requests for its endpoints. `baseUrl` is
overridden with `--env-var` by the compose file; the committed default targets `localhost:3000`.

Split of the tests (MAIR-262), the same in every API: `cargo test` (unit and handler tests) validates the code,
newman validates that the running image works. A generated API's collection holds, for **every operation of its
spec**, the success case and one case per documented `400` / `401` / `403` / `404` / `409` / `412`, chained in
business journeys; `429` / `500` / `502` / `503` stay in the handler tests. Three collection-level scripts, kept
identical in every API collection (copy them from here or from a sibling, never fork them), back it:

- the collection pre-request loads `/api-docs/openapi.json` once, and the collection test checks every answer
  against it: documented operation, documented status, content type, and the JSON body against the response schema
  (`$ref`s inlined). A request opts out with `pm.variables.set('openapi_contract', 'skip')`, saying why: here, the
  `Auth` requests check the JWT gate on the bare `/api/v1/` scope, which documents no operation. **A generated API
  points them at one of its operations and drops the opt-out**;
- `Every secured operation refuses a missing JWT` replays every `jwt`-secured operation of the spec without a token
  and expects a documented `401 text/plain`;
- `OpenAPI coverage`, the last request, fails when an operation has no success case or a documented status above was
  never answered, and when an entry of the collection variable `openapi_coverage_exceptions` (`"METHOD /path STATUS":
  "reason"`, `2xx` for the success) is no longer needed.

So a new endpoint fails the integration stack until the collection tests it. `endpoints::config` registers a
`PathConfig`: a path id that does not parse answers `400 text/plain` `Invalid path: ids are integers.` (actix answers
`404`), and `endpoints::headers::default_headers()` gives `text/plain; charset=utf-8` to the plain-text answers that
set no content type.

In those three stacks the API service is `image: ${IMAGE_REF}` (no `build:` block): CI sets `IMAGE_REF` to the
published `ghcr.io/mairie360/mairie360-api:dev-<sha>` image, and the scripts build `mairie360-api:local` from
`development.Dockerfile` when it is empty. That image is distroless (no shell, no curl), so readiness is a
`mairie360-ready` sidecar polling `/ready` that dependent services wait on (`service_completed_successfully`). Every
stack sets `API_DOCS_ENABLED=true` (shared `x-common-env` anchor): without it the API serves neither Swagger UI nor
`/api-docs/openapi.json`, which newman, ZAP and k6 read.

The ZAP scan is authenticated and blocking: `security-scan` waits for the `seeder`, injects `ADMIN_JWT`
(`sub=1`, an EdDSA token `security_test.sh` signs with the run's key, see `test_secrets.sh`) on every request
and fails on any alert not set to `IGNORE` / `OUTOFSCOPE` in `.zap/rules.tsv` (no `-I`; the file is the same in
every API). `-O http://<service>:<port>` is required, the spec's `servers` being unreachable from the ZAP
container. ZAP fuzzes every field from the spec examples, so an example that does not deserialize or a `500`
(value too long for its column, NUL byte, unmapped constraint violation) fails the job: fix the example or validate
the input, don't silence the alert. Do not reject `<` / `>` in free text to please ZAP (MAIR-426): a value echoed
in a JSON body served with `nosniff` is not an XSS, escaping is the front's job. If ZAP reports such a reflection,
set that rule to `IGNORE` in `.zap/rules.tsv` with the reason, in every API.

Both the ZAP and k6 stacks carry the OpenAPI coverage gate (MAIR-194) from mairie360/CICD `tests/`, available
as `cicd-repo/` (checked out by CI, cloned by the scripts at the pinned `cicd_version` otherwise, override with
`CICD_VERSION`; gitignored). ZAP runs with `--hook zap_hooks.py` and fails when an operation of the served spec was
never reached, or when an operation requiring `jwt` only got 401/403. The auth rule relies on the spec:
`endpoints/swagger.rs::SecurityAddon` declares the `jwt` bearer scheme (the name every API uses) at the top level
and marks every operation outside `/api/` public (`security: []`), mirroring `main.rs`.

Session tokens: the Core module of this API signs them with its Ed25519 key (`EdDSA`, `kid` = RFC 7638
thumbprint, `iss` `mairie360-core`, `aud` `mairie360`) and every module checks them with the lib. The API needs
`JWT_PRIVATE_KEY` (Ed25519 PKCS#8 PEM) and `JWT_PUBLIC_KEY` (its public key, several `PUBLIC KEY` blocks during a
rotation, `\n`-escaped line breaks accepted); there is no `JWT_SECRET` and every HS256 token is refused. The lib
refuses to start with its committed test key. The `cargo test` tests sign their tokens with the lib's test key pair
(`tests/session_tokens/`).

- Every stack, the dev one included, takes the key pair from the shell: the `*_test.sh` scripts source
  `test_secrets.sh`, which generates a fresh pair and a `TOTP_ENCRYPTION_KEY` per run, exports them for the API and
  signs the runners' tokens (`sign_jwt <sub> <role> <ttl> [key]`, `sign_jwt_file` for k6, whose WebCrypto cannot
  sign Ed25519). For the dev stack, `source ./test_secrets.sh` before `docker compose up --watch`. Nothing is
  committed: run the scripts rather than `docker compose up` on the test files.

`load-test.js` is built on `coverage.js`: one handler per operation (`"METHOD /path"`), k6 aborts at init
otherwise; the spec it reads is the one served by the image under test, saved into the `openapi-spec` volume by
`mairie360-ready`. Same shape as the five APIs (MAIR-195): the spec is split by HTTP method into a `reads` scenario
(GET, ramp up to 20 VUs, against fixtures created in `setup()` and removed in `teardown()`) and a `writes` scenario
(every other method, 2 VUs, each handler creating what it needs through `fixture()` and deleting it afterwards, so
handlers are order-independent), one `p(95)` threshold per `op` tag (200 ms reads, 500 ms writes) and
`http_req_failed < 1%`. k6 waits for the `seeder`, which runs with `ON_ERROR_STOP`. **Adding an endpoint = adding
its handler in `load-test.js`** (`readHandlers` or `writeHandlers`), nothing to do for ZAP. Seed in `init-test.sql`
the rows the spec's path examples point at (ZAP builds its requests from them) and only what the API cannot create.

Every leaf handler is mounted as `#[get("/")]` (etc.) inside its segment scope, so its URL ends with `/`: its
`#[utoipa::path]` must say `path = "/"` when the parent `doc.rs` nests it without a trailing slash, otherwise the
spec documents a URL actix answers `404` to. `tests/routing_test.rs` checks every published operation against the
mounted routes and catches it.


Personal data stays out of the logs (MAIR-290): `request_log::request_logger()` replaces actix's
`Logger::default()` (whose `%r` logs the query string), and a log describes an error by its type and
context, never by the value it received. `gdpr_marker_test.sh` (`gdpr-marker.yaml` +
`docker-compose-gdpr-marker.yml`, engine in mairie360/CICD `tests/gdpr/marker`, run by CICD's
`gdpr_marker` job on the staging image) plays a journey with a marker user and fails when one of its
values reaches a container log: each module replaces the two placeholder steps with its own flows,
deliberate errors included.
## Layout

- `src/main.rs` starts logs and traces with the lib's `init_telemetry`, builds `AppState` from `REDIS_URL` +
  `DB_*` (the Postgres URL goes through `database::pg_url::build_pg_url`, which percent-encodes user, password and database name), serves Swagger UI at
  `/swagger-ui/` and the spec at `/api-docs/openapi.json` (the ZAP scan target) only when `API_DOCS_ENABLED=true`
  (never in production: consumers use the published package), mounts the public probes and
  `endpoints::config` under `/api` wrapped in the lib's `JwtMiddleware` and, inside it, in `rate_limit_middleware` (per user: `RATE_LIMIT_PER_SECOND`, default 20, `0` disables it, `RATE_LIMIT_BURST`, default 50, `429` with `Retry-After`, counters per pod; the ZAP, k6 and GDPR stacks disable it; `RateLimitAddon` in `swagger.rs` documents the `429`). On a `429` the lib logs the limiter key at `warn` (`User(<internal id>)`, or the address of an anonymous caller): kept on purpose, a pseudonymous id lets operations spot who loops; logs are internal and short-lived.
- `src/endpoints/health.rs`: `GET /health` is the liveness probe (always `200 OK`, no dependency checked, so a
  Postgres outage does not restart every pod); `GET /ready` is the readiness probe (`SELECT 1` through
  `database::ping` and a Redis read, 2 s timeout each, `503 not ready: <deps>` otherwise). Point Kubernetes'
  `livenessProbe` at the first and `readinessProbe` at the second. At startup `main.rs` waits for Postgres
  (`health::wait_for_postgres`, 10 tries about 30 s in all) and exits with an error when it never answers: the lib
  would otherwise start without a pool and answer `500` to everything (MAIR-423). Since `mairie360_api_lib` 3.0
`AppState::new` itself panics when Postgres stays unreachable for `DB_CONNECT_TIMEOUT` seconds, so a state cannot
be built on an unreachable database (`tests/health_test.rs::startup_refuses_an_unreachable_postgres`). Redis stays optional at startup
  (the cache degrades to Postgres), `/ready` still reports it.
- `src/endpoints/` mirrors the URL path: each node has `mod.rs` (`config()`), and leaves have
  `endpoint.rs` (handler + `trigger_*` + error enum implementing `ResponseError` and
  `From<ApiLibError>`), `view.rs` (DTOs, private fields + getters) and `doc.rs` (utoipa), nested
  up to `endpoints/swagger.rs::ApiDoc` (prefix `/api/v1`).
- `src/endpoints/validation.rs`: request views with text fields implement `Validate` (length matching the
  Postgres column, no control character; `<`, `>` and `&` are legitimate text) and handlers extract them with
  `ValidatedJson` / `ValidatedQuery` instead of `web::Json` / `web::Query`, which answer `400` naming the field.
  Map the lib's `DbError::ForeignKeyViolation` / `UniqueViolation` to `4xx`, never `500`: call
  `endpoints::db_error::classify_db_error("<resource>/<op>", &e)` and map each `DbFailure` (`NotFound`, `Conflict`,
  `InvalidReference`, `Internal`) to a variant of the handler's error enum. Never `.map_err(|_| ...)`: the
  helper logs the cause, `Internal` at `error` (MAIR-421).
- Logs go through `tracing`, set up by the lib's `init_telemetry` (see "Logs and observability" below), which
  also carries actix's request log. No `println!` / `eprintln!` in new code. Responses carry
  `X-Content-Type-Options: nosniff` (`DefaultHeaders` in `main.rs`).
- Ids: path and body ids are `u64` in the API and `INT4` in Postgres. Convert with the lib's `id_to_sql` /
  `id_from_sql` (or `i32::try_from` answering `400`), never `as i32`: `2^32 + 1` would wrap to `1` and alias
  another row (MAIR-422). `lib.rs` and `main.rs` deny `clippy::cast_possible_truncation`, `cast_possible_wrap`
  and `cast_sign_loss`, so `cargo check_code` refuses the cast; do not silence them.
- Lists are bounded (MAIR-425): a list route takes `endpoints::pagination::PageParams` (`limit` 1-500, default
  100, `offset`) and runs `LIMIT` / `OFFSET` from `page()`, answering the page plus `total`; a feed that grows
  forever (messages, history) pages by cursor instead; a time-range query caps the width of the range. Rate
  limiting is not done per API: every call comes from a BFF, so a per-IP limit here would throttle all users at
  once. It belongs to the ingress / BFF layer.
- `src/database/<resource>/<op>/view.rs`: query views implementing `ApiRequestDto`, run through
  `state.get_smart_db()`. `fetch_one`/`fetch_all` SQL must return one JSON column
  (`SELECT to_jsonb(t) FROM (...) t`).
- A write spanning several queries, and an access check followed by the action it guards, runs in one
  transaction (MAIR-420): `let mut tx = state.get_smart_db().begin().await?;`, the queries on `tx`, then
  `tx.commit().await?`. An early `?` drops `tx` and rolls back what already ran; never compensate by hand with a
  `DELETE` whose error is ignored. A single CTE statement is fine too. `tests/transaction_test.rs` is the example.

## Logs and observability (MAIR-503)

Logs and traces come from `mairie360_api_lib::logging::telemetry` (feature `otel`), shared by every API: `main.rs`
only calls `init_telemetry("mairie360-api")` first
thing and keeps the guard until exit. Read the lib for the details.

- Logs on stdout in the format of every API: coloured text (`RUST_LOG`, default `info`), one JSON object per line
  with `LOG_FORMAT=json`. The request root span is hidden from them (it holds the client address and query string).
- Traces over OTLP/HTTP, opt-in: nothing is exported unless `OTEL_EXPORTER_OTLP_ENDPOINT` (or
  `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`) is set, `OTEL_SDK_DISABLED=true` forces it off, a failing exporter is
  logged and never stops the API. The endpoint is an agent relaying to Scaleway Cockpit (OTel Collector or Grafana
  Alloy, e.g. `http://alloy:4318`); `OTEL_SERVICE_NAME` defaults to the name given to `init_telemetry`. The
  commented block of `docker-compose.yml` shows the variables.
- `main.rs` wraps the app in the lib's `TracingLogger` next to the request log (`middleware::Logger`, kept), so
  requests refused by `JwtMiddleware` get a span too. Root spans are named `<METHOD> <route pattern>` and continue
  an incoming `traceparent`. The SQL appears as span **events** (`db.statement` with `$n` placeholders, never the
  values). The lib's `Redact` drops `http.client_ip` and the query string before export: build test providers with
  `telemetry::tracer_provider`, never `SdkTracerProvider::builder()`.
- Never add `opentelemetry*` / `tracing-actix-web` / `tracing-opentelemetry` to `Cargo.toml`: use the lib's
  re-exports (`telemetry::opentelemetry`, `telemetry::opentelemetry_sdk`), its versions are coupled.
  `tracing-subscriber` is only a dev-dependency, for the test subscriber.
- `tests/telemetry_test.rs` asserts the span of a request through `TracingLogger` and the JWT gate (status, route,
  continued trace id, no query string, no client address) and of a `401`. A new API points it at one of its routes
  and also checks the SQL events (see Project API's `tests/endpoints/telemetry.rs`); the redaction of logs and spans
  is tested in the lib.

## CI and Renovate

`.github/workflows/cicd.yml` calls `mairie360/CICD` `APIs_cicd.yml` on pull requests (lint, build, tests) and
on pushes to `main` (plus releases and the three stacks). Its `integration_tests`,
`integration_and_security` and `performance_isolated` jobs run the three `*_test.sh` scripts with
`IMAGE_REF` set to the `dev-<sha>` image published by `release-dev`; no Postman variable or secret is needed. `renovate.json` is the standard
configuration of the APIs (org preset plus the `cicd_version` custom manager).

`auto-approve.yml` calls the reusable auto-approval of mairie360/CICD (same tag on `uses:` and `cicd_version`), which approves a Renovate PR only while Renovate alone wrote and pushed it and takes the approval back after any other push; `pull-requests: write` only (`tests/mair_685_auto_approve.rs`). Both `Dockerfile`s pin their base
images by digest (`tests/dockerfile_test.rs` enforces it) and build with `--locked`; the production one builds
the dependencies in their own cached layer first (MAIR-427). Every advisory ignored in `.cargo/audit.toml` carries
a comment saying why it does not apply and when to drop it: no bare ignore, and a patched version is taken with
`cargo update -p <crate>` rather than ignored.

## Pull request reviewers

Every PR requests a review from the whole team, minus its author: `CarolinHugo`, `LAURETbenjamin`, `MathTek` and `Quentintnrl` (`gh pr create … --reviewer CarolinHugo,LAURETbenjamin,MathTek`). `.github/CODEOWNERS` makes GitHub request them automatically as well.

## Postgres pool settings (MAIR-565)

`mairie360_api_lib`'s `Database` (since 3.4.0) reads three optional env vars through `DbPoolConfig::from_env`:
`DB_POOL_MIN_CONNECTIONS` (default 1, sqlx's was 0: the API keeps one connection open, so the first request after a
pause no longer reconnects), `DB_POOL_MAX_CONNECTIONS` (default 10) and `DB_POOL_IDLE_TIMEOUT_SECS` (default 600). An
invalid value falls back to its default with a `warn!`. Per-instance values are set by the `Deploiment` chart
(`APIs.dbPool`); the compose stacks set none and use the defaults. Nothing to wire here: the lib does it.
