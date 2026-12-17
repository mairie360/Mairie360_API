-- Test fixtures run by the `seeder` service once Liquibase is done (dev, integration,
-- performance and security stacks).
--
-- User 1 (Admin) is already created by the `create_admin` changeset of the liquibase-migrations
-- image; it is the `sub` of the JWT ZAP injects. Users 2 and 3 are plain `User` accounts (project
-- members, collaborators).
--
-- User 42, project 12 and task 87 are the ids of the path parameter examples of the spec: ZAP
-- builds its requests from these examples, so seeding them makes it scan the handlers on real
-- rows instead of stopping at a 404.
--
-- The password is the public argon2id hash of the template admin account: `users.password` only
-- accepts argon2id PHC strings since database 1.3.0 (chk_users_password_hashed).

INSERT INTO users (id, first_name, last_name, email, password, status, is_archived)
VALUES
    (2, 'Test', 'User', 'test2@mairie360.fr',
     '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
     'active', FALSE),
    (3, 'Test', 'User', 'test3@mairie360.fr',
     '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
     'active', FALSE),
    (4, 'Test', 'Responsable', 'test4@mairie360.fr',
     '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
     'active', FALSE),
    (42, 'Jean', 'Dupont', 'jean.dupont@mairie360.fr',
     '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
     'active', FALSE)
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT u.id, r.id FROM roles r CROSS JOIN (VALUES (2), (3), (42)) AS u(id) WHERE r.name = 'User'
ON CONFLICT DO NOTHING;

-- User 4 is a Responsable: the newman journey of the template ownership (it manages the templates
-- it creates, not the Admin's).
INSERT INTO user_roles (user_id, role_id)
SELECT 4, r.id FROM roles r WHERE r.name = 'Responsable'
ON CONFLICT DO NOTHING;

INSERT INTO projects (id, title, description, owner_id)
VALUES (12, 'Réfection de la place du marché', 'Travaux de voirie 2026', 1)
ON CONFLICT (id) DO NOTHING;

INSERT INTO project_members (project_id, user_id) VALUES (12, 42)
ON CONFLICT DO NOTHING;

INSERT INTO tasks (id, project_id, title, status, priority, due_date, assigned_to)
VALUES (87, 12, 'Consulter les riverains', 'in_progress', 'high', '2026-10-15', 42)
ON CONFLICT (id) DO NOTHING;

-- Group 3 is the `group_id` example of the spec: ZAP links projects to it. Agent 2 is a member, so
-- the newman journey checks that a project linked to the group becomes visible to them.
INSERT INTO groups (id, owner_id, name, description)
VALUES (3, 1, 'Voirie', 'Agents de la voirie')
ON CONFLICT (id) DO NOTHING;

INSERT INTO group_members (group_id, user_id) VALUES (3, 1), (3, 2)
ON CONFLICT DO NOTHING;

-- Group 4: the administrator alone. Every project needs a group: the other newman folders, k6 and
-- the GDPR journey link their projects to it, so that the agent gets no access through them.
INSERT INTO groups (id, owner_id, name, description)
VALUES (4, 1, 'Administration', 'Administrateur seul')
ON CONFLICT (id) DO NOTHING;

INSERT INTO group_members (group_id, user_id) VALUES (4, 1)
ON CONFLICT DO NOTHING;

-- Calendar: user 51 and event 21 are the ids of the path parameter examples of the spec (ZAP scans
-- the event handlers on a real event, the Admin and user 51 assigned). Group 1000 is shared by
-- user 2 and the Responsable (user 4), owned by user 2: an event created by user 2 with user 4 as
-- participant goes through the validation circuit (events of a plain User are created `pending`).
INSERT INTO users (id, first_name, last_name, email, password, status, is_archived)
VALUES
    (51, 'Amina', 'Bensaïd', 'amina.bensaid@mairie360.fr',
     '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
     'active', FALSE)
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT 51, r.id FROM roles r WHERE r.name = 'User'
ON CONFLICT DO NOTHING;

INSERT INTO groups (id, owner_id, name, description)
VALUES (1000, 2, 'k6 validation circuit', 'Shared by the event creator and the Responsable validating it')
ON CONFLICT (id) DO NOTHING;

INSERT INTO group_members (group_id, user_id) VALUES (1000, 2), (1000, 4)
ON CONFLICT DO NOTHING;

INSERT INTO events (id, name, description, start_date, end_date, visibility, category, location,
                    created_by, owner_id, approval_status)
VALUES (21, 'Conseil municipal', 'Ordre du jour envoyé une semaine avant', '2026-10-05 18:00:00+00',
        '2026-10-05 20:00:00+00', 'public', 'meeting', 'Salle du conseil', 1, 1, 'validated')
ON CONFLICT (id) DO NOTHING;

INSERT INTO event_members (event_id, user_id, validation_status)
SELECT 21, u.id, 'validated' FROM (VALUES (1), (51)) AS u(id)
WHERE NOT EXISTS (SELECT 1 FROM event_members m WHERE m.event_id = 21 AND m.user_id = u.id);

-- Message: conversation 5 and message 118 are the ids of the path parameter examples of the spec
-- (ZAP scans the chat handlers on real rows: the Admin and user 42 are members, the message has a
-- reaction).
INSERT INTO conversations (id, title, kind, created_by) VALUES (5, 'Service urbanisme', 'group', 1)
ON CONFLICT (id) DO NOTHING;

INSERT INTO conversation_members (conversation_id, user_id) VALUES (5, 1), (5, 42)
ON CONFLICT DO NOTHING;

INSERT INTO messages (id, conversation_id, owner_id, content)
VALUES (118, 5, 1, 'La réunion est décalée à 15h.')
ON CONFLICT (id) DO NOTHING;

INSERT INTO message_reactions (message_id, user_id, emoji) VALUES (118, 1, '👍')
ON CONFLICT DO NOTHING;

-- ELearning: learners 3001-3064 (one per k6 VU), the courses of the newman journey (1000), of the
-- spec examples (4, module 11, attachment 27, user 42 enrolled), a mandatory overdue course (1010)
-- and a throwaway one for the ZAP scan (7).
INSERT INTO users (id, first_name, last_name, email, password, status, is_archived)
VALUES
    (2, 'Test', 'User', 'test2@mairie360.fr',
     '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
     'active', FALSE),
    (42, 'Jean', 'Dupont', 'jean.dupont@mairie360.fr',
     '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
     'active', FALSE)
ON CONFLICT (id) DO NOTHING;

-- Users 3001-3064 are the agents of the k6 write VUs (load-test.js, `AGENT_BASE_ID + VU id`): each
-- write VU enrols and unenrols its own agent, since unenrolling an agent twice answers 404.
INSERT INTO users (id, first_name, last_name, email, password, status, is_archived)
SELECT n, 'Agent', 'K6 ' || n, 'k6-agent-' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
       'active', FALSE
FROM generate_series(3001, 3064) AS n
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT u.id, r.id FROM roles r
CROSS JOIN (SELECT 2 UNION ALL SELECT 42 UNION ALL SELECT generate_series(3001, 3064)) AS u(id)
WHERE r.name = 'User'
ON CONFLICT DO NOTHING;

-- Core: the ids of the path parameter examples of its spec, for the ZAP scan. User 42 and group 3
-- are seeded above (user 42 joins the group here); role 6 and service 3 are Core's alone.
INSERT INTO group_members (group_id, user_id) VALUES (3, 42)
ON CONFLICT DO NOTHING;

INSERT INTO roles (id, name, description, can_be_deleted)
VALUES (6, 'agent', 'Agent municipal', TRUE)
ON CONFLICT DO NOTHING;

INSERT INTO services (id, name)
VALUES (3, 'Voirie')
ON CONFLICT DO NOTHING;

-- Explicit ids do not advance the SERIAL sequence: move it past the fixtures so users created
-- later do not collide with them.

INSERT INTO courses (id, title, description)
VALUES (1000, 'Formation RGPD Collectivités (newman)', 'Comprendre les enjeux du RGPD en mairie.')
ON CONFLICT (id) DO NOTHING;

-- The catalogue exposes the deadline of a formation (MAIR-1110): the newman journey checks it.
UPDATE courses SET deadline = DATE '2026-12-15' WHERE id = 1000;

INSERT INTO course_modules (id, course_id, title, content, sort_order) VALUES
    (1001, 1000, 'Introduction et définitions', 'Licéité, minimisation, durée de conservation', 1),
    (1002, 1000, 'Les obligations de la collectivité', 'Registre des traitements et DPO', 2)
ON CONFLICT (id) DO NOTHING;

INSERT INTO course_attachments (id, module_id, title, file_name, file_type, file_url, file_size_bytes)
VALUES (1003, 1001, 'Guide RGPD', 'guide_rgpd_mairie.pdf', 'pdf', 'elearning/guides/guide_rgpd_mairie.pdf', 482913)
ON CONFLICT (id) DO NOTHING;

-- MAIR-1150: metadata of the V2 catalogue, and durations for the training time and attestations.
UPDATE courses SET category = 'Protection des données', level = 'beginner' WHERE id IN (4, 1000);
UPDATE course_attachments SET duration_seconds = 600 WHERE id = 1003;

DELETE FROM user_modules WHERE (user_id = 2 OR user_id BETWEEN 3001 AND 3064)
    AND module_id IN (1001, 1002);
DELETE FROM course_ratings WHERE user_id = 2 AND course_id = 1000;
DELETE FROM user_courses WHERE (user_id = 2 OR user_id BETWEEN 3001 AND 3064)
    AND course_id = 1000;

-- Formation 4, module 11, attachment 27 and user 42 (enrolled, first module done) are the ids of
-- the path parameter examples of the spec: ZAP builds its requests from these examples, so
-- seeding them makes it scan the handlers on real rows instead of stopping at a 404.
INSERT INTO courses (id, title, description)
VALUES (4, 'RGPD pour les agents territoriaux', 'Obligations et bonnes pratiques')
ON CONFLICT (id) DO NOTHING;

INSERT INTO course_modules (id, course_id, title, content, sort_order)
VALUES (11, 4, 'Les principes du RGPD', 'Licéité, minimisation, durée de conservation', 1)
ON CONFLICT (id) DO NOTHING;

INSERT INTO course_attachments (id, module_id, title, file_name, file_type, file_url, file_size_bytes)
VALUES (27, 11, 'Principes du RGPD', 'rgpd-principes.pdf', 'pdf', 'elearning/rgpd-principes.pdf', 482913)
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_courses (user_id, course_id) VALUES (42, 4)
ON CONFLICT DO NOTHING;

INSERT INTO user_modules (user_id, module_id, is_completed, completed_at)
VALUES (42, 11, TRUE, '2026-09-03 14:25:00')
ON CONFLICT DO NOTHING;

-- The Admin (user 1) is the scanning user of ZAP and k6. Since MAIR-223 the routes under
-- /api/v1/formations/{formation_id}/ answer 403 to a caller who is not enrolled in the
-- formation, admins included. Enrol the Admin in every formation the stacks hit (4 from the
-- spec examples, 1000 from load-test.js) so those routes return 2xx and the coverage gate does
-- not see only 403 responses. k6's teardown() unenrols the Admin from 1000; the next seeding
-- enrols it again.
INSERT INTO user_courses (user_id, course_id) VALUES (1, 4), (1, 1000)
ON CONFLICT DO NOTHING;

-- MAIR-1149: the Admin completed formation 4 (its only module), so the rating, the attestation and
-- the attestations of the year answer 2xx to the scanning user of ZAP and k6. The progress trigger
-- marks the enrolment completed. A replay dates the completion again, so the attestations of the
-- current year (no `year`, load-test.js) still find it after a new year.
INSERT INTO user_modules (user_id, module_id, is_completed, completed_at)
VALUES (1, 11, TRUE, CURRENT_TIMESTAMP)
ON CONFLICT (user_id, module_id) DO UPDATE SET is_completed = TRUE, completed_at = EXCLUDED.completed_at;
UPDATE course_attachments SET duration_seconds = 900 WHERE id = 27;

-- MAIR-1150: formation 1010 is mandatory and its deadline is past; user 42 is enrolled and has
-- not completed it, so the reminders route has a late agent to remind (newman, k6) and the
-- indicators list one. Nothing resets it: a reminder is only one more row.
INSERT INTO courses (id, title, description, category, is_mandatory, deadline)
VALUES (1010, 'Sécurité incendie (obligatoire)', 'Consignes et évacuation', 'Sécurité', TRUE, '2020-01-31')
ON CONFLICT (id) DO NOTHING;
INSERT INTO course_modules (id, course_id, title, content, sort_order)
VALUES (1011, 1010, 'Les consignes', 'Alerte et évacuation', 1)
ON CONFLICT (id) DO NOTHING;
INSERT INTO user_courses (user_id, course_id) VALUES (42, 1010)
ON CONFLICT DO NOTHING;

-- Formation 7 is the path example of `PATCH` / `DELETE /api/v1/admin/formations/{formation_id}/`:
-- ZAP replaces and deletes it, so it is a formation nothing else reads.
INSERT INTO courses (id, title, description)
VALUES (7, 'Formation jetable (scan)', 'Remplacée puis supprimée par le scan ZAP')
ON CONFLICT (id) DO NOTHING;

-- Explicit ids do not advance the SERIAL sequences: move them past the fixtures so the courses,
-- modules and contents created by the API (MAIR-817) do not collide with them.
SELECT setval(pg_get_serial_sequence('courses', 'id'), GREATEST((SELECT MAX(id) FROM courses), 1));
SELECT setval(pg_get_serial_sequence('course_modules', 'id'), GREATEST((SELECT MAX(id) FROM course_modules), 1));
SELECT setval(pg_get_serial_sequence('course_attachments', 'id'), GREATEST((SELECT MAX(id) FROM course_attachments), 1));

-- MAIR-1478: group 1001 owns event 1001, so the newman journey checks that a referenced group is
-- not deleted. No route of the API gives a group the ownership of an event.
INSERT INTO groups (id, owner_id, name, description)
VALUES (1001, 1, 'Comité des fêtes', 'Propriétaire d''un événement')
ON CONFLICT (id) DO NOTHING;

INSERT INTO events (id, name, start_date, end_date, category, created_by, owner_group_id)
VALUES (1001, 'Forum des associations', '2031-09-06 08:00:00+00', '2031-09-06 16:00:00+00',
        'meeting', 1, 1001)
ON CONFLICT (id) DO NOTHING;

-- Explicit ids do not advance the SERIAL sequence: move it past the fixtures so users created
-- later (Core_API, other fixtures) do not collide with them.
SELECT setval(pg_get_serial_sequence('users', 'id'), GREATEST((SELECT MAX(id) FROM users), 1));
SELECT setval(pg_get_serial_sequence('projects', 'id'), GREATEST((SELECT MAX(id) FROM projects), 1));
SELECT setval(pg_get_serial_sequence('tasks', 'id'), GREATEST((SELECT MAX(id) FROM tasks), 1));
SELECT setval(pg_get_serial_sequence('groups', 'id'), GREATEST((SELECT MAX(id) FROM groups), 1));
SELECT setval(pg_get_serial_sequence('events', 'id'), GREATEST((SELECT MAX(id) FROM events), 1));
SELECT setval(pg_get_serial_sequence('conversations', 'id'), GREATEST((SELECT MAX(id) FROM conversations), 1));
SELECT setval(pg_get_serial_sequence('messages', 'id'), GREATEST((SELECT MAX(id) FROM messages), 1));
SELECT setval(pg_get_serial_sequence('roles', 'id'), GREATEST((SELECT MAX(id) FROM roles), 1));
SELECT setval(pg_get_serial_sequence('services', 'id'), GREATEST((SELECT MAX(id) FROM services), 1));
