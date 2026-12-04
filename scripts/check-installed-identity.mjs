// Installed copies and existing pairings depend on these identifiers; TapPad keeps its name.
// Changing one needs a migration for both the Host and the phone app.
import { readFileSync } from "node:fs";

const IDENTIFIERS = [
  ["host/Cargo.toml", 'name = "tappad-host"'],
  ["host/src/main.rs", '.join("tappad")'],
  ["host/src/main.rs", '".config/tappad"'],
  ["host/src/discovery.rs", '"_tappad._tcp.local."'],
  ["packaging/systemd/tappad-host.service", "%h/.local/bin/tappad-host run"],
  ["packaging/install.sh", "io.miselabs.tappad"],
  ["omarchy-plugin/manifest.json", '"id": "io.miselabs.tappad"'],
  ["mobile-app/app.json", '"bundleIdentifier": "com.miselabs.tappad.mobile"'],
  ["mobile-app/app.json", '"package": "com.miselabs.tappad.mobile"'],
  ["mobile-app/app.json", '"_tappad._tcp."'],
  ["mobile-app/App.tsx", "const SERVICE_TYPE = 'tappad';"],
  ["mobile-app/App.tsx", "const PAIRINGS_KEY = 'tappad.pairings.v1';"],
  ["mobile-app/src/authorization.ts", "'tappad.authorization-password.v1.'"],
];

const missing = IDENTIFIERS.filter(([file, text]) => !readFileSync(file, "utf8").includes(text));
if (missing.length > 0) {
  console.error("Installed identifiers changed without a migration:");
  for (const [file, text] of missing) console.error(`- ${file} no longer contains ${text}`);
  process.exit(1);
}
console.log(`${IDENTIFIERS.length} installed identifiers are unchanged.`);
