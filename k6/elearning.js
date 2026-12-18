// k6 handlers of the ELearning module, composed by /load-test.js (see its header).
//
// Volume seed (init-perf/elearning.sql): 2 000 learners (200001-202000) enrolled in 15 of 300 formations of
// 10 modules each. The reads run as the Admin (administration lists, indicators) and as random
// learners; each write handler works on the seeded learner of its own VU, so the handlers do not
// depend on their order; `formations_rush` is `GET /formations/` as learners at the fixed arrival
// rate of the profile.
import http from 'k6/http';
import exec from 'k6/execution';
import { check, fail } from 'k6';
import { PROFILE } from '/k6/common.js';

const BASE_URL = (__ENV.BASE_URL || 'http://localhost:3000').replace(/\/+$/, '');

// EdDSA tokens of the Admin seeded by liquibase (sub=1) and of the learners of init-perf/elearning.sql
// ({ "<user id>": "<jwt>" }), signed by performance_test.sh with the run's key like Core signs them
// (test_secrets.sh, MAIR-428, MAIR-680): k6 cannot sign Ed25519 itself, and no token is committed.
const TOKENS = JSON.parse(open(__ENV.JWT_TOKENS_FILE || '/tokens.json'));

/** EdDSA JWT of seeded user `id`, valid for the run. */
function jwt(id) {
  const token = TOKENS[String(id)];
  if (!token) throw new Error(`No token for user ${id}: sign it in performance_test.sh`);
  return token;
}

const TOKEN = jwt(1);
const AUTH = { Authorization: `Bearer ${TOKEN}` };

// Rows of init-perf/elearning.sql.
const LEARNERS = { first: 200001, count: 2000 };
const PERF_FORMATIONS = { first: 5000, count: 300 };
const ENROLMENTS_PER_LEARNER = 15;
const MODULES_PER_FORMATION = 10;
const COMPLETED_MODULES = 5;
// Admin list pages (`limit` default 50) and their sizes, fixtures included.
const ADMIN_PAGE = 50;
const CATALOGUE_SIZE = 300;
const LEARNERS_SIZE = 2000;


// Fixed-rate `GET /formations/` as learners.
const FORMATIONS_RUSH_RATE = PROFILE.rushRate; // requests per second
const FORMATIONS_RUSH_BUDGET_MS = 200;

const randomInt = (max) => Math.floor(Math.random() * max);
const randomPage = (size) => randomInt(Math.ceil(size / ADMIN_PAGE)) * ADMIN_PAGE;

const learnerTokens = {};

/** A random seeded learner: its id, `Authorization` header and one of its formations. */
function randomLearner() {
  const rank = randomInt(LEARNERS.count);
  const id = LEARNERS.first + rank;
  if (!learnerTokens[id]) {
    learnerTokens[id] = { Authorization: `Bearer ${jwt(id)}` };
  }
  const formationRank = (rank + 20 * randomInt(ENROLMENTS_PER_LEARNER)) % PERF_FORMATIONS.count;
  return {
    id,
    headers: learnerTokens[id],
    formationId: PERF_FORMATIONS.first + formationRank,
    moduleId: (rank) => 10000 + MODULES_PER_FORMATION * formationRank + rank,
  };
}

// Seeded learner of the write VU, enrolled and unenrolled in formation 1000 (init-test.sql),
// which no learner follows otherwise.
const agentId = () => LEARNERS.first + exec.vu.idInTest - 1;
const FORMATION_ID = 1000;

// p(95) latency budget of a write, in ms (reference machine).
const WRITE_BUDGET_MS = 500;
// The admin indicators aggregate every enrolment (about 80 ms on the perf seed). They are cached
// 60 s, but the write scenario creates, edits and deletes formations all along, and each of these
// admin writes clears the cache, so under this load most reads recompute them: they get the budget
// of a write rather than the one of a plain read.
/** Reads with a budget of their own, merged into the thresholds of /load-test.js. */
export const readBudgets = { 'GET /api/v1/admin/elearning/stats/': WRITE_BUDGET_MS };

/**
 * Raw call for the fixtures of setup(), teardown() and the write handlers, outside the coverage
 * count. Tagged `op: fixture` so it stays out of the per-operation latency thresholds, but it
 * still counts in `http_req_failed`. Aborts the handler (or setup) on a non-2xx answer.
 */
function fixture(method, path, body) {
  const res = http.request(
    method,
    `${BASE_URL}${path}`,
    body === undefined ? null : JSON.stringify(body),
    { headers: Object.assign({ 'Content-Type': 'application/json' }, AUTH), tags: { op: 'fixture' } },
  );
  if (res.status < 200 || res.status >= 300) {
    fail(`fixture ${method} ${path} answered ${res.status}: ${res.body}`);
  }
  return res;
}

function enroll(userId, formationId) {
  fixture('POST', `/api/v1/admin/elearning/formations/${formationId}/`, { user_id: userId });
}

function unenroll(userId, formationId) {
  fixture('DELETE', `/api/v1/admin/elearning/users/${userId}/${formationId}/`);
}

// Formation the Admin completed (init-test.sql): its attestation and rating answer 2xx.
const COMPLETED_FORMATION_ID = 4;
// Mandatory formation whose deadline is past, user 42 late on it (init-test.sql).
const MANDATORY_FORMATION_ID = 1010;
const LATE_USER_ID = 42;

/** Body of a formation created by the course administration handlers (MAIR-817). */
function courseBody(name) {
  return {
    name,
    category: 'k6',
    level: 'beginner',
    is_mandatory: false,
    modules: [
      {
        name: 'Module 1',
        files: [
          { title: 'Link', file_type: 'link', url: 'https://example.org/k6', duration_seconds: 60 },
          { title: 'Quiz', file_type: 'quiz', is_required: false },
        ],
      },
    ],
  };
}

/** Creates a disposable formation (raw call) and returns its id. */
function createCourse() {
  return fixture('POST', '/api/v1/admin/elearning/formations/', courseBody(`k6 ${exec.vu.idInTest}`)).json('id');
}

function deleteCourse(formationId) {
  fixture('DELETE', `/api/v1/admin/elearning/formations/${formationId}/`);
}

export const readHandlers = {

  // Management view.
  // Global search of the shared header: the formations of the caller's catalogue.
  'GET /api/v1/formations/search': ({ request }) =>
    check(request({ query: { q: 'perf', limit: 8 } }), {
      'search 200': (r) => r.status === 200,
      'search answers a list': (r) => r.status === 200 && Array.isArray(r.json('items')),
    }),
  'GET /api/v1/admin/elearning/formations/': ({ request }) =>
    check(request({ query: { details: true, offset: randomPage(CATALOGUE_SIZE) } }), {
      'catalog 200': (r) => r.status === 200,
      'catalog reads the seed': (r) => r.status === 200 && r.json('formations').length > 0,
    }),
  'GET /api/v1/admin/elearning/formations/{formation_id}/': ({ request }) =>
    check(request({ path: { formation_id: randomLearner().formationId }, query: { details: true } }), {
      'catalog formation 200': (r) => r.status === 200,
      'catalog formation reads its modules': (r) => r.status === 200 && r.json('modules').length === MODULES_PER_FORMATION,
    }),
  // One call in two searches a seeded learner by name and leaves out the agents of one of their
  // formations (MAIR-817, the « add agents » picker); the others read a random page.
  'GET /api/v1/admin/elearning/users/': ({ request }) => {
    if (randomInt(2) === 0) {
      check(request({ query: { offset: randomPage(LEARNERS_SIZE) } }), {
        'learners 200': (r) => r.status === 200,
        'learners reads the seed': (r) => r.status === 200 && r.json('users').length > 0,
      });
      return;
    }
    const learner = randomLearner();
    const other = LEARNERS.first + ((learner.id - LEARNERS.first + 1) % LEARNERS.count);
    check(request({ query: { search: `perf ${other}`, exclude_formation_id: learner.formationId } }), {
      'learners search 200': (r) => r.status === 200,
      'learners search finds the learner': (r) =>
        r.status === 200 && r.json('users').some((u) => u.id === other && u.last_name === `Perf ${other}`),
    });
  },
  // MAIR-817: one page of the learners of a seeded formation (about 100 learners each).
  'GET /api/v1/admin/elearning/formations/{formation_id}/learners/': ({ request }) =>
    check(request({ path: { formation_id: randomLearner().formationId }, query: { offset: randomInt(2) * ADMIN_PAGE } }), {
      'formation learners 200': (r) => r.status === 200,
      'formation learners read the seed': (r) =>
        r.status === 200 && r.json('total') >= ADMIN_PAGE && r.json('learners').length > 0,
    }),
  'GET /api/v1/admin/elearning/users/{user_id}/': ({ request }) =>
    check(request({ path: { user_id: randomLearner().id }, query: { details: true } }), {
      'learner 200': (r) => r.status === 200,
      'learner reads the enrolments': (r) => r.status === 200 && r.json('formations').length >= ENROLMENTS_PER_LEARNER,
    }),
  'GET /api/v1/admin/elearning/users/{user_id}/{formation_id}/': ({ request }) => {
    const learner = randomLearner();
    check(
      request({ path: { user_id: learner.id, formation_id: learner.formationId }, query: { details: true } }),
      {
        'learner formation 200': (r) => r.status === 200,
        'learner formation reads its modules': (r) => r.status === 200 && r.json('modules').length === MODULES_PER_FORMATION,
      },
    );
  },

  // View of a seeded learner, on one of their formations.
  'GET /api/v1/formations/': ({ request }) =>
    check(request({ headers: randomLearner().headers }), {
      'my formations 200': (r) => r.status === 200,
      'my formations reads the enrolments': (r) => r.status === 200 && r.json('formations').length >= ENROLMENTS_PER_LEARNER,
    }),
  // The whole catalogue of a seeded learner in one call: 15 formations of 10 modules with their 2 files each
  // (MAIR-506), replacing 1 + 15 + 150 calls of the three routes below.
  'GET /api/v1/formations/catalog/': ({ request }) =>
    check(request({ headers: randomLearner().headers }), {
      'catalog 200': (r) => r.status === 200,
      'catalog reads the enrolments with their modules and files': (r) => {
        if (r.status !== 200) return false;
        // A write VU may have enrolled this learner in course 1000 (2 modules) at the same time: count the seeded ones.
        const seeded = r.json('formations').filter(
          (f) => f.modules.length === MODULES_PER_FORMATION && f.modules.every((m) => m.files.length === 2),
        );
        return seeded.length === ENROLMENTS_PER_LEARNER;
      },
    }),
  // MAIR-1144: training time of the year of a seeded learner (every enrolment is listed).
  'GET /api/v1/formations/summary/': ({ request }) =>
    check(request({ headers: randomLearner().headers }), {
      'summary 200': (r) => r.status === 200,
      'summary lists the enrolments': (r) => r.status === 200 && r.json('formations').length >= ENROLMENTS_PER_LEARNER,
    }),
  // MAIR-1149: the attestations of the Admin, who completed formation 4 (init-test.sql).
  'GET /api/v1/formations/certificates/': ({ request }) =>
    check(request(), {
      'attestations 200': (r) => r.status === 200,
      'attestations are a PDF': (r) => r.status === 200 && String(r.headers['Content-Type']).startsWith('application/pdf'),
    }),
  'GET /api/v1/formations/{formation_id}/certificate/': ({ request }) =>
    check(request({ path: { formation_id: COMPLETED_FORMATION_ID } }), {
      'attestation 200': (r) => r.status === 200,
      'attestation is a PDF': (r) => r.status === 200 && String(r.headers['Content-Type']).startsWith('application/pdf'),
    }),
  // MAIR-1433: the written reviews of the formation the Admin completed (empty until a write handler ran).
  'GET /api/v1/formations/{formation_id}/reviews/': ({ request }) =>
    check(request({ path: { formation_id: COMPLETED_FORMATION_ID } }), {
      'reviews 200': (r) => r.status === 200,
      'reviews are a list': (r) => r.status === 200 && Array.isArray(r.json('reviews')),
    }),
  // MAIR-1150: the indicators over the whole volume seed.
  'GET /api/v1/admin/elearning/stats/': ({ request }) =>
    check(request(), {
      'stats 200': (r) => r.status === 200,
      'stats read the seed': (r) => r.status === 200 && r.json('by_formation').length >= CATALOGUE_SIZE,
    }),
  'GET /api/v1/formations/{formation_id}/': ({ request }) => {
    const learner = randomLearner();
    check(request({ path: { formation_id: learner.formationId }, headers: learner.headers }), {
      'my formation 200': (r) => r.status === 200,
      'my formation reads its modules': (r) => r.status === 200 && r.json('modules').length === MODULES_PER_FORMATION,
    });
  },
  'GET /api/v1/formations/{formation_id}/{module_id}/': ({ request }) => {
    const learner = randomLearner();
    check(
      request({
        path: { formation_id: learner.formationId, module_id: learner.moduleId(randomInt(MODULES_PER_FORMATION)) },
        headers: learner.headers,
      }),
      {
        'my module 200': (r) => r.status === 200,
        'my module reads its attachments': (r) => r.status === 200 && r.json('files').length === 2,
      },
    );
  },
  'GET /api/v1/formations/{formation_id}/{module_id}/{attachment_id}/': ({ request }) => {
    const learner = randomLearner();
    const moduleId = learner.moduleId(randomInt(MODULES_PER_FORMATION));
    check(
      request({
        path: {
          formation_id: learner.formationId,
          module_id: moduleId,
          attachment_id: 20000 + 2 * (moduleId - 10000) + randomInt(2),
        },
        headers: learner.headers,
      }),
      {
        'attachment url 200': (r) => r.status === 200,
        'attachment url is signed': (r) => r.status === 200 && typeof r.json('url') === 'string',
      },
    );
  },
};

export const writeHandlers = {

  // Enrollment: enroll → unenroll, each VU on its own agent (see the header).
  'POST /api/v1/admin/elearning/formations/{formation_id}/': ({ request }) => {
    check(request({ path: { formation_id: FORMATION_ID }, body: { user_id: agentId() } }), {
      'enroll 200': (r) => r.status === 200,
    });
    unenroll(agentId(), FORMATION_ID);
  },
  'DELETE /api/v1/admin/elearning/users/{user_id}/{formation_id}/': ({ request }) => {
    enroll(agentId(), FORMATION_ID);
    check(request({ path: { user_id: agentId(), formation_id: FORMATION_ID } }), {
      'unenroll 204': (r) => r.status === 204,
    });
  },

  // MAIR-1149: the Admin rates the formation they completed (an upsert).
  'POST /api/v1/formations/{formation_id}/rating/': ({ request }) =>
    check(request({ path: { formation_id: COMPLETED_FORMATION_ID }, body: { rating: 5 } }), {
      'rating 200': (r) => r.status === 200,
    }),

  // MAIR-1433: the Admin publishes a written review of the formation they completed (an upsert).
  'POST /api/v1/formations/{formation_id}/reviews/': ({ request }) =>
    check(request({ path: { formation_id: COMPLETED_FORMATION_ID }, body: { rating: 5, comment: 'Formation claire et utile.' } }), {
      'review 200': (r) => r.status === 200,
      'review keeps its comment': (r) => r.status === 200 && r.json('comment') === 'Formation claire et utile.',
    }),

  // MAIR-1150: a reminder to the late user of the mandatory formation (one more row each time).
  'POST /api/v1/admin/elearning/formations/{formation_id}/reminders/': ({ request }) =>
    check(request({ path: { formation_id: MANDATORY_FORMATION_ID }, body: { user_ids: [LATE_USER_ID] } }), {
      'reminders 200': (r) => r.status === 200,
      'reminders reach the late user': (r) => r.status === 200 && r.json('sent') === 1,
    }),

  // MAIR-817: course administration, each handler on a formation of its own, deleted afterwards.
  'POST /api/v1/admin/elearning/formations/': ({ request }) => {
    const res = request({ body: courseBody(`k6 create ${exec.vu.idInTest}`) });
    check(res, { 'create formation 201': (r) => r.status === 201 });
    if (res.status === 201) deleteCourse(res.json('id'));
  },
  'PATCH /api/v1/admin/elearning/formations/{formation_id}/': ({ request }) => {
    const formationId = createCourse();
    check(request({ path: { formation_id: formationId }, body: courseBody(`k6 replaced ${exec.vu.idInTest}`) }), {
      'replace formation 200': (r) => r.status === 200,
    });
    deleteCourse(formationId);
  },
  // Signing an upload writes nothing (the stacks' storage only signs, locally).
  'POST /api/v1/admin/elearning/uploads/': ({ request }) =>
    check(request({ body: { file_type: 'pdf', file_name: 'k6.pdf', content_type: 'application/pdf', size_bytes: 1024 } }), {
      'sign upload 201': (r) => r.status === 201,
    }),
  'DELETE /api/v1/admin/elearning/formations/{formation_id}/': ({ request }) => {
    const formationId = createCourse();
    check(request({ path: { formation_id: formationId } }), {
      'delete formation 204': (r) => r.status === 204,
    });
  },

  // Progress of a seeded learner: the module after the ones init-perf/elearning.sql completed (an
  // idempotent upsert, no inverse route).
  'PATCH /api/v1/formations/{formation_id}/{module_id}/': ({ request }) => {
    const learner = randomLearner();
    check(
      request({
        path: { formation_id: learner.formationId, module_id: learner.moduleId(COMPLETED_MODULES) },
        headers: learner.headers,
      }),
      { 'complete module 200': (r) => r.status === 200 },
    );
  },
};

/** The fixed-rate scenario of the module and its latency budget, merged into the options of /load-test.js. */
export const scenarios = {
  formations_rush: {
    executor: 'constant-arrival-rate',
    exec: 'formationsRushScenario',
    startTime: '2m30s', // last of the module rushes, the reads still at full load
    rate: FORMATIONS_RUSH_RATE,
    timeUnit: '1s',
    duration: '30s',
    preAllocatedVUs: 50,
    maxVUs: 200,
  },
};

export const thresholds = {
  'http_req_duration{op:formations_rush}': [`p(95)<${FORMATIONS_RUSH_BUDGET_MS}`],
};

export function formationsRushScenario() {
  const res = http.get(`${BASE_URL}/api/v1/formations/`, {
    headers: randomLearner().headers,
    tags: { op: 'formations_rush' },
  });
  check(res, {
    'formations rush 200': (r) => r.status === 200,
    'formations rush reads the enrolments': (r) =>
      r.status === 200 && r.json('formations').length >= ENROLMENTS_PER_LEARNER,
  });
}
