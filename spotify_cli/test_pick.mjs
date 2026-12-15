// Проверка выбора результата (без запуска). Запускать node test_pick.mjs
import { execFileSync } from "node:child_process";

const cases = [
  ["DT Live в моргенштерн", "альбом: MORGENSHTERN — Dead Sea Live"],
  ["альбом Morgenstern Dead Sea Alive", "альбом: MORGENSHTERN — Dead Sea Live"],
  ["the weeknd холод", "The Weeknd"],
  ["моргенштерн айс", "MORGENSHTERN — ICE"],
  ["мияги каплон", "MiyaGi"],
  ["xxxmanera", "xxxmanera"],
  ["iced earth", "Iced Earth"],
  ["кристалл майот", "MORGENSHTERN — Cristal & МОЁТ"],
  ["ремикс кристалл майот", "Remix"],
];

let fails = 0;
for (const [q, want] of cases) {
  let got = "";
  try {
    got = execFileSync("node", ["spotify.mjs", "pick", q], { encoding: "utf8", cwd: import.meta.dirname }).trim();
  } catch (e) {
    got = "ERR " + (e.message || "");
  }
  const ok = got.includes(want);
  fails += ok ? 0 : 1;
  console.log(`${q.padEnd(34)} -> ${got} ${ok ? "OK" : "FAIL want=" + want}`);
}
console.log(`\n=== PICK: ${fails ? fails + " FAIL" : "PASSED"} ===`);
process.exit(fails ? 1 : 0);
