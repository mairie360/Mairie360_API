// Shared by /load-test.js and the module files of this folder.

// Load profile, K6_PROFILE:
// - `ci` (default): what the CI runner holds with the same strict thresholds. The runner
//   (ubuntu-latest, 4 vCPU) hosts the API, Postgres, Redis and k6 together;
// - `stress`: the high load, run by hand (`K6_PROFILE=stress ./performance_test.sh`) to find
//   the breaking point on a larger machine, not on every push.
const PROFILES = {
  ci: { readVus: 30, writeVus: 4, rushRate: 30, pollRate: 30, wsVus: 20, loginRushRate: 8 },
  stress: { readVus: 100, writeVus: 10, rushRate: 100, pollRate: 100, wsVus: 200, loginRushRate: 20 },
};
export const PROFILE = PROFILES[__ENV.K6_PROFILE || 'ci'];
if (!PROFILE) throw new Error(`Unknown K6_PROFILE ${__ENV.K6_PROFILE}: ${Object.keys(PROFILES).join(', ')}`);
