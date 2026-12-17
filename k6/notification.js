// Handlers of the notification module (MAIR-1394), composed by /load-test.js:
// - `readHandlers`: the list and the unread count of the bell, as seeded agents;
// - `streamHandlers`: `GET /notifications/ws` answered without the WebSocket upgrade, so the
//   coverage counts it;
// - `writeHandlers`: consuming one notification and all of them, on notifications the Admin gives
//   the agent by inviting them to an event;
// - `bell_rush`: the unread count every screen of the front reads, at the fixed arrival rate of the
//   profile.
import http from 'k6/http';
import exec from 'k6/execution';
import { check, fail } from 'k6';
import { PROFILE } from '/k6/common.js';

const BASE_URL = (__ENV.BASE_URL || 'http://localhost:3000').replace(/\/+$/, '');

// EdDSA tokens of the Admin (sub=1) and of the agents of init-perf/notification.sql, signed by
// performance_test.sh with the run's key: k6 cannot sign Ed25519 itself.
const TOKENS = JSON.parse(open(__ENV.JWT_TOKENS_FILE || '/tokens.json'));

function auth(id) {
  const token = TOKENS[String(id)];
  if (!token) throw new Error(`No token for user ${id}: sign it in performance_test.sh`);
  return { Authorization: `Bearer ${token}` };
}

const ADMIN = auth(1);

// Rows of init-perf/notification.sql: 60 notifications for each agent of READERS; the WRITERS
// consume theirs, one VU each at a time.
const READERS = { first: 500001, count: 1900 };
const WRITERS = { first: 501901, count: 100 };
const SEEDED_PER_AGENT = 60;
const PAGE = 20;

const BELL_RUSH_RATE = PROFILE.rushRate; // requests per second
const BELL_RUSH_BUDGET_MS = 200;

const randomInt = (max) => Math.floor(Math.random() * max);
const readerHeaders = {};

/** `Authorization` header of a random seeded reader. */
function randomReader() {
  const id = READERS.first + randomInt(READERS.count);
  if (!readerHeaders[id]) readerHeaders[id] = auth(id);
  return readerHeaders[id];
}

/** The writer of the running VU: one per VU, so two VUs never consume each other's notifications. */
function writer() {
  const id = WRITERS.first + ((exec.vu.idInTest - 1) % WRITERS.count);
  return { id, headers: auth(id) };
}

/**
 * Gives `agent` one notification (the Admin invites them to an event, then deletes the event) and
 * answers its id, read back from the list of the agent.
 */
function notificationFor(agent) {
  const created = http.post(
    `${BASE_URL}/api/v1/events/`,
    JSON.stringify({
      name: 'k6 notification',
      events_start_time: '2026-12-18T09:00:00Z',
      events_end_time: '2026-12-18T10:00:00Z',
      members: [agent.id],
    }),
    { headers: Object.assign({ 'Content-Type': 'application/json' }, ADMIN) },
  );
  if (created.status !== 201) fail(`k6 fixture: event not created (${created.status})`);
  http.del(`${BASE_URL}/api/v1/events/${created.json('event_id')}/`, null, { headers: ADMIN });
  const listed = http.get(`${BASE_URL}/api/v1/notifications/?limit=1`, { headers: agent.headers });
  if (listed.status !== 200 || listed.json('items').length === 0) fail('k6 fixture: notification not listed');
  return listed.json('items.0.id');
}

/** Paths of the realtime route: its GET is covered by `streamHandlers`, not by the reads. */
export const realtimePaths = ['/api/v1/notifications/ws'];

export const readHandlers = {
  'GET /api/v1/notifications/': ({ request }) =>
    check(request({ query: { limit: PAGE }, headers: randomReader() }), {
      'notifications 200': (r) => r.status === 200,
      'notifications read the seed': (r) => r.status === 200 && r.json('items').length === PAGE,
      'notifications page on': (r) => r.status === 200 && r.json('next_before') !== null,
    }),
  'GET /api/v1/notifications/unread-count/': ({ request }) =>
    check(request({ headers: randomReader() }), {
      'unread count 200': (r) => r.status === 200,
      'unread count reads the seed': (r) => r.status === 200 && r.json('unread_count') === SEEDED_PER_AGENT,
    }),
};

export const streamHandlers = {
  // k6/http cannot upgrade a connection: the plain GET answers 400, and it is what the coverage
  // counts. The stream itself is tested by the cargo tests and the journeys of the front.
  'GET /api/v1/notifications/ws': ({ request }) =>
    check(request({ params: { responseCallback: http.expectedStatuses(400) } }), {
      'notifications ws plain GET 400': (r) => r.status === 400,
    }),
};

export const writeHandlers = {
  'DELETE /api/v1/notifications/{notification_id}/': ({ request }) => {
    const agent = writer();
    const id = notificationFor(agent);
    check(request({ path: { notification_id: id }, headers: agent.headers }), {
      'consume notification 204': (r) => r.status === 204,
    });
  },
  'DELETE /api/v1/notifications/': ({ request }) => {
    const agent = writer();
    notificationFor(agent);
    check(request({ headers: agent.headers }), { 'consume all notifications 204': (r) => r.status === 204 });
    const left = http.get(`${BASE_URL}/api/v1/notifications/unread-count/`, { headers: agent.headers });
    check(left, { 'nothing left to consume': (r) => r.status === 200 && r.json('unread_count') === 0 });
  },
};

export const scenarios = {
  bell_rush: {
    executor: 'constant-arrival-rate',
    exec: 'bellRushScenario',
    startTime: '30s',
    rate: BELL_RUSH_RATE,
    timeUnit: '1s',
    duration: '1m',
    preAllocatedVUs: 30,
    maxVUs: 150,
  },
};

export const thresholds = {
  'http_req_duration{op:bell_rush}': [`p(95)<${BELL_RUSH_BUDGET_MS}`],
};

export function bellRushScenario() {
  const res = http.get(`${BASE_URL}/api/v1/notifications/unread-count/`, {
    headers: randomReader(),
    tags: { op: 'bell_rush' },
  });
  check(res, { 'bell rush 200': (r) => r.status === 200 });
}
