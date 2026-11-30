// k6 handlers of the Calendar module, composed by /load-test.js (see its header).
//
// Volume seed (init-perf/calendar.sql): 2 000 agents (300001-302000) and 50 000 events over 2026-2027, three
// members each. The reads run as random seeded agents on their own events; each write handler
// creates the event it needs and deletes it; `calendar_rush` is `GET /calendar` as agents at the
// fixed arrival rate of the profile.
import http from 'k6/http';
import { check, fail } from 'k6';
import { PROFILE } from '/k6/common.js';

const BASE_URL = (__ENV.BASE_URL || 'http://localhost:3000').replace(/\/+$/, '');

// EdDSA tokens of every caller ({ "<user id>": "<jwt>" }), signed by performance_test.sh with the
// run's key like Core signs them (test_secrets.sh, MAIR-428, MAIR-680): k6 cannot sign Ed25519
// itself, and no token is committed.
const TOKENS = JSON.parse(open(__ENV.JWT_TOKENS_FILE || '/tokens.json'));

/** EdDSA JWT of a user seeded by liquibase / init-test.sql / init-perf/calendar.sql, valid for the run. */
function jwt(sub) {
  const token = TOKENS[String(sub)];
  if (!token) throw new Error(`No token for user ${sub}: sign it in performance_test.sh`);
  return token;
}

// User 1 is the Admin seeded by liquibase (the `sub` ZAP uses too); users 2 (User) and
// 4 (Responsable, sharing group 1000 with user 2) come from init-test.sql.
const ADMIN = { Authorization: `Bearer ${jwt(1)}` };
const AGENT_ID = 2;
const AGENT = { Authorization: `Bearer ${jwt(AGENT_ID)}` };
const RESPONSABLE_ID = 4;
const RESPONSABLE = { Authorization: `Bearer ${jwt(RESPONSABLE_ID)}` };

// Rows of init-perf/calendar.sql: event 100000 + g belongs to agent 300001 + g % 2000.
const AGENTS = { first: 300001, count: 2000 };
const PERF_EVENTS = { first: 100000, count: 50000 };
const SEED_MONTHS = 24; // 2026 and 2027

// Fixed-rate `GET /calendar` as agents.
const CALENDAR_RUSH_RATE = PROFILE.rushRate; // requests per second
const CALENDAR_RUSH_BUDGET_MS = 200;

const randomInt = (max) => Math.floor(Math.random() * max);

const agentTokens = {};

/** A random seeded agent: its `Authorization` header and one of its events. */
function randomAgent() {
  const rank = randomInt(AGENTS.count);
  const id = AGENTS.first + rank;
  if (!agentTokens[id]) agentTokens[id] = { Authorization: `Bearer ${jwt(id)}` };
  const eventsPerAgent = PERF_EVENTS.count / AGENTS.count;
  return { headers: agentTokens[id], eventId: PERF_EVENTS.first + rank + AGENTS.count * randomInt(eventsPerAgent) };
}

/**
 * MAIR-524: `GET /calendar` carries the members of each event, so the BFF makes no per-event
 * call. Every listed event has a `members` array, and every seeded event (readable by the agent:
 * public, owned or assigned) lists its 3 seeded members, sorted by id, with the event's status.
 */
function calendarListsMembers(r) {
  if (r.status !== 200) return false;
  return r.json('events').every((event) => {
    if (!Array.isArray(event.members)) return false;
    if (event.id < PERF_EVENTS.first || event.id >= PERF_EVENTS.first + PERF_EVENTS.count) return true;
    const ids = event.members.map((member) => member.id);
    return ids.length === 3
      && ids.every((id, i) => i === 0 || ids[i - 1] < id)
      && event.members.every((member) => member.validation_status === 'validated');
  });
}

/** A random month of the seed, or (one call in ten) the whole year that starts with it. */
function randomWindow() {
  const month = randomInt(SEED_MONTHS);
  const start = new Date(Date.UTC(2026, month, 1));
  const end = randomInt(10) === 0 ? new Date(Date.UTC(2026, month + 12, 1) - 1000) : new Date(Date.UTC(2026, month + 1, 1) - 1000);
  return { start: start.toISOString(), end: end.toISOString() };
}

/**
 * Raw call for the fixtures of setup(), teardown() and the write handlers, outside the coverage
 * count. Tagged `op: fixture` so it stays out of the per-operation latency thresholds, but it
 * still counts in `http_req_failed`. Aborts the handler (or setup) on a non-2xx answer.
 */
function fixture(method, path, body, auth = ADMIN) {
  const res = http.request(
    method,
    `${BASE_URL}${path}`,
    body === undefined ? null : JSON.stringify(body),
    { headers: Object.assign({ 'Content-Type': 'application/json' }, auth), tags: { op: 'fixture' } },
  );
  if (res.status < 200 || res.status >= 300) {
    fail(`fixture ${method} ${path} answered ${res.status}: ${res.body}`);
  }
  return res;
}

function eventBody(name) {
  return {
    name,
    description: 'k6 fixture',
    events_start_time: '2026-10-05T18:00:00Z',
    events_end_time: '2026-10-05T20:00:00Z',
    location: 'Salle du conseil',
    category: 'meeting',
  };
}

/**
 * Event created by `auth` with `memberIds` assigned in the same call (MAIR-562; the creator can
 * only edit it once assigned).
 */
function createEvent(name, memberIds, auth = ADMIN) {
  return fixture('POST', '/api/v1/events/', { ...eventBody(name), members: memberIds }, auth).json('event_id');
}

function deleteEvent(eventId, auth = ADMIN) {
  fixture('DELETE', `/api/v1/events/${eventId}/`, undefined, auth);
}

export const readHandlers = {
  // Calendar's part of the global search: the events the agent sees.
  'GET /api/v1/calendar/search': ({ request }) =>
    check(request({ query: { q: 'perf', limit: 8 }, headers: randomAgent().headers }), {
      'search 200': (r) => r.status === 200,
      'search answers a list': (r) => r.status === 200 && Array.isArray(r.json('items')),
    }),
  'GET /api/v1/calendar': ({ request }) =>
    check(request({ query: randomWindow(), headers: randomAgent().headers }), {
      'calendar 200': (r) => r.status === 200,
      // About 40 public events a month in the seed: an empty calendar means it was not loaded.
      'calendar reads the seed': (r) => r.status === 200 && r.json('events').length > 0,
      'calendar lists the members': calendarListsMembers,
    }),
  'GET /api/v1/events/{event_id}/': ({ request }) => {
    const agent = randomAgent();
    check(request({ path: { event_id: agent.eventId }, headers: agent.headers }), {
      'get event 200': (r) => r.status === 200,
      'get event reads the seeded event': (r) => r.status === 200 && r.json('id') === agent.eventId,
    });
  },
  'GET /api/v1/events/{event_id}/members/': ({ request }) => {
    const agent = randomAgent();
    check(request({ path: { event_id: agent.eventId }, headers: agent.headers }), {
      'list members 200': (r) => r.status === 200,
      'list members reads the seeded members': (r) => r.status === 200 && r.json('members').length >= 3,
    });
  },
};

export const writeHandlers = {
  // Events: create → patch → delete.
  'POST /api/v1/events/': ({ request }) => {
    const res = request({ body: { ...eventBody('k6 create event'), members: [1, 2] } });
    check(res, { 'create event 201': (r) => r.status === 201 });
    if (res.status === 201) deleteEvent(res.json('event_id'));
  },
  'PATCH /api/v1/events/{event_id}/': ({ request }) => {
    const eventId = createEvent('k6 patch event', [1]);
    check(request({
      path: { event_id: eventId },
      body: {
        events_start_time: '2026-10-05T19:00:00Z',
        events_end_time: '2026-10-05T21:00:00Z',
        location: 'Salle des mariages',
      },
    }), {
      'patch event 204': (r) => r.status === 204,
    });
    deleteEvent(eventId);
  },
  'DELETE /api/v1/events/{event_id}/': ({ request }) => {
    const eventId = createEvent('k6 delete event', []);
    check(request({ path: { event_id: eventId } }), { 'delete event 204': (r) => r.status === 204 });
  },

  // Participants: add → remove.
  'POST /api/v1/events/{event_id}/members/': ({ request }) => {
    const eventId = createEvent('k6 add member', []);
    check(request({ path: { event_id: eventId }, body: { user_id: AGENT_ID } }), {
      'add member 201': (r) => r.status === 201,
    });
    deleteEvent(eventId);
  },
  'DELETE /api/v1/events/{event_id}/members/{member_id}/': ({ request }) => {
    const eventId = createEvent('k6 remove member', [AGENT_ID]);
    check(request({ path: { event_id: eventId, member_id: AGENT_ID } }), {
      'remove member 204': (r) => r.status === 204,
    });
    deleteEvent(eventId);
  },

  // Participation: the admin assigns the agent, who then declines the invitation.
  'PUT /api/v1/events/{event_id}/participation': ({ request }) => {
    const eventId = createEvent('k6 participation', [AGENT_ID]);
    check(request({ path: { event_id: eventId }, body: { status: 'declined' }, headers: AGENT }), {
      'set participation 204': (r) => r.status === 204,
    });
    deleteEvent(eventId);
  },

  // Validation circuit: user 2 (User) creates an event with the Responsable (user 4, same group)
  // assigned, so it waits for validation; the Responsable approves it.
  'PATCH /api/v1/events/{event_id}/validation': ({ request }) => {
    const eventId = createEvent('k6 validation', [AGENT_ID, RESPONSABLE_ID], AGENT);
    check(request({ path: { event_id: eventId }, body: { status: 'approved' }, headers: RESPONSABLE }), {
      'validate event 204': (r) => r.status === 204,
    });
    deleteEvent(eventId, AGENT);
  },
};

/** The fixed-rate scenario of the module and its latency budget, merged into the options of /load-test.js. */
export const scenarios = {
  calendar_rush: {
    executor: 'constant-arrival-rate',
    exec: 'calendarRushScenario',
    startTime: '1m30s', // after the list rush of the Project module, the reads still at full load
    rate: CALENDAR_RUSH_RATE,
    timeUnit: '1s',
    duration: '30s',
    preAllocatedVUs: 50,
    maxVUs: 200,
  },
};

export const thresholds = {
  'http_req_duration{op:calendar_rush}': [`p(95)<${CALENDAR_RUSH_BUDGET_MS}`],
};

export function calendarRushScenario() {
  const month = randomInt(SEED_MONTHS);
  const res = http.get(
    `${BASE_URL}/api/v1/calendar?start=${new Date(Date.UTC(2026, month, 1)).toISOString()}` +
      `&end=${new Date(Date.UTC(2026, month + 1, 1) - 1000).toISOString()}`,
    { headers: randomAgent().headers, tags: { op: 'calendar_rush' } },
  );
  check(res, {
    'calendar rush 200': (r) => r.status === 200,
    'calendar rush reads the seed': (r) => r.status === 200 && r.json('events').length > 0,
    'calendar rush lists the members': calendarListsMembers,
  });
}
