-- The server module (probes, global search) reads the fixtures of init-test.sql only: it has no
-- volume seed of its own. The file exists so that every module has one (`K6_MODULE=server`).
SELECT 1;
