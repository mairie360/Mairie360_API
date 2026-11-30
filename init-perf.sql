-- Volume seed of the performance stack (MAIR-474), run by the `seeder` service after
-- init-test.sql. Without it the lists k6 reads hold a handful of rows and the costs that grow
-- with the data (visibility predicate per project, rows numbered by `paged_rows_sql!`, history
-- and comment feeds) are never measured.
--
-- - 2 000 agents (`User`, ids 100001..102000) and 100 Responsables (ids 103001..103100), each
--   Responsable owning a group of 20 agents: load-test.js signs their tokens to read as a
--   non-admin, the expensive branch of `project_visible_to_user_sql!`;
-- - 5 000 projects owned by the agents, 5 members each, 10 tasks each (50 000 tasks, their
--   `task_created` history written by the database trigger), each assigned to a member: an
--   agent has 20 to 30 tasks over 2 or 3 projects. Four tasks out of five have a due date spread
--   from 10 days ago to 50 days ahead (MAIR-524: `GET /tasks/?assigned_to=…&due_before=…`, the
--   dashboard's pending tasks), the fifth none;
-- - project 12 (init-test.sql) becomes the hot project: 300 members, 2 000 tasks (1 800 completed, hence archived), and task 87
--   gets 1 000 comments and 1 000 status changes, so its pages are read deep.
--
-- Fixed ids, ON CONFLICT DO NOTHING / NOT EXISTS: the file is idempotent, like init-test.sql.

INSERT INTO users (id, first_name, last_name, email, password, status, is_archived)
SELECT n, 'Agent', 'Perf ' || n, 'perf.agent.' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
       'active', FALSE
FROM generate_series(100001, 102000) AS n
UNION ALL
SELECT n, 'Responsable', 'Perf ' || n, 'perf.manager.' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
       'active', FALSE
FROM generate_series(103001, 103100) AS n
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT n, r.id FROM generate_series(100001, 102000) AS n CROSS JOIN roles r WHERE r.name = 'User'
UNION ALL
SELECT n, r.id FROM generate_series(103001, 103100) AS n CROSS JOIN roles r WHERE r.name = 'Responsable'
ON CONFLICT DO NOTHING;

-- Group g (0..99) is owned by Responsable 103001 + g and holds agents 100001 + 20g .. + 19.
INSERT INTO groups (owner_id, name, description)
SELECT 103001 + g, 'Perf service ' || g, 'Performance seed'
FROM generate_series(0, 99) AS g
ON CONFLICT (name) DO NOTHING;

INSERT INTO group_members (group_id, user_id)
SELECT gr.id, m.user_id
FROM generate_series(0, 99) AS g
JOIN groups gr ON gr.name = 'Perf service ' || g
CROSS JOIN LATERAL (
    SELECT 103001 + g AS user_id
    UNION ALL
    SELECT 100001 + 20 * g + i FROM generate_series(0, 19) AS i
) m
ON CONFLICT DO NOTHING;

-- Project 1000 + p is owned by agent 100001 + p % 2000, created over the last 500 days. Its
-- priority is its own (MAIR-558): one project in three is high, project 0 first, so every
-- `search=perf project <n>` of the filtered list (n < 50) matches a high project.
INSERT INTO projects (id, title, description, owner_id, created_at, priority)
SELECT 1000 + p, 'Perf project ' || p, 'Performance seed',
       100001 + p % 2000, now() - (p % 500) * interval '1 day' - p * interval '1 second',
       (ARRAY['high', 'medium', 'low'])[1 + p % 3]::task_priority
FROM generate_series(0, 4999) AS p
ON CONFLICT (id) DO NOTHING;

-- Its members: the next 5 agents.
INSERT INTO project_members (project_id, user_id)
SELECT 1000 + p, 100001 + (p + k) % 2000
FROM generate_series(0, 4999) AS p CROSS JOIN generate_series(1, 5) AS k
ON CONFLICT DO NOTHING;

INSERT INTO tasks (project_id, title, status, priority, assigned_to, updated_by, due_date)
SELECT 1000 + p, 'Perf task ' || t,
       (ARRAY['todo', 'in_progress', 'completed'])[1 + t % 3]::task_status,
       (ARRAY['low', 'medium', 'high'])[1 + t % 3]::task_priority,
       100001 + (p + 1) % 2000, 100001 + p % 2000,
       CASE WHEN t % 5 <> 0
            THEN date_trunc('day', now() AT TIME ZONE 'UTC') + ((7 * t + p) % 60 - 10) * interval '1 day'
       END
FROM generate_series(0, 4999) AS p CROSS JOIN generate_series(1, 10) AS t
WHERE NOT EXISTS (SELECT 1 FROM tasks WHERE project_id = 1000);

-- The hot project.
INSERT INTO project_members (project_id, user_id)
SELECT 12, n FROM generate_series(100001, 100300) AS n
ON CONFLICT DO NOTHING;

-- MAIR-502: like a long-lived project, most of them are done, hence archived by the database
-- (tasks.archived_at): 200 active tasks (t % 10 = 0), 1 800 archived.
INSERT INTO tasks (project_id, title, status, priority, assigned_to, updated_by, due_date)
SELECT 12, 'Perf hot task ' || t,
       (CASE WHEN t % 10 = 0 THEN 'todo' ELSE 'completed' END)::task_status,
       'medium', 100001 + t % 300, 1,
       date_trunc('day', now() AT TIME ZONE 'UTC') + (t % 45 - 5) * interval '1 day'
FROM generate_series(1, 2000) AS t
WHERE NOT EXISTS (SELECT 1 FROM tasks WHERE project_id = 12 AND title = 'Perf hot task 1');

INSERT INTO task_comments (task_id, author_id, message, created_at)
SELECT 87, 100001 + c % 300, 'Perf comment ' || c, now() - c * interval '1 minute'
FROM generate_series(1, 1000) AS c
WHERE NOT EXISTS (SELECT 1 FROM task_comments WHERE task_id = 87 AND message = 'Perf comment 1');

-- 1 000 status changes of task 87, logged by fn_log_task_change like real writes. Only the three
-- categories still in use: since MAIR-566 the database reads `review` as `in_progress`, so a cycle
-- through it would skip one change in four and leave the feed under the 1 000 k6 reads.
DO $$
BEGIN
    IF (SELECT count(*) FROM task_history WHERE task_id = 87) < 1000 THEN
        FOR i IN 1..1000 LOOP
            UPDATE tasks
            SET status = (ARRAY['todo', 'in_progress', 'completed'])[1 + i % 3]::task_status,
                updated_by = 42
            WHERE id = 87;
        END LOOP;
    END IF;
END $$;

SELECT setval(pg_get_serial_sequence('users', 'id'), GREATEST((SELECT MAX(id) FROM users), 1));
SELECT setval(pg_get_serial_sequence('projects', 'id'), GREATEST((SELECT MAX(id) FROM projects), 1));
SELECT setval(pg_get_serial_sequence('tasks', 'id'), GREATEST((SELECT MAX(id) FROM tasks), 1));

ANALYZE users;
ANALYZE user_roles;
ANALYZE groups;
ANALYZE group_members;
ANALYZE projects;
ANALYZE project_members;
ANALYZE tasks;
ANALYZE task_comments;
ANALYZE task_history;

-- Calendar: 2 000 agents (300001-302000), 500 recurrence rules and 50 000 events over 2026-2027
-- with three members each, read by the calendar handlers of load-test.js.
INSERT INTO users (id, first_name, last_name, email, password, status, is_archived)
SELECT n, 'Agent', 'Perf ' || n, 'perf.agent.' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
       'active', FALSE
FROM generate_series(300001, 302000) AS n
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT n, r.id FROM generate_series(300001, 302000) AS n CROSS JOIN roles r WHERE r.name = 'User'
ON CONFLICT DO NOTHING;

INSERT INTO recurrence_rules (id, type_recurrence, start_date, end_date, start_time, duration,
                              owner_id, visibility)
SELECT 100000 + r, 'weekly', TIMESTAMPTZ '2026-01-05 09:00:00+00' + (r % 7) * interval '1 day',
       TIMESTAMPTZ '2028-01-01 00:00:00+00', TIME '09:00', interval '1 hour',
       300001 + (40 * r) % 2000, 'private'
FROM generate_series(0, 499) AS r
ON CONFLICT (id) DO NOTHING;

-- Event g starts on day g % 730 of 2026-2027, at a time of day spread by g.
INSERT INTO events (id, name, start_date, end_date, created_by, visibility, owner_id, category,
                    approval_status, approval_decided_by, approval_decided_at, recurrence_id,
                    is_exception)
SELECT 100000 + g, 'Perf event ' || g, d, d + interval '1 hour' * (1 + g % 3),
       300001 + g % 2000,
       CASE WHEN g % 50 = 25 THEN 'public' ELSE 'private' END::event_visibility,
       300001 + g % 2000,
       (ARRAY['meeting', 'activity', 'ceremony', 'other'])[1 + g % 4],
       'validated', 1, d - interval '1 day',
       CASE WHEN g % 100 = 0 THEN 100000 + g / 100 END,
       CASE WHEN g % 100 = 0 THEN FALSE END
FROM (SELECT g, TIMESTAMPTZ '2026-01-01 07:00:00+00' + (g % 730) * interval '1 day'
                + (g % 11) * interval '1 hour' AS d
      FROM generate_series(0, 49999) AS g) s
ON CONFLICT (id) DO NOTHING;

INSERT INTO event_members (event_id, user_id, validation_status)
SELECT 100000 + g, 300001 + (g + 1 + 97 * k) % 2000, 'validated'
FROM generate_series(0, 49999) AS g CROSS JOIN generate_series(0, 2) AS k
WHERE NOT EXISTS (SELECT 1 FROM event_members WHERE event_id = 100000);

SELECT setval(pg_get_serial_sequence('users', 'id'), GREATEST((SELECT MAX(id) FROM users), 1));
SELECT setval(pg_get_serial_sequence('events', 'id'), GREATEST((SELECT MAX(id) FROM events), 1));
SELECT setval(pg_get_serial_sequence('recurrence_rules', 'id'), GREATEST((SELECT MAX(id) FROM recurrence_rules), 1));

ANALYZE users;
ANALYZE user_roles;
ANALYZE recurrence_rules;
ANALYZE events;
ANALYZE event_members;

-- Message: the volume seed read by the chat handlers of k6/message.js (agents 400001-402000).
INSERT INTO users (id, first_name, last_name, email, password, status, is_archived)
SELECT n, 'Agent', 'Perf ' || n, 'perf.agent.' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
       'active', FALSE
FROM generate_series(400001, 402000) AS n
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT n, r.id FROM generate_series(400001, 402000) AS n CROSS JOIN roles r WHERE r.name = 'User'
ON CONFLICT DO NOTHING;

INSERT INTO conversations (id, title, kind, created_by, created_at)
SELECT 100000 + c, 'Perf chat ' || c, 'group', 400001 + c % 2000,
       TIMESTAMPTZ '2026-01-01 00:00:00+00' + c * interval '1 hour'
FROM generate_series(0, 3999) AS c
ON CONFLICT (id) DO NOTHING;

INSERT INTO conversation_members (conversation_id, user_id)
SELECT 100000 + c, 400001 + (c + 250 * k) % 2000
FROM generate_series(0, 3999) AS c CROSS JOIN generate_series(0, 7) AS k
ON CONFLICT DO NOTHING;

INSERT INTO conversations (id, kind, created_by, direct_user_low, direct_user_high, created_at)
SELECT 200000 + d, 'direct', 400001 + d, 400001 + d, 401001 + d,
       TIMESTAMPTZ '2026-01-01 00:00:00+00' + d * interval '1 hour'
FROM generate_series(0, 999) AS d
ON CONFLICT (id) DO NOTHING;

INSERT INTO conversation_members (conversation_id, user_id)
SELECT 200000 + d, u
FROM generate_series(0, 999) AS d CROSS JOIN LATERAL (VALUES (400001 + d), (401001 + d)) AS m(u)
ON CONFLICT DO NOTHING;

INSERT INTO messages (conversation_id, owner_id, content, created_at)
SELECT 100000 + c, 400001 + (c + 250 * (m % 8)) % 2000, 'Perf message ' || m,
       TIMESTAMPTZ '2026-01-01 00:00:00+00' + c * interval '1 hour' + m * interval '1 minute'
FROM generate_series(0, 3999) AS c
CROSS JOIN LATERAL generate_series(1, CASE WHEN c BETWEEN 1 AND 100 THEN 100 ELSE 25 END) AS m
WHERE NOT EXISTS (SELECT 1 FROM messages WHERE conversation_id = 100001);

-- Soft-deleted messages of the busy chats (Message_API deletes with this UPDATE, the trigger
-- empties the content). Already deleted ones are left alone, so a second run changes nothing.
UPDATE messages SET deleted_at = now()
WHERE conversation_id BETWEEN 100001 AND 100100 AND id % 20 = 0 AND deleted_at IS NULL;

INSERT INTO messages (conversation_id, owner_id, content, created_at)
SELECT 100000, 400001 + 250 * (m % 8), 'Perf hot message ' || m,
       TIMESTAMPTZ '2026-02-01 00:00:00+00' + m * interval '1 minute'
FROM generate_series(1, 10000) AS m
WHERE NOT EXISTS (SELECT 1 FROM messages WHERE conversation_id = 100000 AND content = 'Perf hot message 1');

SELECT setval(pg_get_serial_sequence('users', 'id'), GREATEST((SELECT MAX(id) FROM users), 1));
SELECT setval(pg_get_serial_sequence('conversations', 'id'), GREATEST((SELECT MAX(id) FROM conversations), 1));

ANALYZE users;
ANALYZE user_roles;
ANALYZE conversations;
ANALYZE conversation_members;
ANALYZE messages;
ANALYZE unread_counters;

-- ELearning: the volume seed read by k6/elearning.js (learners 200001-202000, formations 5000+).
INSERT INTO users (id, first_name, last_name, email, password, status, is_archived)
SELECT n, 'Apprenant', 'Perf ' || n, 'perf.learner.' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
       'active', FALSE
FROM generate_series(200001, 202000) AS n
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT n, r.id FROM generate_series(200001, 202000) AS n CROSS JOIN roles r WHERE r.name = 'User'
ON CONFLICT DO NOTHING;

INSERT INTO courses (id, title, description, category, level)
SELECT 5000 + f, 'Formation perf ' || f, 'Performance seed',
       (ARRAY['RGPD', 'Accueil', 'Urbanisme', 'Finances'])[1 + f % 4],
       (ARRAY['beginner', 'intermediate', 'advanced'])[1 + f % 3]
FROM generate_series(0, 299) AS f
ON CONFLICT (id) DO NOTHING;

INSERT INTO course_modules (id, course_id, title, content, sort_order)
SELECT 10000 + 10 * f + m, 5000 + f, 'Module ' || m, 'Performance seed', m + 1
FROM generate_series(0, 299) AS f CROSS JOIN generate_series(0, 9) AS m
ON CONFLICT (id) DO NOTHING;

INSERT INTO course_attachments (id, module_id, title, file_name, file_type, file_url, file_size_bytes)
SELECT 20000 + 2 * (10 * f + m) + a, 10000 + 10 * f + m, 'Support ' || a, 'support-' || a || '.pdf',
       'pdf', 'elearning/perf/' || f || '/' || m || '/support-' || a || '.pdf', 482913
FROM generate_series(0, 299) AS f CROSS JOIN generate_series(0, 9) AS m CROSS JOIN generate_series(0, 1) AS a
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_courses (user_id, course_id, status, started_at)
SELECT 200001 + i, 5000 + (i + 20 * k) % 300, 'in_progress', now() - k * interval '1 day'
FROM generate_series(0, 1999) AS i CROSS JOIN generate_series(0, 14) AS k
ON CONFLICT DO NOTHING;

INSERT INTO user_modules (user_id, module_id, is_completed, completed_at)
SELECT 200001 + i, 10000 + 10 * ((i + 20 * k) % 300) + m, TRUE, now() - m * interval '1 hour'
FROM generate_series(0, 1999) AS i CROSS JOIN generate_series(0, 14) AS k
CROSS JOIN generate_series(0, 4) AS m
ON CONFLICT DO NOTHING;

SELECT setval(pg_get_serial_sequence('users', 'id'), GREATEST((SELECT MAX(id) FROM users), 1));
SELECT setval(pg_get_serial_sequence('courses', 'id'), GREATEST((SELECT MAX(id) FROM courses), 1));
SELECT setval(pg_get_serial_sequence('course_modules', 'id'), GREATEST((SELECT MAX(id) FROM course_modules), 1));
SELECT setval(pg_get_serial_sequence('course_attachments', 'id'), GREATEST((SELECT MAX(id) FROM course_attachments), 1));

ANALYZE users;
ANALYZE user_roles;
ANALYZE courses;
ANALYZE course_modules;
ANALYZE course_attachments;
ANALYZE user_courses;
ANALYZE user_modules;

-- Core: the volume seed read by k6/core.js (agents, groups, sessions).
INSERT INTO users (first_name, last_name, email, password, status, is_archived)
SELECT
    (ARRAY['Marie', 'Jean', 'Pierre', 'Sophie', 'Michel', 'Nathalie', 'Philippe', 'Isabelle',
           'Alain', 'Catherine', 'Nicolas', 'Sandrine', 'Julien', 'Camille', 'Thomas', 'Claire'])
        [1 + n % 16],
    (ARRAY['Martin', 'Bernard', 'Dubois', 'Thomas', 'Robert', 'Richard', 'Petit', 'Durand',
           'Leroy', 'Moreau', 'Simon', 'Laurent', 'Lefebvre', 'Michel', 'Garcia', 'David',
           'Bertrand', 'Roux', 'Vincent', 'Fournier'])[1 + (n / 16) % 20],
    format('perf.agent.%s@mairie360.fr', n),
    '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
    'active',
    FALSE
FROM generate_series(1, 10000) AS n
ON CONFLICT DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT u.id, r.id
FROM users u
CROSS JOIN roles r
WHERE r.name = 'User' AND u.email LIKE 'perf.agent.%@mairie360.fr'
ON CONFLICT DO NOTHING;

-- Five sessions per user, one hour apart; only the most recent one is still open.
INSERT INTO sessions (user_id, token_hash, device_info, ip_address, created_at, revoked_at)
SELECT
    u.id,
    md5(format('perf-session-%s-%s', u.id, s)),
    'Firefox 141 sur Windows 11',
    '10.20.0.1'::inet,
    now() - make_interval(hours => 5 - s),
    CASE WHEN s < 5 THEN now() - make_interval(hours => 5 - s) + interval '30 minutes' END
FROM users u
CROSS JOIN generate_series(1, 5) AS s
WHERE u.email LIKE 'perf.agent.%@mairie360.fr'
ON CONFLICT DO NOTHING;

-- Past sessions of the Admin: the k6 JWT carries no session, so these only fill its history.
INSERT INTO sessions (user_id, token_hash, device_info, ip_address, created_at, revoked_at)
SELECT
    1,
    md5(format('perf-admin-session-%s', s)),
    'Chrome 140 sur macOS',
    '10.20.0.2'::inet,
    now() - make_interval(hours => s),
    now() - make_interval(hours => s) + interval '30 minutes'
FROM generate_series(1, 1000) AS s
ON CONFLICT DO NOTHING;

-- 2 000 groups (the owner is added as a member by trigger_add_owner_as_member), the first 50
-- owned by the Admin.
INSERT INTO groups (owner_id, name, description)
SELECT
    CASE WHEN g <= 50 THEN 1 ELSE owner.id END,
    format('Perf service %s', g),
    'Service municipal généré pour les tests de charge'
FROM generate_series(1, 2000) AS g
CROSS JOIN LATERAL (
    SELECT id FROM users
    WHERE email = format('perf.agent.%s@mairie360.fr', 1 + (g * 7919) % 10000)
) AS owner
ON CONFLICT DO NOTHING;

-- 20 members per group, spread over the 10 000 agents.
INSERT INTO group_members (group_id, user_id)
SELECT grp.id, member.id
FROM groups grp
CROSS JOIN generate_series(1, 20) AS m
JOIN users member
    ON member.email = format('perf.agent.%s@mairie360.fr', 1 + (grp.id * 31 + m * 499) % 10000)
WHERE grp.name LIKE 'Perf service %'
ON CONFLICT DO NOTHING;

-- The Admin is also a member of 300 groups it does not own.
INSERT INTO group_members (group_id, user_id)
SELECT grp.id, 1
FROM groups grp
WHERE grp.name LIKE 'Perf service %' AND grp.owner_id <> 1
ORDER BY grp.id
LIMIT 300
ON CONFLICT DO NOTHING;

ANALYZE users;
ANALYZE sessions;
ANALYZE groups;
ANALYZE group_members;
ANALYZE user_roles;
