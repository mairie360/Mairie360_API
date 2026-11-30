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

-- Explicit ids do not advance the SERIAL sequence: move it past the fixtures so users created
-- later (Core_API, other fixtures) do not collide with them.
SELECT setval(pg_get_serial_sequence('users', 'id'), GREATEST((SELECT MAX(id) FROM users), 1));
SELECT setval(pg_get_serial_sequence('projects', 'id'), GREATEST((SELECT MAX(id) FROM projects), 1));
SELECT setval(pg_get_serial_sequence('tasks', 'id'), GREATEST((SELECT MAX(id) FROM tasks), 1));
SELECT setval(pg_get_serial_sequence('groups', 'id'), GREATEST((SELECT MAX(id) FROM groups), 1));
SELECT setval(pg_get_serial_sequence('events', 'id'), GREATEST((SELECT MAX(id) FROM events), 1));
SELECT setval(pg_get_serial_sequence('conversations', 'id'), GREATEST((SELECT MAX(id) FROM conversations), 1));
SELECT setval(pg_get_serial_sequence('messages', 'id'), GREATEST((SELECT MAX(id) FROM messages), 1));
