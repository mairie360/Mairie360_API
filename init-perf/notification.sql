-- Volume seed of the notification module for the performance stack, run by the `seeder` service
-- after init-test.sql when k6 runs that module (`K6_MODULE=notification`, see performance_test.sh).
-- Fixed ids, ON CONFLICT DO NOTHING / NOT EXISTS: the file is idempotent, like init-test.sql.
--
-- Agents 500001-502000, 60 unread notifications each written by the Admin (user 1). Agents 501901-502000 are kept for the writes of
-- k6/notification.js (they consume theirs), the others for the reads.
INSERT INTO users (id, first_name, last_name, email, password, status, is_archived)
SELECT n, 'Agent', 'Perf ' || n, 'perf.agent.' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
       'active', FALSE
FROM generate_series(500001, 502000) AS n
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT n, r.id FROM generate_series(500001, 502000) AS n CROSS JOIN roles r WHERE r.name = 'User'
ON CONFLICT DO NOTHING;

INSERT INTO notifications (recipient_id, type, actor_id, target, created_at)
SELECT n, 'task_assigned', 1,
       jsonb_build_object('kind', 'task', 'id', k, 'project_id', 1, 'title', 'Perf task ' || k),
       TIMESTAMPTZ '2026-12-01 00:00:00+00' + k * interval '1 hour'
FROM generate_series(500001, 502000) AS n CROSS JOIN generate_series(1, 60) AS k
WHERE NOT EXISTS (SELECT 1 FROM notifications WHERE recipient_id = n);
