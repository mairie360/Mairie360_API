-- Volume seed of the message module for the performance stack, run by the `seeder` service after
-- init-test.sql when k6 runs that module (`K6_MODULE=message`, see performance_test.sh). Fixed ids,
-- ON CONFLICT DO NOTHING / NOT EXISTS: the file is idempotent, like init-test.sql.
--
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
