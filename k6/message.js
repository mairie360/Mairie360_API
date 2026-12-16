// k6 handlers of the Message module, composed by /load-test.js (see its header).
//
// Volume seed (init-perf/message.sql): 2 000 agents (400001-402000), 4 000 group chats of 8 members, 1 000
// direct chats, a hot chat with 10 000 messages and 100 busy chats.
// - reads and writes: as random seeded agents on their own chats; each write handler creates what
//   it needs and deletes it, the message writes share one sandbox chat;
// - `streamHandlers`: `GET /chats/ws` answered without the WebSocket upgrade, so the coverage
//   counts it; the real sockets are the `websocket` scenario;
// - `websocket`: the real-time channel under load, one socket per VU, every post must reach it;
// - `chats_rush`: `GET /chats/` as agents at the fixed arrival rate of the profile;
// - `chat_poll`: the members of the busy chats polling the changes since their cursor.
import http from 'k6/http';
import ws from 'k6/ws';
import exec from 'k6/execution';
import { check, fail } from 'k6';
import { Counter, Trend } from 'k6/metrics';
import { PROFILE } from '/k6/common.js';

const BASE_URL = (__ENV.BASE_URL || 'http://localhost:3000').replace(/\/+$/, '');

// EdDSA tokens of the Admin seeded by liquibase (sub=1) and of the agents of init-perf/message.sql
// ({ "<user id>": "<jwt>" }), signed by performance_test.sh with the run's key like Core signs them
// (test_secrets.sh, MAIR-428, MAIR-680): k6 cannot sign Ed25519 itself, and no token is committed.
// Administrators bypass the chat membership checks, so every operation answers for any chat.
const TOKENS = JSON.parse(open(__ENV.JWT_TOKENS_FILE || '/tokens.json'));

/** EdDSA JWT of seeded user `id`, valid for the run. */
function jwt(id) {
  const token = TOKENS[String(id)];
  if (!token) throw new Error(`No token for user ${id}: sign it in performance_test.sh`);
  return token;
}

const AUTH = { Authorization: `Bearer ${jwt(1)}` };

// Rows of init-perf/message.sql: agent 400001 + r is a member of chat 100000 + r (and 102000 + r).
const AGENTS = { first: 400001, count: 2000 };
const GROUP_CHATS = { first: 100000, count: 4000 };
const CHATS_PER_AGENT = 16;
const HOT_CHAT_ID = 100000;
const HOT_MEMBERS = 8; // agents 400001 + 250 * k
const HOT_MESSAGES = 10000;
const PAGE = 50;
// Busy chats of init-perf/message.sql (MAIR-524): 100000 + r for r = 1..100, 100 messages each, agent
// 400001 + r is a member.
const BUSY_CHATS = { firstRank: 1, count: 100, messages: 100 };


// Fixed-rate `GET /api/v1/chats/` as agents.
const CHATS_RUSH_RATE = PROFILE.rushRate; // requests per second
const CHATS_RUSH_BUDGET_MS = 200;

// Fixed-rate incremental reads (MAIR-524), as members of the busy chats.
const POLL_RATE = PROFILE.pollRate; // iterations per second
const POLL_BUDGET_MS = 200;

const randomInt = (max) => Math.floor(Math.random() * max);

const agentTokens = {};

/** `Authorization` header of seeded agent `id`. */
function agentAuth(id) {
  if (!agentTokens[id]) agentTokens[id] = { Authorization: `Bearer ${jwt(id)}` };
  return agentTokens[id];
}

/** A random seeded agent and one of its group chats. */
function randomAgent() {
  const rank = randomInt(AGENTS.count);
  const chatId = GROUP_CHATS.first + rank + (randomInt(2) === 0 || rank + AGENTS.count >= GROUP_CHATS.count ? 0 : AGENTS.count);
  return { headers: agentAuth(AGENTS.first + rank), chatId };
}

/** A random seeded agent by rank (it is a member of chat `GROUP_CHATS.first + rank`). */
function randomAgentRank() {
  const rank = randomInt(AGENTS.count);
  return { rank, headers: agentAuth(AGENTS.first + rank) };
}

/** A member of the hot chat. */
const hotMember = () => agentAuth(AGENTS.first + 250 * randomInt(HOT_MEMBERS));

// Plain `User` accounts seeded by init-test.sql.
const MEMBER_ID = 2;
const OTHER_MEMBER_ID = 3;

// p(95) latency budget of the posts of the `websocket` scenario, in ms.
const WRITE_BUDGET_MS = 500;

// The WebSocket; its plain GET is counted in the `stream` scenario.
const WS_PATH = '/api/v1/chats/ws';
/** Paths of the realtime routes: their GET is covered by `streamHandlers`, not by the reads. */
export const realtimePaths = [WS_PATH];

// `websocket` scenario. Sockets held at once: one per VU.
const WS_VUS = PROFILE.wsVus;
// How long a VU keeps its socket open, and how often the Admin posts in its chat meanwhile.
const WS_SESSION_MS = 20000;
const WS_POST_EVERY_MS = 2000;
// A frame still missing this long after the last post counts as lost.
const WS_DRAIN_MS = 2000;
// p(95) budget from the start of the POST to the NEW_MSG frame (the epic asks for under a second).
const WS_DELIVERY_BUDGET_MS = 1000;
// p(95) budget of the handshake (upgrade included).
const WS_CONNECT_BUDGET_MS = 500;
// The listener of VU n (exec.vu.idInTest, unique in the run) is agent WS_AGENTS.first + n: ranks
// 1001.. hold no hot or busy chat.
const WS_AGENTS = { first: 401001 };
const wsFrameDelivery = new Trend('ws_frame_delivery', true);
const wsFramesLost = new Counter('ws_frames_lost');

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

/** Chat of the Admin (added automatically, never listed in `members`) and `memberIds`. */
function createChat(name, memberIds) {
  return fixture('POST', '/api/v1/chats/', { name, members: memberIds }).json('id');
}

function deleteChat(chatId) {
  fixture('DELETE', `/api/v1/chats/${chatId}/`);
}

function postMessage(chatId, content) {
  return fixture('POST', `/api/v1/chats/${chatId}/messages/`, { content, citation: null }).json('id');
}

function deleteMessage(chatId, messageId) {
  fixture('DELETE', `/api/v1/chats/${chatId}/messages/${messageId}/`);
}

export const readHandlers = {
  // A third of the lists search the agent's chats by the name of a member it shares chat `100000 + rank`
  // with (MAIR-507): the full name "Agent Perf <id>", which must find that chat.
  'GET /api/v1/chats/': ({ request }) => {
    if (randomInt(3) === 0) {
      const { rank, headers } = randomAgentRank();
      const coMember = AGENTS.first + ((rank + 250) % AGENTS.count);
      const res = request({ query: { search: `Agent Perf ${coMember}` }, headers });
      check(res, {
        'search chats 200': (r) => r.status === 200,
        'search chats finds the chat shared with the member': (r) =>
          r.status === 200 && r.json('chats').some((chat) => chat.id === GROUP_CHATS.first + rank),
      });
      return;
    }
    check(request({ query: { offset: randomInt(CHATS_PER_AGENT) }, headers: randomAgent().headers }), {
      'list chats 200': (r) => r.status === 200,
      // Every seeded agent is in 16 group chats: an empty page means the seed was not loaded.
      'list chats reads the seed': (r) => r.status === 200 && r.json('chats').length > 0,
      // The list carries what it displays: a name for every chat (a direct chat is named after its
      // contact) and a member count.
      'list chats carries names and member counts': (r) =>
        r.status === 200 && r.json('chats').every((chat) => chat.name.length > 0 && chat.member_count >= 2),
    });
  },
  // The unread badge (MAIR-1106): one aggregate over the agent's 16 group chats.
  // Global search of the shared header: the chats and messages of the agent.
  'GET /api/v1/chats/search': ({ request }) =>
    check(request({ query: { q: 'perf', limit: 8 }, headers: randomAgentRank().headers }), {
      'search 200': (r) => r.status === 200,
      'search answers a list': (r) => r.status === 200 && Array.isArray(r.json('items')),
    }),
  'GET /api/v1/chats/unread/': ({ request }) =>
    check(request({ headers: randomAgent().headers }), {
      'unread total 200': (r) => r.status === 200,
      'unread total is a count': (r) =>
        // Every chat counted in `unread_chats` holds at least one unread message.
        r.status === 200 && r.json('unread_chats') >= 0 && r.json('unread_chats') <= r.json('unread_count'),
    }),
  // A third of the reads page through the hot chat at a random depth.
  'GET /api/v1/chats/{chat_id}/': ({ request, data }) => {
    const hot = randomInt(3) === 0;
    const agent = hot ? undefined : randomAgent();
    const chatId = hot ? HOT_CHAT_ID : agent.chatId;
    const res = hot
      ? request({
          path: { chat_id: HOT_CHAT_ID },
          query: { before: data.hotNewestId + 1 - randomInt(HOT_MESSAGES), limit: PAGE },
          headers: hotMember(),
        })
      : request({ path: { chat_id: chatId }, headers: agent.headers });
    check(res, {
      'get chat 200': (r) => r.status === 200,
      'get chat reads the seeded messages': (r) => r.status === 200 && r.json('messages').length > 0,
      // The header of the chat comes with the page (MAIR-507).
      'get chat carries its header': (r) =>
        r.status === 200 && r.json('chat.id') === chatId && r.json('chat.name').length > 0 && r.json('chat.member_count') === 8,
    });
  },
  'GET /api/v1/chats/{chat_id}/users/': ({ request }) => {
    const agent = randomAgent();
    check(request({ path: { chat_id: agent.chatId }, headers: agent.headers }), {
      'list chat users 200': (r) => r.status === 200,
      'list chat users reads the seeded members': (r) => r.status === 200 && r.json('users').length >= 8,
      // The members come with their names (MAIR-507).
      'list chat users carries the names': (r) =>
        r.status === 200 && r.json('users').every((user) => user.first_name === 'Agent' && user.last_name.startsWith('Perf ')),
    });
  },
  // MAIR-1155: search in one of the agent's chats, its messages ("Perf message <n>", 25 per chat)
  // or its members (8 "Agent Perf <id>").
  'GET /api/v1/chats/{chat_id}/search/': ({ request }) => {
    const agent = randomAgent();
    const people = randomInt(2) === 0;
    const res = request({
      path: { chat_id: agent.chatId },
      query: people ? { q: 'Agent Perf', type: 'people' } : { q: 'Perf message 1', limit: 20 },
      headers: agent.headers,
    });
    check(res, {
      'search chat 200': (r) => r.status === 200,
      'search chat finds the seeded rows': (r) =>
        r.status === 200 && r.json('items').length > 0 && r.json('total') >= r.json('items').length,
    });
  },
  'GET /api/v1/chats/{chat_id}/mention-groups/': ({ request }) => {
    const agent = randomAgent();
    check(request({ path: { chat_id: agent.chatId }, headers: agent.headers }), {
      'mention groups 200': (r) => r.status === 200 && Array.isArray(r.json('groups')),
    });
  },
  // The download of an attachment, as the Admin in its write sandbox: the stack's storage receives
  // nothing, so the file `setup()` signed stays pending and its download answers 404, which is what
  // the coverage counts. A GET, so it lives here: `load-test.js` runs a GET of `writeHandlers` nowhere.
  'GET /api/v1/chats/{chat_id}/attachments/{attachment_id}/': ({ request, data }) =>
    check(
      request({
        path: { chat_id: data.writeChatId, attachment_id: data.pendingAttachmentId },
        params: { responseCallback: http.expectedStatuses(404) },
      }),
      { "a pending attachment is nobody's download": (r) => r.status === 404 },
    ),
};

export const streamHandlers = {
  // k6/http cannot upgrade a connection: the plain GET answers 400, and it is what the coverage
  // counts. The real sockets are the `websocket` scenario.
  'GET /api/v1/chats/ws': ({ request }) =>
    check(request({ params: { responseCallback: http.expectedStatuses(400) } }), {
      'ws plain GET 400': (r) => r.status === 400,
    }),
};

export const writeHandlers = {
  // Chats: create → delete.
  'POST /api/v1/chats/': ({ request }) => {
    const res = request({ body: { name: 'k6 create chat', members: [MEMBER_ID] } });
    check(res, { 'create chat 200': (r) => r.status === 200 });
    if (res.status === 200) deleteChat(res.json('id'));
  },
  // The direct chat of the Admin and MEMBER_ID: the same chat for every call (one per pair), so
  // both VUs may open it at once; teardown() deletes it.
  'POST /api/v1/chats/direct/': ({ request }) => {
    check(request({ body: { contact_id: MEMBER_ID } }), {
      'open direct chat 200': (r) => r.status === 200,
    });
  },
  'DELETE /api/v1/chats/{chat_id}/': ({ request }) => {
    const chatId = createChat('k6 delete chat', [MEMBER_ID]);
    check(request({ path: { chat_id: chatId } }), { 'delete chat 204': (r) => r.status === 204 });
  },

  // Messages of the write sandbox chat: post → patch → delete.
  'POST /api/v1/chats/{chat_id}/messages/': ({ request, data }) => {
    const res = request({
      path: { chat_id: data.writeChatId },
      body: { content: 'La réunion est décalée à 15h.', citation: null },
    });
    check(res, { 'post message 200': (r) => r.status === 200 });
    if (res.status === 200) deleteMessage(data.writeChatId, res.json('id'));
  },
  'PATCH /api/v1/chats/{chat_id}/messages/{message_id}/': ({ request, data }) => {
    const messageId = postMessage(data.writeChatId, 'k6 message to edit');
    check(
      request({
        path: { chat_id: data.writeChatId, message_id: messageId },
        body: { content: 'La réunion est finalement décalée à 16h.' },
      }),
      { 'patch message 200': (r) => r.status === 200 },
    );
    deleteMessage(data.writeChatId, messageId);
  },
  'DELETE /api/v1/chats/{chat_id}/messages/{message_id}/': ({ request, data }) => {
    const messageId = postMessage(data.writeChatId, 'k6 message to delete');
    check(request({ path: { chat_id: data.writeChatId, message_id: messageId } }), {
      'delete message 204': (r) => r.status === 204,
    });
  },

  // Reactions (MAIR-1155), on a message of the write sandbox: react → remove.
  'POST /api/v1/chats/{chat_id}/messages/{message_id}/reactions/': ({ request, data }) => {
    const messageId = postMessage(data.writeChatId, 'k6 message to react to');
    check(
      request({ path: { chat_id: data.writeChatId, message_id: messageId }, body: { emoji: '👍' } }),
      {
        'add reaction 200': (r) => r.status === 200,
        'add reaction answers the reactions': (r) => r.status === 200 && r.json('reactions.0.count') === 1,
      },
    );
    deleteMessage(data.writeChatId, messageId);
  },
  'DELETE /api/v1/chats/{chat_id}/messages/{message_id}/reactions/': ({ request, data }) => {
    const messageId = postMessage(data.writeChatId, 'k6 message to unreact');
    fixture('POST', `/api/v1/chats/${data.writeChatId}/messages/${messageId}/reactions/`, { emoji: '👍' });
    check(
      request({ path: { chat_id: data.writeChatId, message_id: messageId }, query: { emoji: '👍' } }),
      {
        'remove reaction 200': (r) => r.status === 200,
        'remove reaction answers what is left': (r) => r.status === 200 && r.json('reactions').length === 0,
      },
    );
    deleteMessage(data.writeChatId, messageId);
  },

  // Attachments: signing writes a pending row the Admin never sends (no inverse route); the stack's
  // storage signs locally and receives nothing, so a file is never downloadable here (the download
  // is a read, in `readHandlers`).
  'POST /api/v1/chats/{chat_id}/attachments/': ({ request, data }) =>
    check(
      request({
        path: { chat_id: data.writeChatId },
        body: { file_name: 'k6 compte rendu.pdf', content_type: 'application/pdf', size_bytes: 2048 },
      }),
      {
        'sign attachment 200': (r) => r.status === 200,
        'sign attachment gives a PUT': (r) => r.status === 200 && r.json('method') === 'PUT' && r.json('id') > 0,
      },
    ),

  // Read acknowledgement, on a chat of its own: the Admin posts a message and acknowledges it.
  'POST /api/v1/chats/{chat_id}/read/': ({ request }) => {
    const chatId = createChat('k6 acknowledge read', [MEMBER_ID]);
    const messageId = postMessage(chatId, 'k6 message to acknowledge');
    check(
      request({ path: { chat_id: chatId }, body: { readUntilMessageId: messageId } }),
      {
        'acknowledge read 200': (r) => r.status === 200,
        'own message is never unread': (r) => r.json('unread_count') === 0,
      },
    );
    deleteChat(chatId);
  },

  // Members, on a chat of their own: two VUs adding the same user to a shared chat would
  // answer 409.
  'POST /api/v1/chats/{chat_id}/users/': ({ request }) => {
    const chatId = createChat('k6 add member', [MEMBER_ID]);
    check(request({ path: { chat_id: chatId }, body: { users_id: [OTHER_MEMBER_ID] } }), {
      'add chat users 200': (r) => r.status === 200,
    });
    deleteChat(chatId);
  },
  'DELETE /api/v1/chats/{chat_id}/users/{user_id}/': ({ request }) => {
    const chatId = createChat('k6 remove member', [MEMBER_ID, OTHER_MEMBER_ID]);
    check(request({ path: { chat_id: chatId, user_id: OTHER_MEMBER_ID } }), {
      'remove chat user 204': (r) => r.status === 204,
    });
    deleteChat(chatId);
  },
};

/**
 * The scenarios of the module and their budgets, merged into the options of /load-test.js. The
 * rushes of the modules follow one another (see the `startTime` of each `k6/<module>.js`).
 */
export const scenarios = {
  websocket: {
    executor: 'constant-vus',
    exec: 'websocketScenario',
    startTime: '30s', // under the read and write load
    vus: WS_VUS,
    duration: '2m',
  },
  chats_rush: {
    executor: 'constant-arrival-rate',
    exec: 'chatsRushScenario',
    startTime: '2m', // after the rushes of the Project and Calendar modules
    rate: CHATS_RUSH_RATE,
    timeUnit: '1s',
    duration: '30s',
    preAllocatedVUs: 50,
    maxVUs: 200,
  },
  chat_poll: {
    executor: 'constant-arrival-rate',
    exec: 'chatPollScenario',
    startTime: '30s',
    rate: POLL_RATE,
    timeUnit: '1s',
    duration: '2m',
    preAllocatedVUs: 30,
    maxVUs: 150,
  },
};

export const thresholds = {
  'http_req_duration{op:chats_rush}': [`p(95)<${CHATS_RUSH_BUDGET_MS}`],
  'http_req_duration{op:chat_since}': [`p(95)<${POLL_BUDGET_MS}`],
  'http_req_duration{op:chats_since}': [`p(95)<${POLL_BUDGET_MS}`],
  // The WebSocket: every post reached its socket, fast enough, and the handshakes stayed quick.
  ws_frame_delivery: [`p(95)<${WS_DELIVERY_BUDGET_MS}`],
  ws_frames_lost: ['count==0'],
  'ws_connecting{scenario:websocket}': [`p(95)<${WS_CONNECT_BUDGET_MS}`],
  'http_req_duration{op:ws_post}': [`p(95)<${WRITE_BUDGET_MS}`],
};

/**
 * The newest message of the hot chat (its page cursor), the latest change cursor of every busy
 * chat (where its members poll from), the sandbox of the writes and a file signed in it that
 * stays pending (the download read).
 */
export function setup() {
  const page = fixture('GET', `/api/v1/chats/${HOT_CHAT_ID}/?limit=1`).json();
  const hotNewestId = page.messages[page.messages.length - 1].id;
  const busyCursors = {};
  for (let rank = BUSY_CHATS.firstRank; rank < BUSY_CHATS.firstRank + BUSY_CHATS.count; rank += 1) {
    const history = fixture('GET', `/api/v1/chats/${GROUP_CHATS.first + rank}/?limit=1`).json();
    busyCursors[rank] = { since: history.next_since, sinceId: history.next_since_id };
  }
  const writeChatId = createChat('k6 write sandbox', [MEMBER_ID]);
  const pendingAttachmentId = fixture('POST', `/api/v1/chats/${writeChatId}/attachments/`, {
    file_name: 'k6.pdf',
    content_type: 'application/pdf',
    size_bytes: 10,
  }).json('id');
  return { hotNewestId, busyCursors, writeChatId, pendingAttachmentId, startedAt: new Date().toISOString() };
}

export function teardown(data) {
  deleteChat(data.writeChatId);
  deleteChat(fixture('POST', '/api/v1/chats/direct/', { contact_id: MEMBER_ID }).json('id'));
}

export function chatsRushScenario() {
  const res = http.get(`${BASE_URL}/api/v1/chats/`, { headers: randomAgent().headers, tags: { op: 'chats_rush' } });
  check(res, {
    'chats rush 200': (r) => r.status === 200,
    'chats rush reads the seed': (r) => r.status === 200 && r.json('chats').length > 0,
    'chats rush carries names and member counts': (r) =>
      r.status === 200 && r.json('chats').every((chat) => chat.name.length > 0 && chat.member_count >= 2),
  });
}

/**
 * A chat of the Admin and the VU's listener, one socket of GET /api/v1/chats/ws held WS_SESSION_MS by the
 * listener while the Admin posts in the chat, then the chat is deleted. A post is pending until its
 * NEW_MSG frame arrives; one still pending WS_DRAIN_MS after the last post is lost. Frames are
 * handled once the POST returned (one event loop per VU), so the delivery time is measured from the
 * start of the POST. The listener is a member of seeded chats too: only the frames of this chat are
 * checked.
 */
export function websocketScenario() {
  const listenerId = WS_AGENTS.first + exec.vu.idInTest;
  const chatId = createChat(`k6 websocket ${exec.vu.idInTest}-${exec.vu.iterationInScenario}`, [listenerId]);
  const pending = {};
  let posts = 0;
  let closing = false;
  let closedByServer = false;
  let unexpected = 0;
  const res = ws.connect(
    `${BASE_URL.replace(/^http/, 'ws')}${WS_PATH}`,
    { headers: agentAuth(listenerId), tags: { op: 'ws_session' } },
    (socket) => {
      socket.on('message', (raw) => {
        const frame = JSON.parse(raw);
        if (frame.chat_id !== chatId) return;
        const startedAt = frame.type === 'NEW_MSG' ? pending[frame.message_id] : undefined;
        if (startedAt === undefined) {
          unexpected += 1;
          return;
        }
        wsFrameDelivery.add(Date.now() - startedAt);
        delete pending[frame.message_id];
      });
      socket.on('close', () => { closedByServer = !closing; });
      const openedAt = Date.now();
      socket.setInterval(() => {
        // The last WS_DRAIN_MS only wait for the frames of the posts already sent.
        if (Date.now() - openedAt >= WS_SESSION_MS) return;
        const startedAt = Date.now();
        const post = http.post(
          `${BASE_URL}/api/v1/chats/${chatId}/messages/`,
          JSON.stringify({ content: `k6 websocket ${posts}`, citation: null }),
          // A fresh connection per post: between two iterations the keep-alive connection idles past
          // the server's keep-alive timeout, and reusing it as the server closes it resets the POST.
          { headers: Object.assign({ 'Content-Type': 'application/json', Connection: 'close' }, AUTH), tags: { op: 'ws_post' } },
        );
        posts += 1;
        if (check(post, { 'ws post 200': (r) => r.status === 200 })) pending[post.json('id')] = startedAt;
      }, WS_POST_EVERY_MS);
      socket.setTimeout(() => { closing = true; socket.close(); }, WS_SESSION_MS + WS_DRAIN_MS);
    },
  );
  deleteChat(chatId);
  const lost = Object.keys(pending).length;
  wsFramesLost.add(lost);
  check(res, {
    'ws upgraded': (r) => r && r.status === 101,
    'ws stays open': () => !closedByServer,
    'ws every post delivered': () => posts > 0 && lost === 0,
    'ws no unknown signal of the chat': () => unexpected === 0,
  });
}

/**
 * The polling that replaced the reloads (MAIR-524): one busy chat read since its latest cursor
 * (empty, the cursor comes back unchanged) or from the beginning (a full page of changes,
 * tombstones included), then the agent's chat list since the start of the run.
 */
export function chatPollScenario(data) {
  const rank = BUSY_CHATS.firstRank + randomInt(BUSY_CHATS.count);
  const chatId = GROUP_CHATS.first + rank;
  const headers = agentAuth(AGENTS.first + rank);
  const catchUp = randomInt(4) === 0;
  const cursor = catchUp ? { since: '2000-01-01T00:00:00Z', sinceId: 0 } : data.busyCursors[rank];
  const query = `since=${encodeURIComponent(cursor.since)}&since_id=${cursor.sinceId}&limit=${PAGE}`;
  const res = http.get(`${BASE_URL}/api/v1/chats/${chatId}/?${query}`, { headers, tags: { op: 'chat_since' } });
  check(res, {
    'chat since 200': (r) => r.status === 200,
    'chat since pages the changes': (r) =>
      r.status === 200 &&
      (catchUp
        ? r.json('messages').length === PAGE && r.json('has_more') === true
        : r.json('next_since_id') >= cursor.sinceId && r.json('next_before') === null),
  });
  const list = http.get(`${BASE_URL}/api/v1/chats/?since=${encodeURIComponent(data.startedAt)}`, {
    headers,
    tags: { op: 'chats_since' },
  });
  check(list, { 'chats since 200': (r) => r.status === 200 });
}
