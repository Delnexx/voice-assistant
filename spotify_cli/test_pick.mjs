// Manual pick checks. Put personal regression cases in the gitignored
// `test_pick.local.mjs` as `export default [["query", "expected"], ...]`.
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const localCases = join(here, "test_pick.local.mjs");
const cases = existsSync(localCases) ? (await import("./test_pick.local.mjs")).default : [];

if (!cases.length) {
  console.log("No local cases: create gitignored spotify_cli/test_pick.local.mjs");
  process.exit(0);
}

let fails = 0;
for (const [q, want] of cases) {
  let got = "";
  try {
    got = execFileSync("node", ["spotify.mjs", "pick", q], { encoding: "utf8", cwd: here }).trim();
  } catch (e) {
    got = "ERR " + (e.message || "");
  }
  const ok = got.includes(want);
  fails += ok ? 0 : 1;
  console.log(`${q.padEnd(34)} -> ${got} ${ok ? "OK" : "FAIL want=" + want}`);
}
console.log(`\n=== PICK: ${fails ? fails + " FAIL" : "PASSED"} ===`);
process.exit(fails ? 1 : 0);
