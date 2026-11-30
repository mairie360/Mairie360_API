// k6 handlers of the Core module, composed by /load-test.js (see its header).
//
// Volume seed (init-perf/core.sql): 10 000 agents and 300 groups. The authentication flows run end to end
// on throwaway accounts: the Admin creates the account, first sign-in (412), forced password change,
// sign-in, refresh, revocation, and the password reset through the token the API e-mails to the fake
// Resend (read from its request journal).
// - reads and writes: every handler creates the accounts and rows it needs and deletes them;
// - `exports` (coverage set): the GDPR exports, at a low fixed rate with their own budget;
// - `policy` (coverage set): the second-factor policy and what depends on it, once, alone, after
//   every other scenario (a mandatory second factor makes every sign-in answer 202);
// - `login_rush`: the morning rush of password sign-ins on accounts created by `setup()`.
import http from 'k6/http';
import exec from 'k6/execution';
import { check, fail, sleep } from 'k6';
import crypto from 'k6/crypto';
import encoding from 'k6/encoding';
import { PROFILE } from '/k6/common.js';

const BASE_URL = (__ENV.BASE_URL || 'http://localhost:3000').replace(/\/+$/, '');
const FAKE_RESEND_URL = (__ENV.FAKE_RESEND_URL || 'http://localhost:8025').replace(/\/+$/, '');

// Admin JWT (sub=1, the Admin seeded by liquibase, role=admin) signed with the stack's random
// Ed25519 key by stack_secrets.sh (MAIR-428, MAIR-680): no token is committed any more.
const TOKEN = __ENV.JWT;
if (!TOKEN) {
  throw new Error('JWT is not set: run performance_test.sh, which signs the admin token.');
}
const AUTH = { Authorization: `Bearer ${TOKEN}` };

// Plain `User` account seeded by init-test.sql.
const MEMBER_ID = 2;

const FIRST_PASSWORD = 'MotDePasse!123';
const PASSWORD = 'NouveauMotDePasse!123';
const DEVICE = 'k6 load test';

// p(95) latency budget of each family of operations, in ms (reference machine).
const WRITE_BUDGET_MS = 500;
const LOGIN_RUSH_BUDGET_MS = 1000;
const EXPORT_BUDGET_MS = 1000;
// GDPR export iterations per minute (both operations each iteration): rare in real life, kept steady here.
const EXPORT_RATE_PER_MINUTE = 6;


// Morning rush: logins per second at the peak, spread over LOGIN_RUSH_ACCOUNTS accounts.
const LOGIN_RUSH_RATE = PROFILE.loginRushRate;
const LOGIN_RUSH_ACCOUNTS = 40;

// Agents seeded by init-perf/core.sql (perf.agent.<n>@mairie360.fr), 20 per page of the admin list.
const SEEDED_AGENTS = 10000;
const ADMIN_PAGE_SIZE = 20;

const READ_METHODS = ['get', 'head', 'options'];



let sequence = 0;

/** Suffix unique across VUs, iterations and runs, for e-mails, role and group names. */
function unique() {
  sequence += 1;
  return `${exec.vu.idInTest}-${sequence}-${Date.now() % 100000000}`;
}

/**
 * Raw call for the fixtures of setup(), teardown() and the write handlers, outside the coverage
 * count. Tagged `op: fixture` so it stays out of the per-operation latency thresholds, but it
 * still counts in `http_req_failed` (unless `expected` lists its status). Aborts the handler (or
 * setup) on any other status.
 */
function fixture(method, path, body, { headers = AUTH, expected = [200, 201, 204] } = {}) {
  const res = http.request(
    method,
    `${BASE_URL}${path}`,
    body === undefined ? null : JSON.stringify(body),
    {
      headers: Object.assign({ 'Content-Type': 'application/json' }, headers),
      tags: { op: 'fixture' },
      responseCallback: http.expectedStatuses(...expected),
    },
  );
  if (!expected.includes(res.status)) {
    fail(`fixture ${method} ${path} answered ${res.status}: ${res.body}`);
  }
  return res;
}

/** The session id (`sid` claim) of a session JWT (MAIR-823). */
function sessionIdOf(jwt) {
  return JSON.parse(encoding.b64decode(jwt.split('.')[1], 'rawurl', 's')).sid;
}

function bearer(jwt) {
  return { Authorization: `Bearer ${jwt}` };
}

function deleteUser(userId) {
  fixture('DELETE', `/api/v1/admin/users/${userId}/`);
}

/** Account created by the admin, still in first connection: its login answers 412 with a token. */
function registerAccount(tag) {
  const email = `k6.${tag}.${unique()}@mairie360.fr`;
  // The creation answers the id of the account: no search by e-mail (MAIR-474).
  const id = fixture('POST', '/api/v1/admin/users/', {
    first_name: 'Agent',
    last_name: 'Charge',
    email,
    password: FIRST_PASSWORD,
  }).json('id');
  return { email, id };
}

function firstConnectionToken(account) {
  return fixture(
    'POST',
    '/api/v1/auth/login',
    { email: account.email, password: FIRST_PASSWORD, device_info: DEVICE },
    { expected: [412] },
  ).json('token');
}

/** Account past its first connection, logging in with PASSWORD. */
function activeAccount(tag) {
  const account = registerAccount(tag);
  fixture('POST', '/api/v1/auth/force_change_password', {
    token: firstConnectionToken(account),
    new_password: PASSWORD,
  });
  return account;
}

/** Session of `account`: its JWT and refresh token. */
function login(account) {
  const res = fixture('POST', '/api/v1/auth/login', {
    email: account.email,
    password: PASSWORD,
    device_info: DEVICE,
  });
  return { jwt: res.headers.Authorization.replace(/^Bearer /, ''), refresh: res.json('refresh_token') };
}

// MAIR-805: second factor. RFC 6238 code of `secret` (base32) at `step`, as an authenticator app computes it.
const BASE32 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
function totp(secret, step) {
  let bits = '';
  for (const ch of secret) bits += BASE32.indexOf(ch).toString(2).padStart(5, '0');
  const key = new Uint8Array(Math.floor(bits.length / 8));
  for (let i = 0; i < key.length; i += 1) key[i] = parseInt(bits.slice(i * 8, i * 8 + 8), 2);
  const counter = new Uint8Array(8);
  for (let i = 7, n = step; i >= 0; i -= 1, n = Math.floor(n / 256)) counter[i] = n % 256;
  const mac = new Uint8Array(crypto.hmac('sha1', key.buffer, counter.buffer, 'binary'));
  const o = mac[19] & 0x0f;
  const n = (((mac[o] & 0x7f) << 24) | (mac[o + 1] << 16) | (mac[o + 2] << 8) | mac[o + 3]) % 1000000;
  return String(n).padStart(6, '0');
}
const currentStep = () => Math.floor(Date.now() / 30000);

/** Active account whose second factor is enrolled: its session, TOTP secret and backup codes. */
function protectedAccount(tag) {
  const account = activeAccount(tag);
  const session = login(account);
  const headers = bearer(session.jwt);
  const secret = fixture('POST', '/api/v1/user/me/2fa/setup/', undefined, { headers }).json('secret');
  const codes = fixture('POST', '/api/v1/user/me/2fa/confirm/', { code: totp(secret, currentStep()) }, { headers }).json('backup_codes');
  return { account, session, headers, secret, codes };
}

/** Password login of a protected account: the login token of the second step (202). */
function loginToken(account) {
  return fixture('POST', '/api/v1/auth/login', { email: account.email, password: PASSWORD, device_info: DEVICE }, {
    expected: [202],
  }).json('token');
}

/**
 * Password reset token the API e-mailed to `email`: the `RESET_URL` variable of the
 * `account-password-reset` template, read back from the fake Resend's request journal. `variable`
 * names another link variable (`CONFIRM_URL` of `account-email-change-confirm`).
 */
function resetToken(email, variable = 'RESET_URL') {
  const query = JSON.stringify({
    method: 'POST',
    url: '/emails',
    bodyPatterns: [{ matchesJsonPath: `$.to[?(@ == '${email}')]` }],
  });
  for (let attempt = 0; attempt < 10; attempt += 1) {
    const found = http.post(`${FAKE_RESEND_URL}/__admin/requests/find`, query, {
      headers: { 'Content-Type': 'application/json' },
      tags: { op: 'fixture' },
    });
    const requests = found.status === 200 ? found.json('requests') || [] : [];
    if (requests.length > 0) {
      const body = JSON.parse(requests[requests.length - 1].body);
      const url = (body.template && body.template.variables && body.template.variables[variable]) || '';
      const token = /[?&]token=([0-9a-f-]{36})/.exec(url);
      if (token) return token[1];
    }
    sleep(0.2);
  }
  return fail(`fixture: no reset e-mail for ${email} in the fake Resend`);
}

function createRole(tag) {
  const name = `k6-${tag}-${unique()}`;
  fixture('POST', '/api/v1/admin/roles/', { name, description: 'k6 fixture', can_be_deleted: true });
  const role = fixture('GET', '/api/v1/admin/roles/')
    .json('roles')
    .find((r) => r.name === name);
  if (!role) fail(`fixture: role ${name} not listed`);
  return role.id;
}

function deleteRole(roleId) {
  fixture('DELETE', `/api/v1/admin/roles/${roleId}`);
}

function createGroup(tag) {
  return fixture('POST', '/api/v1/groups/', { name: `k6 ${tag} ${unique()}`, description: 'k6 fixture' }).json('id');
}

function deleteGroup(groupId) {
  fixture('DELETE', `/api/v1/groups/${groupId}/`);
}

function addGroupMember(groupId, userId) {
  fixture('POST', `/api/v1/groups/${groupId}/users/`, { user_id: userId });
}

/** Grants MEMBER_ID a `read` access on the group `groupId` (a resource instance of type `groups`). */
function grantGroupAccess(groupId) {
  fixture('POST', '/api/v1/ressources/add_access', {
    user_id: MEMBER_ID,
    resource_id: groupId,
    ressource_type: 'groups',
    access_type: 'Read',
  });
}

function groupAccesses(groupId) {
  return fixture('POST', `/api/v1/ressources/${groupId}/access?ressource_type=groups`).json('accesses');
}

function revokeAccess(accessId) {
  fixture('POST', '/api/v1/ressources/remove_access', { access_id: accessId });
}


// A 64-byte WebP: Core only checks the RIFF/WEBP signature and the size.
const WEBP_PHOTO = new Uint8Array(64);
WEBP_PHOTO.set([0x52, 0x49, 0x46, 0x46, 0, 0, 0, 0, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x20]);

export const readHandlers = {
  // MAIR-680: the public keys of the session JWTs.
  'GET /api/v1/auth/jwks': ({ request }) =>
    check(request(), { 'jwks 200': (r) => r.status === 200 && Array.isArray(r.json('keys')) }),
  // Global search of the shared header (agents): a seeded name, case-insensitive.
  'GET /api/v1/user/search': ({ request }) =>
    check(request({ query: { q: 'martin', limit: 8 } }), {
      'search 200': (r) => r.status === 200,
      'search finds seeded agents': (r) => r.status === 200 && r.json('items').length > 0,
    }),

  // Directory and profile.
  // The directory is cached in Redis for 60 s, one entry per filter set (MAIR-524). Three
  // iterations out of four repeat the same query ('martin' matches hundreds of seeded agents: the
  // page is full), served from the cache after the first one; the fourth searches one seeded
  // e-mail picked at random, a filter set nobody asked yet, so the Postgres path stays measured
  // under the same p(95) budget.
  'GET /api/v1/user/': ({ request }) => {
    if (exec.scenario.iterationInTest % 4 === 3) {
      const n = 1 + Math.floor(Math.random() * 10000);
      return check(request({ query: { search: `perf.agent.${n}@`, limit: 50 } }), {
        'directory 200': (r) => r.status === 200,
        'directory finds the searched agent': (r) => r.status === 200 && r.json('users').length === 1,
      });
    }
    return check(request({ query: { search: 'martin', limit: 50 } }), {
      'directory 200': (r) => r.status === 200,
      'directory reads the seed': (r) => r.status === 200 && r.json('users').length === 50,
    });
  },
  'GET /api/v1/user/me/': ({ request }) => check(request(), { 'me 200': (r) => r.status === 200 }),
  // 404 while the caller has no photo: a documented answer, not a failed request.
  'GET /api/v1/user/me/photo': ({ request }) =>
    check(request({ params: { responseCallback: http.expectedStatuses(200, 404) } }), {
      'photo 200 or none 404': (r) => r.status === 200 || r.status === 404,
    }),
  'GET /api/v1/user/me/2fa/': ({ request }) =>
    check(request(), { 'second factor status 200': (r) => r.status === 200 && r.json('enabled') === false }),
  'GET /api/v1/user/me/passkeys/': ({ request }) =>
    check(request(), { 'passkeys 200': (r) => r.status === 200 && Array.isArray(r.json()) }),
  'GET /api/v1/user/me/notifications/': ({ request }) =>
    check(request(), { 'notification settings 200': (r) => r.status === 200 }),
  'GET /api/v1/user/me/preferences/': ({ request }) =>
    check(request(), { 'preferences 200': (r) => r.status === 200 }),
  'GET /api/v1/user/{id}/': ({ request }) =>
    check(request({ path: { id: MEMBER_ID } }), { 'user 200': (r) => r.status === 200 }),
  'GET /api/v1/roles/': ({ request }) => check(request(), { 'roles 200': (r) => r.status === 200 }),

  // Sessions of the caller (the static JWT has none: empty lists).
  'GET /api/v1/sessions/': ({ request }) => check(request(), { 'sessions 200': (r) => r.status === 200 }),
  'GET /api/v1/sessions/history': ({ request }) =>
    check(request(), { 'session history 200': (r) => r.status === 200 }),

  // Groups.
  // The Admin is a member of 300 seeded groups.
  'GET /api/v1/groups/': ({ request }) =>
    check(request(), {
      'groups 200': (r) => r.status === 200,
      'groups reads the seed': (r) => r.status === 200 && r.json('groups').length > 0,
    }),
  'GET /api/v1/groups/{group_id}/': ({ request, data }) =>
    check(request({ path: { group_id: data.groupId } }), { 'group 200': (r) => r.status === 200 }),
  'GET /api/v1/groups/{group_id}/users/': ({ request, data }) =>
    check(request({ path: { group_id: data.groupId } }), { 'group users 200': (r) => r.status === 200 }),

  // Administration.
  // Any page of the 10 000 agents, the last ones included (deep OFFSET).
  'GET /api/v1/admin/users/': ({ request }) => {
    const page = 1 + Math.floor(Math.random() * (SEEDED_AGENTS / ADMIN_PAGE_SIZE));
    check(request({ query: { page, page_size: ADMIN_PAGE_SIZE } }), {
      'admin users 200': (r) => r.status === 200,
      'admin users reads the seed': (r) =>
        r.status === 200 && r.json('total') >= SEEDED_AGENTS && r.json('users').length > 0,
    });
  },
  'GET /api/v1/admin/users/{userId}/': ({ request }) =>
    check(request({ path: { userId: MEMBER_ID } }), { 'admin user 200': (r) => r.status === 200 }),
  'GET /api/v1/admin/roles/': ({ request }) => check(request(), { 'admin roles 200': (r) => r.status === 200 }),
  'GET /api/v1/admin/services/': ({ request }) =>
    check(request(), { 'admin services 200': (r) => r.status === 200 && Array.isArray(r.json('services')) }),
  // MAIR-773: stolen-session alerts (the static JWT's account has none) and the sign-in journal.
  'GET /api/v1/user/me/security-alert/': ({ request }) =>
    check(request(), { 'no pending security alert 204': (r) => r.status === 204 }),
  'GET /api/v1/admin/security-alerts/': ({ request }) =>
    check(request(), { 'security alerts 200': (r) => r.status === 200 && Array.isArray(r.json()) }),
  'GET /api/v1/admin/users/{userId}/connection-logs': ({ request }) =>
    check(request({ path: { userId: MEMBER_ID } }), {
      'connection logs 200': (r) => r.status === 200 && Array.isArray(r.json()),
    }),

};

export const writeHandlers = {

  // Authentication: account created by an admin → login (412) → force_change_password → login → refresh → revoke.
  'POST /api/v1/auth/force_change_password': ({ request }) => {
    const account = registerAccount('force');
    check(request({ body: { token: firstConnectionToken(account), new_password: PASSWORD } }), {
      'force change password 200': (r) => r.status === 200,
    });
    deleteUser(account.id);
  },
  'POST /api/v1/auth/login': ({ request }) => {
    const account = activeAccount('login');
    const res = request({ body: { email: account.email, password: PASSWORD, device_info: DEVICE } });
    check(res, { 'login 200': (r) => r.status === 200 && !!r.headers.Authorization });
    if (res.status === 200) {
      fixture('POST', '/api/v1/sessions/revoke', { refresh_token: res.json('refresh_token') }, {
        headers: { Authorization: res.headers.Authorization },
      });
    }
    deleteUser(account.id);
  },
  'POST /api/v1/sessions/refresh': ({ request }) => {
    const account = activeAccount('refresh');
    const session = login(account);
    const res = request({ body: { refresh_token: session.refresh }, headers: bearer(session.jwt) });
    check(res, {
      'refresh 200': (r) => r.status === 200 && !!r.headers.Authorization && !!r.json('refresh_token'),
    });
    // The refresh token is rotated (MAIR-390): only the returned one still revokes the session.
    if (res.status === 200) {
      fixture('POST', '/api/v1/sessions/revoke', { refresh_token: res.json('refresh_token') }, {
        headers: { Authorization: res.headers.Authorization },
      });
    }
    deleteUser(account.id);
  },
  // MAIR-692: logout from the refresh token alone, no JWT.
  'POST /api/v1/auth/logout': ({ request }) => {
    const account = activeAccount('auth-logout');
    const session = login(account);
    check(request({ body: { refresh_token: session.refresh } }), { 'auth logout 204': (r) => r.status === 204 });
    deleteUser(account.id);
  },
  'POST /api/v1/sessions/logout': ({ request }) => {
    const account = activeAccount('logout');
    const session = login(account);
    check(request({ headers: bearer(session.jwt) }), { 'logout 204': (r) => r.status === 204 });
    deleteUser(account.id);
  },
  'POST /api/v1/sessions/revoke': ({ request }) => {
    const account = activeAccount('revoke');
    const session = login(account);
    check(request({ body: { refresh_token: session.refresh }, headers: bearer(session.jwt) }), {
      'revoke 200': (r) => r.status === 200,
    });
    deleteUser(account.id);
  },

  // MAIR-823: end one other session by its id, or every other session; change one's own password.
  'DELETE /api/v1/sessions/{sessionId}/': ({ request }) => {
    const account = activeAccount('revoke-id');
    const current = login(account);
    const other = login(account);
    check(request({ path: { sessionId: sessionIdOf(other.jwt) }, headers: bearer(current.jwt) }), {
      'revoke session by id 204': (r) => r.status === 204,
    });
    deleteUser(account.id);
  },
  // MAIR-773: a front proxy reports a network change of a bound session (logged, nothing closed).
  'POST /api/v1/sessions/report': ({ request }) => {
    const account = activeAccount('report');
    const session = login(account);
    check(request({ headers: bearer(session.jwt), body: { level: 'ip_change', ip_address: '203.0.113.7', device_info: DEVICE } }), {
      'report 200': (r) => r.status === 200 && r.json('revoked') === false,
    });
    deleteUser(account.id);
  },
  // A possible stolen session closes it and queues an alert, which the next sign-in reads and acknowledges.
  'POST /api/v1/user/me/security-alert/{alertId}/acknowledge/': ({ request }) => {
    const account = activeAccount('alert');
    fixture('POST', '/api/v1/sessions/report', { level: 'possible', ip_address: '203.0.113.7', device_info: DEVICE }, {
      headers: bearer(login(account).jwt),
    });
    const session = login(account);
    const alertId = fixture('GET', '/api/v1/user/me/security-alert/', undefined, { headers: bearer(session.jwt) }).json('id');
    check(request({ headers: bearer(session.jwt), path: { alertId } }), { 'acknowledge alert 204': (r) => r.status === 204 });
    deleteUser(account.id);
  },
  'POST /api/v1/sessions/revoke-others': ({ request }) => {
    const account = activeAccount('revoke-others');
    const current = login(account);
    login(account);
    login(account);
    check(request({ headers: bearer(current.jwt) }), {
      'revoke others 200': (r) => r.status === 200 && r.json('revoked') === 2,
    });
    deleteUser(account.id);
  },
  'POST /api/v1/user/me/password': ({ request }) => {
    const account = activeAccount('password');
    const session = login(account);
    check(
      request({
        body: { current_password: PASSWORD, new_password: `${PASSWORD}-new` },
        headers: bearer(session.jwt),
      }),
      { 'change password 204': (r) => r.status === 204 },
    );
    deleteUser(account.id);
  },

  // Password reset: forgot_password → e-mail (fake Resend) → reset_password.
  'POST /api/v1/auth/forgot_password': ({ request }) => {
    const account = activeAccount('forgot');
    check(request({ body: { email: account.email } }), { 'forgot password 200': (r) => r.status === 200 });
    deleteUser(account.id);
  },
  'POST /api/v1/auth/reset_password': ({ request }) => {
    const account = activeAccount('reset');
    fixture('POST', '/api/v1/auth/forgot_password', { email: account.email });
    const res = request({
      body: { token: resetToken(account.email), new_password: FIRST_PASSWORD, device_info: DEVICE },
    });
    check(res, { 'reset password 200': (r) => r.status === 200 && !!r.headers.Authorization });
    if (res.status === 200) {
      fixture('POST', '/api/v1/sessions/revoke', { refresh_token: res.json('refresh_token') }, {
        headers: { Authorization: res.headers.Authorization },
      });
    }
    deleteUser(account.id);
  },

  // E-mail change: PATCH /user/me asks for a new address, its link (fake Resend) confirms it.
  'POST /api/v1/auth/confirm_email': ({ request }) => {
    const account = activeAccount('confirm');
    const session = login(account);
    const newEmail = `k6.moved.${unique()}@mairie360.fr`;
    fixture('PATCH', '/api/v1/user/me/', { email: newEmail, current_password: PASSWORD }, {
      headers: bearer(session.jwt),
    });
    check(request({ body: { token: resetToken(newEmail, 'CONFIRM_URL') } }), {
      'confirm e-mail 200': (r) => r.status === 200,
    });
    deleteUser(account.id);
  },

  // Own profile of the Admin (idempotent value).
  'PATCH /api/v1/user/me/': ({ request }) =>
    check(request({ body: { phone: '06 12 34 56 78', phone_country: 'FR', job_title: 'Head of roads' } }), {
      'patch me 200': (r) => r.status === 200,
    }),
  // The Settings profile photo: a small WebP (RIFF/WEBP signature) set, then removed.
  'PUT /api/v1/user/me/photo': ({ request }) =>
    check(request({ body: WEBP_PHOTO.buffer, headers: { 'Content-Type': 'image/webp' } }), {
      'set photo 204': (r) => r.status === 204,
    }),
  'DELETE /api/v1/user/me/photo': ({ request }) =>
    check(request(), { 'delete photo 204': (r) => r.status === 204 }),
  'PATCH /api/v1/user/me/notifications/': ({ request }) =>
    check(request({ body: { email: true, system_updates: true, login_alerts: false } }), {
      'patch notification settings 200': (r) => r.status === 200 && r.json('system_updates') === true,
    }),
  'PATCH /api/v1/user/me/preferences/': ({ request }) =>
    check(request({ body: { theme: 'light', autosave: true } }), {
      'patch preferences 200': (r) => r.status === 200 && r.json('autosave') === true,
    }),

  // MAIR-805: second factor, on throwaway accounts (the Admin is never enrolled).
  'POST /api/v1/user/me/2fa/setup/': ({ request }) => {
    const account = activeAccount('2fa-setup');
    const session = login(account);
    check(request({ headers: bearer(session.jwt) }), { '2fa setup 200': (r) => r.status === 200 && !!r.json('secret') });
    deleteUser(account.id);
  },
  'POST /api/v1/user/me/2fa/confirm/': ({ request }) => {
    const account = activeAccount('2fa-confirm');
    const headers = bearer(login(account).jwt);
    const secret = fixture('POST', '/api/v1/user/me/2fa/setup/', undefined, { headers }).json('secret');
    const res = request({ body: { code: totp(secret, currentStep()) }, headers });
    check(res, { '2fa confirm 200': (r) => r.status === 200 && r.json('backup_codes').length === 10 });
    deleteUser(account.id);
  },
  'POST /api/v1/user/me/2fa/backup-codes/': ({ request }) => {
    const p = protectedAccount('2fa-codes');
    check(request({ body: { code: p.codes[0] }, headers: p.headers }), {
      '2fa backup codes 200': (r) => r.status === 200 && r.json('backup_codes').length === 10,
    });
    deleteUser(p.account.id);
  },
  'POST /api/v1/user/me/2fa/disable/': ({ request }) => {
    const p = protectedAccount('2fa-disable');
    check(request({ body: { password: PASSWORD, code: p.codes[0] }, headers: p.headers }), {
      '2fa disable 204': (r) => r.status === 204,
    });
    deleteUser(p.account.id);
  },
  'POST /api/v1/auth/login/2fa': ({ request }) => {
    const p = protectedAccount('2fa-login');
    const res = request({ body: { token: loginToken(p.account), code: p.codes[0] } });
    check(res, { '2fa login 200': (r) => r.status === 200 && !!r.headers.Authorization && !!r.json('refresh_token') });
    deleteUser(p.account.id);
  },
  'DELETE /api/v1/admin/users/{userId}/2fa': ({ request }) => {
    const p = protectedAccount('2fa-reset');
    check(request({ path: { userId: p.account.id } }), { 'admin reset 2fa 204': (r) => r.status === 204 });
    deleteUser(p.account.id);
  },

  // MAIR-584: an administrator closes the sessions of a user; MAIR-904: suspension.
  'DELETE /api/v1/admin/users/{userId}/sessions/{sessionId}': ({ request }) => {
    const account = activeAccount('close-one');
    login(account);
    const sessionId = fixture('GET', `/api/v1/admin/users/${account.id}/`).json('sessions.0.id');
    check(request({ path: { userId: account.id, sessionId } }), { 'admin close session 204': (r) => r.status === 204 });
    deleteUser(account.id);
  },

  'DELETE /api/v1/admin/users/{userId}/sessions': ({ request }) => {
    const account = activeAccount('close-all');
    login(account);
    check(request({ path: { userId: account.id } }), { 'admin close sessions 204': (r) => r.status === 204 });
    deleteUser(account.id);
  },

  'POST /api/v1/admin/users/{userId}/suspend': ({ request }) => {
    const account = activeAccount('suspend');
    check(request({ path: { userId: account.id } }), { 'admin suspend 204': (r) => r.status === 204 });
    deleteUser(account.id);
  },

  'POST /api/v1/admin/users/{userId}/reactivate': ({ request }) => {
    const account = activeAccount('reactivate');
    fixture('POST', `/api/v1/admin/users/${account.id}/suspend`);
    check(request({ path: { userId: account.id } }), { 'admin reactivate 204': (r) => r.status === 204 });
    deleteUser(account.id);
  },

  // Administration of accounts: create → patch → password → roles → delete.
  'POST /api/v1/admin/users/': ({ request }) => {
    const email = `k6.admin.${unique()}@mairie360.fr`;
    const res = request({
      body: { first_name: 'Agent', last_name: 'Cree', email, password: FIRST_PASSWORD, phone_number: '0612345678', phone_country: 'FR' },
    });
    check(res, {
      'admin create user 201': (r) => r.status === 201,
      'admin create user answers its id': (r) => r.status === 201 && Number.isInteger(r.json('id')),
    });
    if (res.status === 201) deleteUser(res.json('id'));
  },
  'PATCH /api/v1/admin/users/{userId}/': ({ request }) => {
    const account = registerAccount('patch');
    check(request({ path: { userId: account.id }, body: { phone_number: '0798765432', phone_country: 'FR' } }), {
      'admin patch user 200': (r) => r.status === 200,
    });
    deleteUser(account.id);
  },
  'PATCH /api/v1/admin/users/{userId}/password': ({ request }) => {
    const account = registerAccount('password');
    check(request({ path: { userId: account.id }, body: { new_password: PASSWORD } }), {
      'admin reset password 204': (r) => r.status === 204,
    });
    deleteUser(account.id);
  },
  'DELETE /api/v1/admin/users/{userId}/': ({ request }) => {
    const account = registerAccount('delete');
    check(request({ path: { userId: account.id } }), { 'admin delete user 204': (r) => r.status === 204 });
  },
  // GDPR erasure (MAIR-289) of a throwaway account: nothing to clean up, the row stays anonymized.
  'POST /api/v1/admin/users/{userId}/erase': ({ request }) => {
    const account = registerAccount('erase');
    check(request({ path: { userId: account.id } }), { 'admin erase user 200': (r) => r.status === 200 });
  },
  'POST /api/v1/admin/users/{userId}/roles/': ({ request }) => {
    const account = registerAccount('grant');
    const roleId = createRole('grant');
    check(request({ path: { userId: account.id }, body: { role_id: roleId } }), {
      'grant role 200': (r) => r.status === 200,
    });
    fixture('DELETE', `/api/v1/admin/users/${account.id}/roles/${roleId}`);
    deleteRole(roleId);
    deleteUser(account.id);
  },
  'DELETE /api/v1/admin/users/{userId}/roles/{roleId}': ({ request }) => {
    const account = registerAccount('revoke-role');
    const roleId = createRole('revoke');
    fixture('POST', `/api/v1/admin/users/${account.id}/roles/`, { role_id: roleId });
    check(request({ path: { userId: account.id, roleId } }), { 'revoke role 204': (r) => r.status === 204 });
    deleteRole(roleId);
    deleteUser(account.id);
  },

  // Services of the mairie and the service of an agent (MAIR-923).
  'POST /api/v1/admin/services/': ({ request }) => {
    const res = request({ body: { name: `k6-service-${unique()}` } });
    check(res, { 'create service 201': (r) => r.status === 201 });
    if (res.status === 201) fixture('DELETE', `/api/v1/admin/services/${res.json('id')}`);
  },
  'PATCH /api/v1/admin/services/{serviceId}': ({ request }) => {
    const id = fixture('POST', '/api/v1/admin/services/', { name: `k6-rename-${unique()}` }).json('id');
    check(request({ path: { serviceId: id }, body: { name: `k6-renamed-${unique()}` } }), {
      'rename service 200': (r) => r.status === 200,
    });
    fixture('DELETE', `/api/v1/admin/services/${id}`);
  },
  'DELETE /api/v1/admin/services/{serviceId}': ({ request }) => {
    const id = fixture('POST', '/api/v1/admin/services/', { name: `k6-delete-${unique()}` }).json('id');
    check(request({ path: { serviceId: id } }), { 'delete service 204': (r) => r.status === 204 });
  },
  'PUT /api/v1/admin/users/{userId}/service': ({ request }) => {
    const account = activeAccount('service');
    const id = fixture('POST', '/api/v1/admin/services/', { name: `k6-agent-${unique()}` }).json('id');
    check(request({ path: { userId: account.id }, body: { service_id: id } }), {
      'set user service 204': (r) => r.status === 204,
    });
    fixture('DELETE', `/api/v1/admin/services/${id}`);
    deleteUser(account.id);
  },

  // Administration of roles: create → put → patch → delete.
  'POST /api/v1/admin/roles/': ({ request }) => {
    const name = `k6-create-${unique()}`;
    const res = request({ body: { name, description: 'Agent municipal', can_be_deleted: true } });
    check(res, { 'create role 200': (r) => r.status === 200 });
    if (res.status === 200) {
      const role = fixture('GET', '/api/v1/admin/roles/')
        .json('roles')
        .find((r) => r.name === name);
      if (role) deleteRole(role.id);
    }
  },
  'PUT /api/v1/admin/roles/{id}': ({ request }) => {
    const roleId = createRole('put');
    check(
      request({
        path: { id: roleId },
        body: { name: `k6-put-${unique()}`, description: 'Agent habilité à instruire', can_be_deleted: true },
      }),
      { 'put role 200': (r) => r.status === 200 },
    );
    deleteRole(roleId);
  },
  'PATCH /api/v1/admin/roles/{id}': ({ request }) => {
    const roleId = createRole('patch');
    check(request({ path: { id: roleId }, body: { description: 'Agent habilité à instruire' } }), {
      'patch role 200': (r) => r.status === 200,
    });
    deleteRole(roleId);
  },
  'DELETE /api/v1/admin/roles/{id}': ({ request }) => {
    const roleId = createRole('delete');
    check(request({ path: { id: roleId } }), { 'delete role 204': (r) => r.status === 204 });
  },

  // Accesses of a resource instance (here a group): grant → list → revoke.
  'POST /api/v1/ressources/add_access': ({ request }) => {
    const groupId = createGroup('access-add');
    const res = request({
      body: { user_id: MEMBER_ID, resource_id: groupId, ressource_type: 'groups', access_type: 'Read' },
    });
    check(res, { 'add access 200': (r) => r.status === 200 });
    groupAccesses(groupId).forEach((access) => revokeAccess(access.id));
    deleteGroup(groupId);
  },
  'POST /api/v1/ressources/{id}/access': ({ request }) => {
    const groupId = createGroup('access-list');
    grantGroupAccess(groupId);
    check(request({ path: { id: groupId }, query: { ressource_type: 'groups' } }), {
      'list accesses 200': (r) => r.status === 200,
    });
    groupAccesses(groupId).forEach((access) => revokeAccess(access.id));
    deleteGroup(groupId);
  },
  'POST /api/v1/ressources/remove_access': ({ request }) => {
    const groupId = createGroup('access-remove');
    grantGroupAccess(groupId);
    const accesses = groupAccesses(groupId);
    if (accesses.length === 0) fail(`fixture: no access on group ${groupId}`);
    check(request({ body: { access_id: accesses[0].id } }), { 'remove access 200': (r) => r.status === 200 });
    deleteGroup(groupId);
  },

  // Groups: create → patch → members → delete.
  'POST /api/v1/groups/': ({ request }) => {
    const res = request({ body: { name: `k6 create ${unique()}`, description: 'Instruction des permis' } });
    check(res, { 'create group 200': (r) => r.status === 200 });
    if (res.status === 200) deleteGroup(res.json('id'));
  },
  'PATCH /api/v1/groups/{group_id}/': ({ request }) => {
    const groupId = createGroup('patch');
    check(request({ path: { group_id: groupId }, body: { description: 'Instruction des déclarations' } }), {
      'patch group 200': (r) => r.status === 200,
    });
    deleteGroup(groupId);
  },
  'DELETE /api/v1/groups/{group_id}/': ({ request }) => {
    const groupId = createGroup('delete');
    check(request({ path: { group_id: groupId } }), { 'delete group 204': (r) => r.status === 204 });
  },
  'POST /api/v1/groups/{group_id}/users/': ({ request }) => {
    const groupId = createGroup('add');
    check(request({ path: { group_id: groupId }, body: { user_id: MEMBER_ID } }), {
      'add group member 200': (r) => r.status === 200,
    });
    deleteGroup(groupId);
  },
  'DELETE /api/v1/groups/{group_id}/users/{user_id}/': ({ request }) => {
    const groupId = createGroup('remove');
    addGroupMember(groupId, MEMBER_ID);
    check(request({ path: { group_id: groupId, user_id: MEMBER_ID } }), {
      'remove group member 204': (r) => r.status === 204,
    });
    deleteGroup(groupId);
  },
};

// GDPR exports (MAIR-289): one full dump of an account (profile, sessions, every group, role and
// access), asked for a few times a year, never on a hot path. They run in their own low-rate
// scenario with EXPORT_BUDGET_MS so that 30 VUs hammering them neither measure a load they will
// never see nor slow down the everyday reads sharing the database.
const exportHandlers = {
  // The caller's own data: the seeded Admin, member of the 300 seeded groups, so the export reads a
  // full account.
  'GET /api/v1/user/me/export': ({ request }) =>
    check(request(), {
      'own export 200': (r) => r.status === 200,
      'own export is the caller': (r) => r.status === 200 && Object.keys(r.json()).length > 0,
    }),
  // An agent's data, exported by the Admin.
  'GET /api/v1/admin/users/{userId}/export': ({ request }) =>
    check(request({ path: { userId: MEMBER_ID } }), {
      'admin export 200': (r) => r.status === 200,
      'admin export is not empty': (r) => r.status === 200 && Object.keys(r.json()).length > 0,
    }),
};
const isExport = (method, path) => method === 'get' && /\/export\/?$/.test(path);

// Two-factor policy (MAIR-808): making the second factor mandatory answers every login 202 until it
// is lifted, so these operations run alone, after every other scenario, in their own one-iteration
// scenario. The policy is back to optional when they end.
// MAIR-810: the passkey routes depend on the policy too (passkeys are refused by default), so they
// run in the isolated `policy` scenario, except the plain read of the list.
const isPolicy = (method, path) =>
  path.includes('/admin/two-factor-policy')
  || path.includes('/auth/2fa/')
  || (path.includes('/passkey') && !READ_METHODS.includes(method));
const OPTIONAL_POLICY = { required: false, totp_allowed: true, passkey_allowed: false, backup_codes_allowed: true };

/** The enrolment token of a login that the mandatory policy answers `2fa_setup_required`. */
function setupToken(account) {
  fixture('PUT', '/api/v1/admin/two-factor-policy', { ...OPTIONAL_POLICY, required: true });
  try {
    return fixture('POST', '/api/v1/auth/login', { email: account.email, password: PASSWORD, device_info: DEVICE }, {
      expected: [202],
    }).json('token');
  } finally {
    fixture('PUT', '/api/v1/admin/two-factor-policy', OPTIONAL_POLICY);
  }
}

/** Runs `fn` with passkeys allowed by the policy, then puts the optional policy back. */
function withPasskeysAllowed(fn) {
  fixture('PUT', '/api/v1/admin/two-factor-policy', { ...OPTIONAL_POLICY, passkey_allowed: true });
  try {
    return fn();
  } finally {
    fixture('PUT', '/api/v1/admin/two-factor-policy', OPTIONAL_POLICY);
  }
}

/**
 * Runs `fn(token)` with the enrolment token of a login under a mandatory policy that accepts passkeys
 * (mandatory enrolment by passkey), then puts the optional policy back.
 */
function withPasskeyEnrolment(account, fn) {
  fixture('PUT', '/api/v1/admin/two-factor-policy', { ...OPTIONAL_POLICY, required: true, passkey_allowed: true });
  try {
    const token = fixture('POST', '/api/v1/auth/login', { email: account.email, password: PASSWORD, device_info: DEVICE }, {
      expected: [202],
    }).json('token');
    return fn(token);
  } finally {
    fixture('PUT', '/api/v1/admin/two-factor-policy', OPTIONAL_POLICY);
  }
}

// What a browser would send; nothing here is a real authenticator answer, so the routes refuse it.
const FORGED_SIGN_IN = {
  id: 'AAAA',
  rawId: 'AAAA',
  type: 'public-key',
  response: { authenticatorData: 'AAAA', clientDataJSON: 'AAAA', signature: 'AAAA', userHandle: null },
  extensions: {},
};
const FORGED_REGISTRATION = {
  id: 'AAAA',
  rawId: 'AAAA',
  type: 'public-key',
  response: { attestationObject: 'AAAA', clientDataJSON: 'AAAA' },
  extensions: {},
};

const policyHandlers = {
  'POST /api/v1/auth/passkey/options': ({ request }) =>
    withPasskeysAllowed(() =>
      check(request(), {
        'passkey sign-in options 200': (r) => r.status === 200 && !!r.json('id') && !!r.json('options.publicKey.challenge'),
      })),
  'POST /api/v1/auth/passkey': ({ request }) =>
    withPasskeysAllowed(() => {
      const ceremony = fixture('POST', '/api/v1/auth/passkey/options', {}).json('id');
      return check(
        request({
          body: { id: ceremony, credential: FORGED_SIGN_IN, device_info: DEVICE },
          params: { responseCallback: http.expectedStatuses(401) },
        }),
        { 'forged passkey 401': (r) => r.status === 401 && !r.headers.Authorization },
      );
    }),
  // Mandatory enrolment by passkey: the challenge, then a forged answer the route refuses (400).
  'POST /api/v1/auth/passkey/setup/options': ({ request }) => {
    const account = activeAccount('passkey-setup-options');
    withPasskeyEnrolment(account, (token) =>
      check(request({ body: { token } }), {
        'passkey enrolment options 200': (r) => r.status === 200 && !!r.json('options.publicKey.challenge'),
      }));
    deleteUser(account.id);
  },
  'POST /api/v1/auth/passkey/setup': ({ request }) => {
    const account = activeAccount('passkey-setup');
    withPasskeyEnrolment(account, (token) => {
      fixture('POST', '/api/v1/auth/passkey/setup/options', { token });
      check(
        request({
          body: { token, label: 'k6', credential: FORGED_REGISTRATION },
          params: { responseCallback: http.expectedStatuses(400) },
        }),
        { 'forged enrolment 400': (r) => r.status === 400 && !r.headers.Authorization },
      );
    });
    deleteUser(account.id);
  },
  'POST /api/v1/user/me/passkeys/options/': ({ request }) =>
    withPasskeysAllowed(() =>
      check(request(), {
        'passkey registration options 200': (r) => r.status === 200 && !!r.json('options.publicKey.challenge'),
      })),
  'POST /api/v1/user/me/passkeys/': ({ request }) =>
    withPasskeysAllowed(() => {
      fixture('POST', '/api/v1/user/me/passkeys/options/', {});
      return check(
        request({
          body: { label: 'k6', credential: FORGED_REGISTRATION },
          params: { responseCallback: http.expectedStatuses(400) },
        }),
        { 'forged registration 400': (r) => r.status === 400 },
      );
    }),
  'DELETE /api/v1/user/me/passkeys/{id}/': ({ request }) =>
    check(
      request({ path: { id: 999999999 }, params: { responseCallback: http.expectedStatuses(404) } }),
      { 'unknown passkey 404': (r) => r.status === 404 },
    ),
  'PATCH /api/v1/user/me/passkeys/{id}/': ({ request }) =>
    check(
      request({ path: { id: 999999999 }, body: { label: 'k6' }, params: { responseCallback: http.expectedStatuses(404) } }),
      { 'rename unknown passkey 404': (r) => r.status === 404 },
    ),
  'GET /api/v1/admin/two-factor-policy': ({ request }) =>
    check(request(), {
      'policy 200': (r) => r.status === 200 && r.json('required') === false && r.json('totp_allowed') === true,
    }),
  'PUT /api/v1/admin/two-factor-policy': ({ request }) =>
    check(request({ body: OPTIONAL_POLICY }), {
      'put policy 200': (r) => r.status === 200 && r.json('required') === false && !!r.json('updated_at'),
    }),
  'POST /api/v1/auth/2fa/setup': ({ request }) => {
    const account = activeAccount('2fa-setup');
    check(request({ body: { token: setupToken(account) } }), {
      'mandatory setup 200': (r) => r.status === 200 && !!r.json('secret') && !!r.json('otpauth_uri'),
    });
    deleteUser(account.id);
  },
  'POST /api/v1/auth/2fa/confirm': ({ request }) => {
    const account = activeAccount('2fa-confirm');
    const token = setupToken(account);
    const secret = fixture('POST', '/api/v1/auth/2fa/setup', { token }).json('secret');
    const res = request({ body: { token, code: totp(secret, currentStep()) } });
    check(res, {
      'mandatory confirm 200': (r) =>
        r.status === 200 && !!r.headers.Authorization && !!r.json('refresh_token') && r.json('backup_codes').length === 10,
    });
    deleteUser(account.id);
  },
};

/**
 * Coverage sets of their own: operations kept out of the reads and writes of /load-test.js, which
 * runs each set in the scenario of the same name below.
 */
export const coverageSets = [
  { name: 'exports', handlers: exportHandlers, matches: isExport, budgetMs: EXPORT_BUDGET_MS },
  { name: 'policy', handlers: policyHandlers, matches: isPolicy, budgetMs: WRITE_BUDGET_MS },
];

/** The scenarios of the module and their budgets, merged into the options of /load-test.js. */
export const scenarios = {
  exports: {
    executor: 'constant-arrival-rate',
    exec: 'exportsScenario',
    rate: EXPORT_RATE_PER_MINUTE,
    timeUnit: '1m',
    duration: '3m',
    preAllocatedVUs: 2,
    maxVUs: 4,
  },
  // Alone, once everything else is over (the policy makes every sign-in answer 202).
  policy: {
    executor: 'shared-iterations',
    exec: 'policyScenario',
    vus: 1,
    iterations: 1,
    startTime: '3m30s',
    maxDuration: '1m',
  },
  login_rush: {
    executor: 'ramping-arrival-rate',
    exec: 'loginRushScenario',
    startRate: 0,
    timeUnit: '1s',
    preAllocatedVUs: 50,
    maxVUs: 200,
    stages: [
      { duration: '30s', target: LOGIN_RUSH_RATE }, // Agents arrive
      { duration: '1m', target: LOGIN_RUSH_RATE }, // Peak
      { duration: '20s', target: 0 },
    ],
    startTime: '1m', // Once the reads reach their peak
  },
};

export const thresholds = {
  'http_req_duration{op:login_rush}': [`p(95)<${LOGIN_RUSH_BUDGET_MS}`],
};

/** Read fixtures: a group with user 2 as member. Login rush: active accounts. */
export function setup() {
  const groupId = createGroup('read');
  addGroupMember(groupId, MEMBER_ID);
  const rushAccounts = [];
  for (let i = 0; i < LOGIN_RUSH_ACCOUNTS; i += 1) {
    rushAccounts.push(activeAccount('rush'));
  }
  return { groupId, rushAccounts };
}

export function teardown(data) {
  deleteGroup(data.groupId);
  for (const account of data.rushAccounts) {
    deleteUser(account.id);
  }
}

/** One password login of a rush account, outside the coverage count (tagged `login_rush`). */
export function loginRushScenario(data) {
  const account = data.rushAccounts[exec.scenario.iterationInTest % data.rushAccounts.length];
  const res = http.post(
    `${BASE_URL}/api/v1/auth/login`,
    JSON.stringify({ email: account.email, password: PASSWORD, device_info: DEVICE }),
    { headers: { 'Content-Type': 'application/json' }, tags: { op: 'login_rush' } },
  );
  check(res, { 'rush login 200': (r) => r.status === 200 && !!r.headers.Authorization });
}
