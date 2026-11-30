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
// only composes them: the probes, two coverage sets (reads, writes), the scenarios and the
// thresholds. A module with realtime routes also exports `realtimePaths` and `streamHandlers`: their
// GET answers without the upgrade, so they get a coverage set and a slow scenario of their own.
//
// Scenarios on the volume seed of init-perf.sql:
// - `reads`: the GET operations of every module, ramping up to the read VUs of the profile;
// - `writes`: every other operation with the write VUs of the profile;
// - `stream`: the realtime routes, answered without the WebSocket upgrade;
// - the scenarios of each module (its rush, and for Message the real sockets and the polling), the
//   rushes one after the other, failing if k6 has to drop iterations (the API no longer keeps up).
import { check, sleep } from 'k6';
import { createCoverage, loadSpec } from '/coverage.js';
import { PROFILE } from '/k6/common.js';
import * as calendar from '/k6/calendar.js';
import * as elearning from '/k6/elearning.js';
import * as message from '/k6/message.js';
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

const MODULES = { calendar, elearning, message, project };

/** The handlers of `kind` of every module; each one receives the `setup()` data of its own module. */
function moduleHandlers(kind) {
  const merged = {};
  for (const name of Object.keys(MODULES)) {
    const handlers = MODULES[name][kind] || {};
    for (const operation of Object.keys(handlers)) {
      if (merged[operation]) throw new Error(`Two modules handle ${operation}`);
      merged[operation] = (call) => handlers[operation](Object.assign({}, call, { data: call.data ? call.data[name] : undefined }));
    }
  }
  return merged;
}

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

const reads = createCoverage(
  Object.assign(
    {
      'GET /health': ({ request }) => check(request(), { 'health 200': (r) => r.status === 200 }),
      'GET /ready': ({ request }) => check(request(), { 'ready 200': (r) => r.status === 200 }),
    },
    moduleHandlers('readHandlers'),
  ),
  { spec: specSubset(spec, (method, path) => READ_METHODS.includes(method) && !REALTIME_PATHS.includes(path)) },
);
const stream = createCoverage(moduleHandlers('streamHandlers'), {
  spec: specSubset(spec, (method, path) => READ_METHODS.includes(method) && REALTIME_PATHS.includes(path)),
});
const writes = createCoverage(moduleHandlers('writeHandlers'), {
  spec: specSubset(spec, (method) => !READ_METHODS.includes(method)),
});

/** Operations a module gives a budget of their own (its `readBudgets`), in ms. */
const OWN_BUDGETS_MS = moduleOptions('readBudgets');

/** One `p(95)` threshold per operation (`op` tag) of `coverage`. */
function latencyThresholds(coverage, budgetMs) {
  const thresholds = {};
  for (const operation of coverage.operations) {
    const budget = OWN_BUDGETS_MS[operation.op] ?? budgetMs;
    thresholds[`http_req_duration{op:${operation.op}}`] = [`p(95)<${budget}`];
  }
  return thresholds;
}

export const options = {
  scenarios: {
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
    writes: {
      executor: 'constant-vus',
      exec: 'writeScenario',
      vus: PROFILE.writeVus,
      duration: '3m20s',
    },
    stream: {
      executor: 'constant-vus',
      exec: 'streamScenario',
      vus: 1,
      duration: '3m20s',
    },
    ...moduleOptions('scenarios'),
  },
  thresholds: {
    ...reads.thresholds, // every operation exercised, no handler error (shared counters)
    ...latencyThresholds(reads, READ_BUDGET_MS),
    ...latencyThresholds(stream, READ_BUDGET_MS),
    ...latencyThresholds(writes, WRITE_BUDGET_MS),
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

export function chatPollScenario(data) {
  message.chatPollScenario(data.message);
}
