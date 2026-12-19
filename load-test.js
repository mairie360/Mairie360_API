// k6 load test, run by ./performance_test.sh (docker-compose-performance.yml).
//
// Built on the shared OpenAPI coverage module (mairie360/CICD `tests/k6/coverage.js`): every
// operation of the spec served by the API needs exactly one handler ("METHOD /path", path as in
// openapi.json), k6 aborts at init otherwise.
//
// The handlers live with their module, in `k6/<module>.js`: each file exports `readHandlers` (GET)
// and `writeHandlers` (any other method), optionally `setup()` / `teardown(data)` for its read
// fixtures, and the fixed-rate scenario of the module (`scenarios`, `thresholds` and the function
// named by `exec`, re-exported below). When you add an endpoint, add its handler to the file of its
// module and send its request through `request()` (raw `http.*` calls are not counted). This file
// only composes them: the probes and the global search (`GET /api/v1/search`), two coverage sets (reads, writes), the scenarios and the
// thresholds. A module with realtime routes also exports `realtimePaths` and `streamHandlers`: their
// GET answers without the upgrade, so they get a coverage set and a slow scenario of their own.
// A module may give some operations a `p(95)` budget of their own (`readBudgets`, `writeBudgets`:
// `"METHOD /path"` -> ms, with the reason next to it); a budget naming no operation of the run
// aborts it at init.
//
// One module at a time: `K6_MODULE` (`server`, `core`, `project`, `calendar`, `message`,
// `elearning`, `notification`) keeps the handlers, fixtures and scenarios of that module only, and the coverage is
// checked against its operations. performance_test.sh runs the modules one after the other, each
// on a fresh stack seeded with `init-perf/<module>.sql`, so that neither Postgres nor k6 holds
// the load of every module at once. Without `K6_MODULE` everything runs together (stress runs).
// `tests/k6_coverage_test.rs` checks in `cargo test` that every operation has one handler.
//
// Scenarios on the volume seed of the module:
// - `reads`: the GET operations of every module, ramping up to the read VUs of the profile;
// - `writes`: every other operation with the write VUs of the profile;
// - `stream`: the realtime routes, answered without the WebSocket upgrade;
// - the coverage sets a module keeps apart (Core: the GDPR exports, the second-factor policy);
// - the scenarios of each module (its rush, and for Message the real sockets and the polling), the
//   rushes one after the other, failing if k6 has to drop iterations (the API no longer keeps up).
import { check, sleep } from 'k6';
import { createCoverage, loadSpec } from '/coverage.js';
import { PROFILE } from '/k6/common.js';
import * as calendar from '/k6/calendar.js';
import * as core from '/k6/core.js';
import * as elearning from '/k6/elearning.js';
import * as message from '/k6/message.js';
import * as notification from '/k6/notification.js';
import * as project from '/k6/project.js';

// EdDSA JWT of the Admin (sub=1, seeded by liquibase), signed by performance_test.sh with the run's
// key, the same one ZAP injects. The Admin passes every access check; public routes ignore it.
const TOKEN = __ENV.JWT;
if (!TOKEN) throw new Error('JWT is not set: run ./performance_test.sh, which signs it');
const ADMIN = { Authorization: `Bearer ${TOKEN}` };

// p(95) latency budget of each family of operations, in ms (reference machine).
const READ_BUDGET_MS = 200;
const WRITE_BUDGET_MS = 500;

const READ_METHODS = ['get', 'head', 'options'];

/** What the server answers itself: the probes and the global search, over every module at once. */
const server = {
  readHandlers: {
    'GET /health': ({ request }) => check(request(), { 'health 200': (r) => r.status === 200 }),
    'GET /ready': ({ request }) => check(request(), { 'ready 200': (r) => r.status === 200 }),
    // As the Admin. Run alone, the search finds the fixtures of init-test.sql only.
    'GET /api/v1/search': ({ request }) =>
      check(request({ query: { q: 'test', limit: 8 } }), {
        'global search 200': (r) => r.status === 200,
        'global search answers a list': (r) => r.status === 200 && Array.isArray(r.json('items')),
        'global search missed no module': (r) => r.status === 200 && r.json('failed_modules').length === 0,
      }),
  },
};

const ALL_MODULES = { calendar, core, elearning, message, notification, project, server };

/** The module to run alone, or every module without `K6_MODULE`. */
const ONLY = __ENV.K6_MODULE || '';
if (ONLY && !ALL_MODULES[ONLY]) {
  throw new Error(`Unknown K6_MODULE ${ONLY}: ${Object.keys(ALL_MODULES).join(', ')}`);
}
const MODULES = ONLY ? { [ONLY]: ALL_MODULES[ONLY] } : ALL_MODULES;

/** `handlers` of module `name`, each one receiving the `setup()` data of that module. */
function scoped(handlers, name, into = {}) {
  for (const operation of Object.keys(handlers)) {
    if (into[operation]) throw new Error(`Two modules handle ${operation}`);
    into[operation] = (call) => handlers[operation](Object.assign({}, call, { data: call.data ? call.data[name] : undefined }));
  }
  return into;
}

/** The handlers of `kind` of every module. */
function moduleHandlers(kind) {
  const merged = {};
  for (const name of Object.keys(MODULES)) scoped(MODULES[name][kind] || {}, name, merged);
  return merged;
}

/**
 * Coverage sets a module keeps out of the reads and writes (`coverageSets`: a name, its handlers, the
 * `matches(method, path)` of its operations and its latency budget). Each runs in the scenario of
 * its name, which the module declares and this file exports below.
 */
const SETS = [].concat(...Object.keys(MODULES).map((name) => (MODULES[name].coverageSets || []).map((set) => Object.assign({ module: name }, set))));
const inOwnSet = (method, path) => SETS.some((set) => set.matches(method, path));

/** A property (`scenarios`, `thresholds`) merged over every module. */
function moduleOptions(key) {
  return Object.assign({}, ...Object.keys(MODULES).map((name) => MODULES[name][key] || {}));
}

/** The realtime paths of every module. */
const REALTIME_PATHS = [].concat(...Object.keys(MODULES).map((name) => MODULES[name].realtimePaths || []));

/** The served spec restricted to the operations whose method and path pass `keep`. */
function specSubset(spec, keep) {
  const paths = {};
  for (const path of Object.keys(spec.paths)) {
    const kept = {};
    for (const method of Object.keys(spec.paths[path])) {
      if (keep(method, path)) kept[method] = spec.paths[path][method];
    }
    if (Object.keys(kept).length > 0) paths[path] = kept;
  }
  return Object.assign({}, spec, { paths });
}

const spec = loadSpec();

/** Module name to path prefixes: the same map the ZAP scan narrows the contract with. */
const OWNERSHIP = JSON.parse(open(__ENV.MODULES_FILE || './tests/modules.json'));

/** The module whose longest prefix matches `path` on a segment boundary, or `null`. */
function ownerOf(path) {
  let best = null;
  let bestLength = -1;
  for (const name of Object.keys(OWNERSHIP)) {
    for (const prefix of OWNERSHIP[name]) {
      const matches = path === prefix || path.startsWith(`${prefix.replace(/\/$/, '')}/`);
      if (matches && prefix.length > bestLength) {
        best = name;
        bestLength = prefix.length;
      }
    }
  }
  return best;
}

const HTTP_METHODS = ['get', 'put', 'post', 'delete', 'options', 'head', 'patch', 'trace'];

/**
 * Operations of the modules that run. With `K6_MODULE` the spec is narrowed to the paths that
 * module owns (the other modules are covered by their own run), whether or not it handles them:
 * an operation without a handler still aborts the run.
 */
const runs = (method, path) => HTTP_METHODS.includes(method) && (!ONLY || ownerOf(path) === ONLY);

/**
 * The coverage of `handlers` over the operations `keep` accepts, `null` when the contract has
 * none. Operations without a handler make `createCoverage` abort, an empty handler map included.
 */
function coverageOf(handlers, keep) {
  const subset = specSubset(spec, (method, path) => runs(method, path) && keep(method, path));
  if (Object.keys(subset.paths).length === 0) {
    const unused = Object.keys(handlers);
    if (unused.length > 0) throw new Error(`Handlers of no operation of the contract: ${unused.join(', ')}`);
    return null;
  }
  return createCoverage(handlers, { spec: subset });
}

const reads = coverageOf(
  moduleHandlers('readHandlers'),
  (method, path) => READ_METHODS.includes(method) && !REALTIME_PATHS.includes(path) && !inOwnSet(method, path),
);
const stream = coverageOf(
  moduleHandlers('streamHandlers'),
  (method, path) => READ_METHODS.includes(method) && REALTIME_PATHS.includes(path),
);
const writes = coverageOf(
  moduleHandlers('writeHandlers'),
  (method, path) => !READ_METHODS.includes(method) && !inOwnSet(method, path),
);
const ownSets = {};
for (const set of SETS) {
  ownSets[set.name] = coverageOf(scoped(set.handlers, set.module), set.matches);
}
/** Any of the coverages: they share the counters the coverage thresholds read. */
const anyCoverage = reads || writes || stream || Object.values(ownSets).find((coverage) => coverage);
if (!anyCoverage) throw new Error('No operation to run: check K6_MODULE');

/** Operations a module gives a budget of their own (its `readBudgets` and `writeBudgets`), in ms. */
const OWN_BUDGETS_MS = Object.assign({}, moduleOptions('readBudgets'), moduleOptions('writeBudgets'));
{
  const operations = new Set(
    [reads, stream, writes, ...Object.values(ownSets)]
      .filter((coverage) => coverage)
      .flatMap((coverage) => coverage.operations.map((operation) => operation.op)),
  );
  const unknown = Object.keys(OWN_BUDGETS_MS).filter((op) => !operations.has(op));
  if (unknown.length > 0) throw new Error(`Budgets of no operation of the run: ${unknown.join(', ')}`);
}

/** One `p(95)` threshold per operation (`op` tag) of `coverage`. */
function latencyThresholds(coverage, budgetMs) {
  const thresholds = {};
  if (!coverage) return thresholds;
  for (const operation of coverage.operations) {
    const budget = OWN_BUDGETS_MS[operation.op] ?? budgetMs;
    thresholds[`http_req_duration{op:${operation.op}}`] = [`p(95)<${budget}`];
  }
  return thresholds;
}

export const options = {
  setupTimeout: '5m',
  // Without `url` and `name`, which carry the ids of the paths (`/admin/users/4821/`), every request
  // used to create new series on a dozen HTTP metrics: 100 000+ series, 6 to 7 GiB and a k6 busy
  // enough, on the 4 CPUs it shares with the API and Postgres, to slow the service under test and
  // make the p95 thresholds flaky. Every threshold selects on `op` or `scenario`, which stay.
  systemTags: [
    'status',
    'method',
    'scenario',
    'check',
    'error',
    'error_code',
    'expected_response',
    'proto',
    'group',
    'tls_version',
  ],
  scenarios: {
    // Each of the three only when the modules that run have operations for it.
    ...(reads && {
      reads: {
        executor: 'ramping-vus',
        exec: 'readScenario',
        stages: [
          { duration: '30s', target: Math.ceil(PROFILE.readVus / 2) },
          { duration: '30s', target: PROFILE.readVus },
          { duration: '2m', target: PROFILE.readVus }, // Hold
          { duration: '20s', target: 0 },
        ],
      },
    }),
    ...(writes && {
      writes: {
        executor: 'constant-vus',
        exec: 'writeScenario',
        vus: PROFILE.writeVus,
        duration: '3m20s',
      },
    }),
    ...(stream && {
      stream: {
        executor: 'constant-vus',
        exec: 'streamScenario',
        vus: 1,
        duration: '3m20s',
      },
    }),
    ...moduleOptions('scenarios'),
  },
  thresholds: {
    ...anyCoverage.thresholds, // every operation exercised, no handler error (shared counters)
    ...latencyThresholds(reads, READ_BUDGET_MS),
    ...latencyThresholds(stream, READ_BUDGET_MS),
    ...latencyThresholds(writes, WRITE_BUDGET_MS),
    ...Object.assign({}, ...SETS.map((set) => latencyThresholds(ownSets[set.name], set.budgetMs))),
    ...moduleOptions('thresholds'),
    dropped_iterations: ['count==0'], // every rush kept its rate
    // Strict: one wrong status or one missing seeded row fails the run.
    checks: ['rate==1'],
    http_req_failed: ['rate==0'],
  },
};

/** The read fixtures of every module that has some, keyed by module. */
export function setup() {
  const data = {};
  for (const name of Object.keys(MODULES)) {
    if (MODULES[name].setup) data[name] = MODULES[name].setup();
  }
  return data;
}

export function teardown(data) {
  for (const name of Object.keys(MODULES)) {
    if (MODULES[name].teardown) MODULES[name].teardown(data[name]);
  }
}

export function readScenario(data) {
  reads.run({ headers: ADMIN, data });
  sleep(1);
}

export function writeScenario(data) {
  writes.run({ headers: ADMIN, data });
  sleep(1);
}

export function streamScenario(data) {
  stream.run({ headers: ADMIN, data });
  sleep(4);
}

// The `exec` functions of the module scenarios: k6 looks them up in this file. The ones that read
// the `setup()` data get the part of their module.
export const listRushScenario = project.listRushScenario;
export const calendarRushScenario = calendar.calendarRushScenario;
export const chatsRushScenario = message.chatsRushScenario;
export const formationsRushScenario = elearning.formationsRushScenario;
export const websocketScenario = message.websocketScenario;
export const bellRushScenario = notification.bellRushScenario;

export function chatPollScenario(data) {
  message.chatPollScenario(data.message);
}

// The coverage sets of the Core module: the GDPR exports at their own rate (the arrival rate paces
// them, no sleep) and, once, alone, the second-factor policy.
export function exportsScenario(data) {
  ownSets.exports.run({ headers: ADMIN, data });
}

export function policyScenario(data) {
  ownSets.policy.run({ headers: ADMIN, data });
}
