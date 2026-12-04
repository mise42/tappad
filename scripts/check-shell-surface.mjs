// The Quickshell plugin may only drive the Host through these `tappad-host`
// subcommands and must not read the Host's private files.
import { readFileSync, readdirSync } from "node:fs";

const ALLOWED = ["status", "pairing", "start", "stop", "restart", "reset-pairing", "disconnect"];
const main = readFileSync("host/src/main.rs", "utf8");
const failures = [];

for (const command of ALLOWED) {
  if (!new RegExp(`"${command}"\\s*(?:=>|\\|)`).test(main)) {
    failures.push(`tappad-host has no \`${command}\` subcommand`);
  }
}

for (const file of readdirSync("omarchy-plugin").filter((name) => name.endsWith(".qml"))) {
  const qml = readFileSync(`omarchy-plugin/${file}`, "utf8");
  const invocations = [
    ...[...qml.matchAll(/command\s*[:=]\s*\[([^\]]*)\]/g)].map((match) =>
      [...match[1].matchAll(/"([^"]*)"/g)].map((part) => part[1]),
    ),
    ...[...qml.matchAll(/\.run\(\s*"([^"]*)"/g)].map((match) => match[1].split(/\s+/)),
  ];
  for (const [program, subcommand] of invocations) {
    if (program !== "tappad-host" || !ALLOWED.includes(subcommand)) {
      failures.push(`${file} runs \`${program} ${subcommand ?? ""}\`; use an allowed tappad-host subcommand`);
    }
  }
  if (/\bFileView\b|\.config\/tappad|settings\.json|XMLHttpRequest/.test(qml)) {
    failures.push(`${file} reads Host files or endpoints directly; go through tappad-host`);
  }
}

if (failures.length > 0) {
  console.error("Shell Surface check failed:");
  for (const failure of failures) console.error(`- ${failure}`);
  process.exit(1);
}
console.log(`Shell Surface uses only tappad-host ${ALLOWED.join(", ")}.`);
