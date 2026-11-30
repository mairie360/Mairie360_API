// k6 load test, run by ./performance_test.sh (docker-compose-performance.yml).
//
// Built on the shared OpenAPI coverage module (mairie360/CICD `tests/k6/coverage.js`, MAIR-194):
// every operation of the spec served by the API needs exactly one handler ("METHOD /path", path
// as in openapi.json), k6 aborts at init otherwise. When you add an endpoint, add its handler to
// `readHandlers` (GET) or `writeHandlers` (any other method) and send its request through
// `request()` (raw `http.*` calls are not counted).
//
// High load on a volume seed (MAIR-474): the performance stack also runs init-perf.sql (5 000
// projects, 50 000 tasks, 2 100 accounts in 100 teams, a hot project 12 with 2 000 tasks (200 active, 1 800 archived) and a
// task 87 with 1 000 comments and 1 000 history entries). Three scenarios:
// - `reads`: the GET operations, ramping up to the read VUs of the profile (PROFILES). Each call picks a caller (the Admin, a
//   seeded Responsable or a seeded agent, EdDSA tokens signed by performance_test.sh, MAIR-680) and a
//   random page, so the visibility predicate and deep pages are measured, not only page 1 as Admin;
// - `writes`: every other operation with the write VUs of the profile. Each handler is self-contained: it creates what it
//   needs through `fixture()`, sends its request, then deletes what it created, so the handlers
//   do not depend on their order and the database ends as it started. The task writes share one
//   sandbox project, so they also queue on its `FOR UPDATE` lock (access.rs::begin_write);
// - `list_rush`: `GET /projects/` as non-admins at the fixed arrival rate of the profile, failing if k6 has to drop
//   iterations (the API no longer keeps up).
import http from 'k6/http';
import { check, fail, sleep } from 'k6';
import { createCoverage, loadSpec } from '/coverage.js';

const BASE_URL = (__ENV.BASE_URL || 'http://localhost:3000').replace(/\/+$/, '');

// EdDSA JWT of the Admin (sub=1, seeded by liquibase), signed by performance_test.sh with the run's
// key like Core signs it (test_secrets.sh, MAIR-680), the same one ZAP injects. The Admin passes
// every access check of the API; public routes ignore the header.
const TOKEN = __ENV.JWT;
if (!TOKEN) throw new Error('JWT is not set: run ./performance_test.sh, which signs it');
const AUTH = { Authorization: `Bearer ${TOKEN}` };

// EdDSA tokens of the seeded non-admin callers ({ "<user id>": "<jwt>" }), signed by
// performance_test.sh: k6 cannot sign Ed25519 itself.
const CALLER_TOKENS = JSON.parse(open(__ENV.JWT_TOKENS_FILE || '/tokens.json'));

// Plain `User` accounts seeded by init-test.sql.
const MEMBER_ID = 2;
const OTHER_MEMBER_ID = 3;

// p(95) latency budget of each family of operations, in ms (reference machine).
const READ_BUDGET_MS = 200;
const WRITE_BUDGET_MS = 500;

const READ_METHODS = ['get', 'head', 'options'];

// Rows of init-perf.sql.
const SEEDED_PROJECTS = 5000;
const AGENTS = { first: 100001, count: 2000 };
const MANAGERS = { first: 103001, count: 100 };
// Responsables whose team (agents 100001..100300) belongs to the hot project 12.
const HOT_MANAGERS = 15;
const HOT_PROJECT_ID = 12;
const HOT_TASK_ID = 87;
// Hot project 12 (init-perf.sql): 200 active tasks, 1 800 completed hence archived (MAIR-502).
const HOT_TASKS = 200;
const HOT_ARCHIVED_TASKS = 1800;
const HOT_MEMBERS = 300;
const HOT_FEED = 1000;
const PAGE = 100;
// Task statuses (MAIR-566): every seeded project gets a copy of the default template `Simple`
// (seeded by the Database, one status per category), so the hot project has three statuses
// holding its 2 000 tasks.
const CATEGORIES = ['Todo', 'InProgress', 'Completed'];
// Dashboard window of `GET /tasks/` (MAIR-524): init-perf.sql spreads the due dates of an agent's
// tasks from 10 days ago to 50 days ahead, so a 30-day window always holds some.
const DUE_WINDOW_DAYS = 30;

// Load profile (MAIR-474), K6_PROFILE:
// - `ci` (default): what the CI runner holds with the same strict thresholds. The runner
//   (ubuntu-latest, 4 vCPU) hosts the API, Postgres, Redis and k6 together;
// - `stress`: the high load, run by hand (`K6_PROFILE=stress ./performance_test.sh`) to find
//   the breaking point on a larger machine, not on every push.
const PROFILES = {
  ci: { readVus: 30, writeVus: 4, rushRate: 30 },
  stress: { readVus: 100, writeVus: 10, rushRate: 100 },
};
const PROFILE = PROFILES[__ENV.K6_PROFILE || 'ci'];
if (!PROFILE) throw new Error(`Unknown K6_PROFILE ${__ENV.K6_PROFILE}: ${Object.keys(PROFILES).join(', ')}`);

// Fixed-rate `GET /projects/` as non-admins.
const LIST_RUSH_RATE = PROFILE.rushRate; // requests per second
const LIST_RUSH_BUDGET_MS = 200;

function randomInt(max) {
  return Math.floor(Math.random() * max);
}

/** Random page offset of a list of `size` rows. */
function randomOffset(size) {
  return randomInt(Math.max(1, Math.ceil(size / PAGE))) * PAGE;
}

/** `Authorization` header of user `sub`, from the tokens signed by performance_test.sh. */
function bearer(sub) {
  const token = CALLER_TOKENS[String(sub)];
  if (!token) throw new Error(`No token for user ${sub}: sign it in performance_test.sh`);
  return { Authorization: `Bearer ${token}` };
}

const randomAgent = () => AGENTS.first + randomInt(AGENTS.count);
const randomManager = () => MANAGERS.first + randomInt(MANAGERS.count);
const randomHotManager = () => MANAGERS.first + randomInt(HOT_MANAGERS);

/** The served spec restricted to the operations whose method passes `keep`. */
function specSubset(spec, keep) {
  const paths = {};
  for (const path of Object.keys(spec.paths)) {
    const kept = {};
    for (const method of Object.keys(spec.paths[path])) {
      if (keep(method)) kept[method] = spec.paths[path][method];
    }
    if (Object.keys(kept).length > 0) paths[path] = kept;
  }
  return Object.assign({}, spec, { paths });
}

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

// Group 4 of init-test.sql, the Admin alone: every project needs a group.
const GROUP_ID = 4;

function createProject(name) {
  return fixture('POST', '/api/v1/projects/', { name, description: 'k6 fixture', group_id: GROUP_ID }).json('project_id');
}

function deleteProject(projectId) {
  fixture('DELETE', `/api/v1/projects/${projectId}/`);
}

function createTask(projectId, name) {
  return fixture('POST', `/api/v1/projects/${projectId}/tasks/`, {
    name,
    description: 'k6 fixture',
    assigned_to: MEMBER_ID,
    priority: 'Medium',
    status: 'Todo',
    fields: [],
  }).json('task_id');
}

function deleteTask(projectId, taskId) {
  fixture('DELETE', `/api/v1/projects/${projectId}/tasks/${taskId}/`);
}

/** A name no other VU or iteration uses: template and status names are unique (409 otherwise). */
function uniqueName(prefix) {
  return `${prefix} ${__VU}-${__ITER}-${Date.now()}`;
}

/** The three statuses of a template, one per category (MAIR-566). */
function templateStatuses(prefix) {
  return CATEGORIES.map((category, index) => ({ name: `${prefix} ${index}`, category }));
}

function createTemplate(name) {
  return fixture('POST', '/api/v1/project-templates/', {
    name,
    description: 'k6 fixture',
    statuses: templateStatuses('k6'),
  }).json('template_id');
}

function deleteTemplate(templateId) {
  fixture('DELETE', `/api/v1/project-templates/${templateId}/`);
}

function createStatus(projectId, name) {
  return fixture('POST', `/api/v1/projects/${projectId}/statuses/`, { name, category: 'InProgress' }).json('status_id');
}

function createMilestone(projectId, title) {
  return fixture('POST', `/api/v1/projects/${projectId}/milestones/`, { title, due_date: '2026-12-15' }).json('id');
}

function addMember(projectId, userId) {
  fixture('POST', `/api/v1/projects/${projectId}/users/`, { user_id: userId });
}

const spec = loadSpec();

const readHandlers = {
  'GET /health': ({ request }) => check(request(), { 'health 200': (r) => r.status === 200 }),
  'GET /ready': ({ request }) => check(request(), { 'ready 200': (r) => r.status === 200 }),
  // A third of the calls each as the Admin (any page of the 5 000 projects, or the projects page of the
  // BFF: high priority, active, a search), a Responsable (their team's projects) and an agent (their own).
  // Every answer carries the task aggregates and a summary over every matching project (MAIR-474).
  // Global search of the shared header: the projects and tasks of a seeded title.
  'GET /api/v1/projects/search': ({ request }) =>
    check(request({ query: { q: `perf project ${randomInt(50)}`, limit: 8 } }), {
      'search 200': (r) => r.status === 200,
      'search answers a list': (r) => r.status === 200 && Array.isArray(r.json('items')),
    }),
  'GET /api/v1/projects/': ({ request }) => {
    const caller = randomInt(3);
    const filtered = caller === 0 && randomInt(2) === 0;
    const res =
      caller === 0
        ? request({
          query: filtered
            ? { limit: 10, priority: 'High', status: 'Active', search: `perf project ${randomInt(50)}` }
            : { limit: PAGE, offset: randomOffset(SEEDED_PROJECTS) },
        })
        : request({ headers: bearer(caller === 1 ? randomManager() : randomAgent()) });
    const sum = (counts) => Object.values(counts || {}).reduce((total, n) => total + n, 0);
    check(res, {
      'list projects 200': (r) => r.status === 200,
      // The Admin sees the whole seed (one seeded project in three is high), a seeded agent or
      // Responsable at least their own projects.
      'list projects reads the seed': (r) =>
        r.status === 200 && r.json('total') >= (caller === 0 && !filtered ? SEEDED_PROJECTS : 1) && r.json('projects').length > 0,
      'list projects summarizes every match': (r) =>
        r.status === 200 && sum(r.json('summary.by_status')) === r.json('total')
        && sum(r.json('summary.by_priority')) === r.json('total')
        && r.json('projects').every((project) => project.tasks_total >= project.tasks_completed),
    });
  },
  // The k6 fixture as Admin, or the hot project as a Responsable who sees it through their team.
  'GET /api/v1/projects/{project_id}/': ({ request, data }) => {
    const res =
      randomInt(2) === 0
        ? request({ path: { project_id: data.projectId } })
        : request({ path: { project_id: HOT_PROJECT_ID }, headers: bearer(randomHotManager()) });
    check(res, {
      'get project 200': (r) => r.status === 200,
      'get project reads its tasks and members': (r) => r.status === 200 && r.json('tasks_total') >= 1,
    });
  },
  'GET /api/v1/projects/{project_id}/archived-tasks/': ({ request }) =>
    check(
      request({
        path: { project_id: HOT_PROJECT_ID },
        query: { limit: PAGE, offset: randomOffset(HOT_ARCHIVED_TASKS) },
        headers: bearer(randomHotManager()),
      }),
      {
        'list archived tasks 200': (r) => r.status === 200,
        'list archived tasks reads the hot project': (r) =>
          r.status === 200 && r.json('total') >= HOT_ARCHIVED_TASKS && r.json('tasks').length > 0
          && r.json('tasks').every((task) => task.archived_at),
      },
    ),
  'GET /api/v1/projects/{project_id}/tasks/': ({ request }) =>
    check(
      request({
        path: { project_id: HOT_PROJECT_ID },
        query: { limit: PAGE, offset: randomOffset(HOT_TASKS) },
        headers: bearer(randomHotManager()),
      }),
      {
        'list tasks 200': (r) => r.status === 200,
        'list tasks reads the hot project': (r) =>
          r.status === 200 && r.json('total') >= HOT_TASKS && r.json('tasks').length > 0,
      },
    ),
  // One task of the hot project, as a Responsable who sees it through their team (MAIR-474).
  'GET /api/v1/projects/{project_id}/tasks/{task_id}/': ({ request }) =>
    check(request({ path: { project_id: HOT_PROJECT_ID, task_id: HOT_TASK_ID }, headers: bearer(randomHotManager()) }), {
      'get task 200': (r) => r.status === 200,
      'get task reads the hot task': (r) => r.status === 200 && r.json('id') === HOT_TASK_ID,
    }),
  'GET /api/v1/projects/{project_id}/tasks/{task_id}/collaboration': ({ request }) =>
    check(
      request({
        path: { project_id: HOT_PROJECT_ID, task_id: HOT_TASK_ID },
        query: { limit: PAGE, offset: randomOffset(HOT_FEED) },
        headers: bearer(randomHotManager()),
      }),
      {
        'task collaboration 200': (r) => r.status === 200,
        'task collaboration reads the hot feeds': (r) =>
          r.status === 200 && r.json('comments_total') >= HOT_FEED && r.json('history_total') >= HOT_FEED,
      },
    ),
  // The dashboard's pending tasks of an agent across every project, in one call (MAIR-524): half as
  // the agent themself, half as the Admin, both with `assigned_to` + `due_before`, the read of
  // `idx_tasks_assignee_due`.
  'GET /api/v1/tasks/': ({ request }) => {
    const agent = randomAgent();
    const dueBefore = new Date(Date.now() + DUE_WINDOW_DAYS * 24 * 3600 * 1000).toISOString();
    const query = { assigned_to: agent, due_before: dueBefore, limit: 20 };
    const res = randomInt(2) === 0 ? request({ query, headers: bearer(agent) }) : request({ query });
    check(res, {
      'list my tasks 200': (r) => r.status === 200,
      'list my tasks reads the seed': (r) => r.status === 200 && r.json('total') >= 1 && r.json('tasks').length > 0,
      'list my tasks keeps the filters': (r) =>
        r.status === 200 && r.json('tasks').every((task) =>
          task.assigned_to === agent && task.archived_at === null && task.due_date !== null
          && Date.parse(task.due_date) <= Date.parse(dueBefore) && task.project_name),
    });
  },
  // Groups a project can be linked to: every group for the Admin, their own for a Responsable or an agent.
  'GET /api/v1/project-groups/': ({ request }) => {
    const caller = randomInt(3);
    const res = caller === 0 ? request() : request({ headers: bearer(caller === 1 ? randomManager() : randomAgent()) });
    check(res, {
      'list project groups 200': (r) => r.status === 200 && Array.isArray(r.json('groups')),
      'list project groups gives the Admin every group': (r) => caller !== 0 || r.json('groups').length > 0,
    });
  },
  // Projects without a group, for the Admin and Maire only: a Responsable gets 403, which must not count as a
  // failed request. The seeded projects have no group, so the Admin's list is never empty.
  'GET /api/v1/project-groups/projects-without-group/': ({ request }) => {
    const admin = randomInt(2) === 0;
    const res = admin
      ? request()
      : request({ headers: bearer(randomManager()), params: { responseCallback: http.expectedStatuses(403) } });
    check(res, {
      'projects without group 200 for the Admin': (r) => !admin || (r.status === 200 && r.json('projects').length > 0),
      'projects without group 403 for a Responsable': (r) => admin || r.status === 403,
    });
  },
  // Project templates (MAIR-566), read by anyone signed in: the Admin, a Responsable or an agent.
  'GET /api/v1/project-templates/': ({ request }) => {
    const caller = randomInt(3);
    const res = caller === 0 ? request() : request({ headers: bearer(caller === 1 ? randomManager() : randomAgent()) });
    check(res, {
      'list templates 200': (r) => r.status === 200,
      'list templates reads the default one first': (r) =>
        r.status === 200 && r.json('templates').length > 0 && r.json('templates.0.is_default') === true
        && CATEGORIES.every((category) => r.json('templates.0.statuses').some((status) => status.category === category)),
    });
  },
  'GET /api/v1/project-templates/{template_id}/': ({ request, data }) => {
    const caller = randomInt(3);
    const call = { path: { template_id: data.defaultTemplateId } };
    const res = caller === 0 ? request(call) : request(Object.assign(call, { headers: bearer(caller === 1 ? randomManager() : randomAgent()) }));
    check(res, {
      'get template 200': (r) => r.status === 200,
      'get template reads the default one': (r) =>
        r.status === 200 && r.json('id') === data.defaultTemplateId && r.json('is_default') === true
        && r.json('statuses').length >= CATEGORIES.length,
    });
  },
  // The statuses of the hot project (copied from `Simple` by the Database), as a Responsable who
  // sees it through their team: every one of its tasks, archived included, is in one of them.
  'GET /api/v1/projects/{project_id}/statuses/': ({ request }) =>
    check(request({ path: { project_id: HOT_PROJECT_ID }, headers: bearer(randomHotManager()) }), {
      'list statuses 200': (r) => r.status === 200,
      'list statuses reads the hot project': (r) =>
        r.status === 200
        && CATEGORIES.every((category) => r.json('statuses').some((status) => status.category === category))
        && r.json('statuses').reduce((total, status) => total + status.task_count, 0) >= HOT_TASKS + HOT_ARCHIVED_TASKS,
    }),
  // Activity of the read fixture (MAIR-1089), as the Admin: its comment and its task's history.
  'GET /api/v1/projects/{project_id}/activity/': ({ request, data }) =>
    check(request({ path: { project_id: data.projectId } }), {
      'project activity 200': (r) => r.status === 200,
      'project activity reads the fixture': (r) =>
        r.status === 200 && r.json('total') >= 2
        && r.json('items').some((item) => item.kind === 'comment')
        && r.json('items').some((item) => item.kind === 'task_created'),
    }),
  // Milestones of the read fixture (MAIR-1086), as the Admin.
  'GET /api/v1/projects/{project_id}/milestones/': ({ request, data }) =>
    check(request({ path: { project_id: data.projectId } }), {
      'list milestones 200': (r) => r.status === 200,
      'list milestones reads the fixture': (r) =>
        r.status === 200 && r.json('total') >= 1 && r.json('milestones.0.title') === 'k6 read milestone',
    }),
  'GET /api/v1/projects/{project_id}/users/': ({ request }) =>
    check(
      request({
        path: { project_id: HOT_PROJECT_ID },
        query: { limit: PAGE, offset: randomOffset(HOT_MEMBERS) },
        headers: bearer(randomHotManager()),
      }),
      {
        'list members 200': (r) => r.status === 200,
        'list members reads the hot project': (r) => r.status === 200 && r.json('total') >= HOT_MEMBERS,
      },
    ),
};

const writeHandlers = {

  // Projects: create → patch → close → delete.
  'POST /api/v1/projects/': ({ request }) => {
    const res = request({ body: { name: 'k6 create project', description: 'Load test', group_id: GROUP_ID } });
    check(res, { 'create project 200': (r) => r.status === 200 });
    if (res.status === 200) deleteProject(res.json('project_id'));
  },
  'PATCH /api/v1/projects/{project_id}/': ({ request }) => {
    const projectId = createProject('k6 patch project');
    check(request({ path: { project_id: projectId }, body: { name: 'k6 patched', status: 'Suspended', budget_voted: 1250000, budget_committed: 480000 } }), {
      'patch project 204': (r) => r.status === 204,
    });
    deleteProject(projectId);
  },
  'PATCH /api/v1/projects/{project_id}/close': ({ request }) => {
    const projectId = createProject('k6 close project');
    check(request({ path: { project_id: projectId } }), {
      'close project 200': (r) => r.status === 200,
    });
    deleteProject(projectId);
  },
  'DELETE /api/v1/projects/{project_id}/': ({ request }) => {
    const projectId = createProject('k6 delete project');
    check(request({ path: { project_id: projectId } }), {
      'delete project 204': (r) => r.status === 204,
    });
  },

  // Tasks of the write sandbox project: create → patch → comment → delete.
  'POST /api/v1/projects/{project_id}/tasks/': ({ request, data }) => {
    const res = request({
      path: { project_id: data.writeProjectId },
      body: { name: 'k6 create task', description: 'Load test', assigned_to: MEMBER_ID, fields: [], start_date: '2026-10-01', due_date: '2026-10-15' },
    });
    check(res, { 'create task 200': (r) => r.status === 200 });
    if (res.status === 200) deleteTask(data.writeProjectId, res.json('task_id'));
  },
  'PATCH /api/v1/projects/{project_id}/tasks/{task_id}/': ({ request, data }) => {
    const taskId = createTask(data.writeProjectId, 'k6 patch task');
    check(
      request({
        path: { project_id: data.writeProjectId, task_id: taskId },
        body: { status: 'InProgress', priority: 'High' },
      }),
      { 'patch task 204': (r) => r.status === 204 },
    );
    deleteTask(data.writeProjectId, taskId);
  },
  'POST /api/v1/projects/{project_id}/tasks/{task_id}/comments': ({ request, data }) => {
    const taskId = createTask(data.writeProjectId, 'k6 comment task');
    check(
      request({
        path: { project_id: data.writeProjectId, task_id: taskId },
        body: { message: 'Réunion publique calée au 3 octobre.' },
      }),
      { 'comment task 201': (r) => r.status === 201 },
    );
    deleteTask(data.writeProjectId, taskId);
  },
  'DELETE /api/v1/projects/{project_id}/tasks/{task_id}/': ({ request, data }) => {
    const taskId = createTask(data.writeProjectId, 'k6 delete task');
    check(request({ path: { project_id: data.writeProjectId, task_id: taskId } }), {
      'delete task 204': (r) => r.status === 204,
    });
  },

  // Project templates (MAIR-566), as the Admin: create → patch → delete, each on a template of its
  // own with a unique name (two templates cannot share one).
  'POST /api/v1/project-templates/': ({ request }) => {
    const res = request({
      body: { name: uniqueName('k6 create template'), description: 'Load test', statuses: templateStatuses('k6') },
    });
    check(res, { 'create template 200': (r) => r.status === 200 });
    if (res.status === 200) deleteTemplate(res.json('template_id'));
  },
  'PATCH /api/v1/project-templates/{template_id}/': ({ request }) => {
    const templateId = createTemplate(uniqueName('k6 patch template'));
    check(
      request({
        path: { template_id: templateId },
        body: { name: uniqueName('k6 patched template'), statuses: templateStatuses('k6 patched') },
      }),
      { 'patch template 204': (r) => r.status === 204 },
    );
    deleteTemplate(templateId);
  },
  'DELETE /api/v1/project-templates/{template_id}/': ({ request }) => {
    const templateId = createTemplate(uniqueName('k6 delete template'));
    check(request({ path: { template_id: templateId } }), {
      'delete template 204': (r) => r.status === 204,
    });
  },

  // Task statuses (MAIR-566), on a project of their own (it starts with the three statuses of
  // `Simple`): add → patch → delete a fourth one, which holds no task and is not the last of its
  // category, so it can go without `move_to`.
  'POST /api/v1/projects/{project_id}/statuses/': ({ request }) => {
    const projectId = createProject('k6 add status');
    check(
      request({ path: { project_id: projectId }, body: { name: 'À valider', category: 'InProgress', color: '#D97706', position: 2 } }),
      { 'add status 200': (r) => r.status === 200 },
    );
    deleteProject(projectId);
  },
  'PATCH /api/v1/projects/{project_id}/statuses/{status_id}/': ({ request }) => {
    const projectId = createProject('k6 patch status');
    const statusId = createStatus(projectId, 'À valider');
    check(
      request({ path: { project_id: projectId, status_id: statusId }, body: { name: 'En validation', color: '#7C3AED', position: 0 } }),
      { 'patch status 204': (r) => r.status === 204 },
    );
    deleteProject(projectId);
  },
  'DELETE /api/v1/projects/{project_id}/statuses/{status_id}/': ({ request }) => {
    const projectId = createProject('k6 delete status');
    const statusId = createStatus(projectId, 'À valider');
    check(request({ path: { project_id: projectId, status_id: statusId } }), {
      'delete status 204': (r) => r.status === 204,
    });
    deleteProject(projectId);
  },

  // Milestones (MAIR-1086) of the write sandbox: add → patch → delete, each on a milestone of its own.
  'POST /api/v1/projects/{project_id}/milestones/': ({ request, data }) => {
    const res = request({
      path: { project_id: data.writeProjectId },
      body: { title: 'k6 create milestone', due_date: '2026-12-15', reached: false },
    });
    check(res, { 'create milestone 201': (r) => r.status === 201 });
    if (res.status === 201) fixture('DELETE', `/api/v1/projects/${data.writeProjectId}/milestones/${res.json('id')}/`);
  },
  'PATCH /api/v1/projects/{project_id}/milestones/{milestone_id}/': ({ request, data }) => {
    const milestoneId = createMilestone(data.writeProjectId, 'k6 patch milestone');
    check(request({ path: { project_id: data.writeProjectId, milestone_id: milestoneId }, body: { reached: true } }), {
      'patch milestone 200': (r) => r.status === 200 && r.json('reached') === true,
    });
    fixture('DELETE', `/api/v1/projects/${data.writeProjectId}/milestones/${milestoneId}/`);
  },
  'DELETE /api/v1/projects/{project_id}/milestones/{milestone_id}/': ({ request, data }) => {
    const milestoneId = createMilestone(data.writeProjectId, 'k6 delete milestone');
    check(request({ path: { project_id: data.writeProjectId, milestone_id: milestoneId } }), {
      'delete milestone 204': (r) => r.status === 204,
    });
  },

  // Project comments and bulk deletion (MAIR-1089).
  'POST /api/v1/projects/{project_id}/comments/': ({ request, data }) =>
    check(request({ path: { project_id: data.writeProjectId }, body: { message: 'k6 project comment' } }), {
      'comment project 201': (r) => r.status === 201 && r.json('kind') === 'comment',
    }),
  'POST /api/v1/projects/bulk-delete/': ({ request }) => {
    const ids = [createProject('k6 bulk delete A'), createProject('k6 bulk delete B')];
    check(request({ body: { ids } }), {
      'bulk delete 200': (r) => r.status === 200,
      'bulk delete deletes each project': (r) => {
        if (r.status !== 200) return false;
        const results = r.json('results');
        const returned = results.map((result) => String(result.id)).sort();
        const requested = ids.map(String).sort();
        return (
          returned.length === requested.length &&
          returned.every((id, index) => id === requested[index]) &&
          results.every((result) => result.status === 'deleted')
        );
      },
    });
  },

  // Members, on a project of their own: two VUs adding the same user to a shared project would
  // answer 409.
  'POST /api/v1/projects/{project_id}/users/': ({ request }) => {
    const projectId = createProject('k6 add member');
    check(request({ path: { project_id: projectId }, body: { user_id: OTHER_MEMBER_ID, role: 'contributor' } }), {
      'add member 200': (r) => r.status === 200,
    });
    deleteProject(projectId);
  },
  // Role of a member (MAIR-1088), on a project of its own.
  'PATCH /api/v1/projects/{project_id}/users/{user_id}/': ({ request }) => {
    const projectId = createProject('k6 member role');
    addMember(projectId, OTHER_MEMBER_ID);
    check(request({ path: { project_id: projectId, user_id: OTHER_MEMBER_ID }, body: { role: 'reader' } }), {
      'change member role 204': (r) => r.status === 204,
    });
    deleteProject(projectId);
  },
  'DELETE /api/v1/projects/{project_id}/users/{user_id}/': ({ request }) => {
    const projectId = createProject('k6 remove member');
    addMember(projectId, OTHER_MEMBER_ID);
    check(request({ path: { project_id: projectId, user_id: OTHER_MEMBER_ID } }), {
      'remove member 204': (r) => r.status === 204,
    });
    deleteProject(projectId);
  },
};

const reads = createCoverage(readHandlers, {
  spec: specSubset(spec, (method) => READ_METHODS.includes(method)),
});
const writes = createCoverage(writeHandlers, {
  spec: specSubset(spec, (method) => !READ_METHODS.includes(method)),
});

/** One `p(95)` threshold per operation (`op` tag) of `coverage`. */
function latencyThresholds(coverage, budgetMs) {
  const thresholds = {};
  for (const operation of coverage.operations) {
    thresholds[`http_req_duration{op:${operation.op}}`] = [`p(95)<${budgetMs}`];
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
    list_rush: {
      executor: 'constant-arrival-rate',
      exec: 'listRushScenario',
      startTime: '1m', // once the reads are at full load
      rate: LIST_RUSH_RATE,
      timeUnit: '1s',
      duration: '1m',
      preAllocatedVUs: 50,
      maxVUs: 200,
    },
  },
  thresholds: {
    ...reads.thresholds, // every operation exercised, no handler error (shared counters)
    ...latencyThresholds(reads, READ_BUDGET_MS),
    ...latencyThresholds(writes, WRITE_BUDGET_MS),
    'http_req_duration{op:list_rush}': [`p(95)<${LIST_RUSH_BUDGET_MS}`],
    dropped_iterations: ['count==0'], // the list rush kept its rate
    // Strict (MAIR-474): one wrong status or one missing seeded row fails the run.
    checks: ['rate==1'],
    http_req_failed: ['rate==0'],
  },
};

/**
 * Read fixtures: a project with a member, a task (its creation is logged) and a comment, and the
 * id of the default template (`Simple`, seeded by the Database, MAIR-566).
 */
export function setup() {
  const defaultTemplate = fixture('GET', '/api/v1/project-templates/')
    .json('templates')
    .find((template) => template.is_default);
  if (!defaultTemplate) fail('no default project template: the Database image lacks MAIR-566');
  const projectId = createProject('k6 read fixture');
  addMember(projectId, MEMBER_ID);
  const taskId = createTask(projectId, 'k6 read task');
  fixture('POST', `/api/v1/projects/${projectId}/tasks/${taskId}/comments`, { message: 'k6 fixture' });
  createMilestone(projectId, 'k6 read milestone');
  fixture('POST', `/api/v1/projects/${projectId}/comments/`, { message: 'k6 fixture' });
  const writeProjectId = createProject('k6 write sandbox');
  // Tasks are assigned to MEMBER_ID, who must belong to the project (MAIR-393).
  addMember(writeProjectId, MEMBER_ID);
  return { projectId, taskId, writeProjectId, defaultTemplateId: defaultTemplate.id };
}

export function teardown(data) {
  deleteProject(data.projectId);
  deleteProject(data.writeProjectId);
}

export function readScenario(data) {
  reads.run({ headers: AUTH, data });
  sleep(1);
}

export function writeScenario(data) {
  writes.run({ headers: AUTH, data });
  sleep(1);
}

export function listRushScenario() {
  const caller = randomInt(2) === 0 ? randomManager() : randomAgent();
  const res = http.get(`${BASE_URL}/api/v1/projects/`, { headers: bearer(caller), tags: { op: 'list_rush' } });
  check(res, {
    'list rush 200': (r) => r.status === 200,
    'list rush reads the seed': (r) => r.status === 200 && r.json('total') >= 1,
  });
}
