// Runs the real Host with the no-op input device at RUST_LOG=trace, sends one of
// every phone message carrying canary values, and fails if any canary or the
// pairing token reaches the log. Phone input (typed text, pasted text, key
// codes, passwords, raw button and action strings) must never be logged.
import { spawn, spawnSync } from "node:child_process";
import { createHmac, randomBytes } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

const PORT = 8765;
const targetDir = path.resolve("host/target/log-redaction");
const build = spawnSync("cargo", ["build", "--locked", "--manifest-path", "host/Cargo.toml"], {
  stdio: "inherit",
  env: { ...process.env, CARGO_TARGET_DIR: targetDir, RUSTFLAGS: "--cfg tappad_stub_input" },
});
if (build.status !== 0) process.exit(build.status ?? 1);

const configHome = mkdtempSync(path.join(tmpdir(), "tappad-log-redaction-"));
let log = "";
const host = spawn(path.join(targetDir, "debug/tappad-host"), ["run"], {
  env: { ...process.env, XDG_CONFIG_HOME: configHome, RUST_LOG: "trace" },
});
host.stdout.on("data", (chunk) => (log += chunk));
host.stderr.on("data", (chunk) => (log += chunk));

const canaries = [
  { type: "clientInfo", name: "Log Check" },
  { type: "move", dx: 3, dy: -2 },
  { type: "wheel", dy: 1 },
  { type: "click", button: "canary-button-81" },
  { type: "pointerButton", button: "canary-button-82", down: true },
  { type: "key", code: "KeyCanary83", down: true },
  { type: "key", code: "KeyCanary83", down: false },
  { type: "text", value: "canary-text-84", submit: false },
  { type: "paste", value: "canary-paste-85" },
  { type: "authorize", password: "canary-password-86" },
  { type: "cmd", action: "canary.action.87" },
];
const raw = ['{"type":"text","value":"canary-malformed-88"', '{"type":"unknown","value":"canary-unknown-89"}'];

let failure = null;
let token = "";
try {
  token = await waitForToken();
  await exercise(token);
} catch (error) {
  failure = error.message;
} finally {
  host.kill("SIGINT");
  await new Promise((resolve) => setTimeout(resolve, 500));
  host.kill("SIGKILL");
  rmSync(configHome, { recursive: true, force: true });
}

const leaked = [...new Set(log.match(/canary[-.\w]*\d{2}|KeyCanary\d+/gi) ?? [])];
if (token && log.includes(token)) leaked.push("pairing token");
if (failure || leaked.length > 0) {
  if (failure) console.error(`Host log redaction check could not run: ${failure}`);
  if (leaked.length > 0) {
    console.error(`Host logged phone input at RUST_LOG=trace: ${leaked.join(", ")}`);
    console.error("Log message types, client ids, byte lengths, and timings instead of message contents.");
  }
  process.exit(1);
}
console.log(`Host logs no phone input at RUST_LOG=trace (${canaries.length + raw.length} messages checked).`);

async function waitForToken() {
  for (let attempt = 0; attempt < 80; attempt += 1) {
    try {
      const settings = JSON.parse(readFileSync(path.join(configHome, "tappad/settings.json"), "utf8"));
      const response = await fetch(`http://127.0.0.1:${PORT}/api/host-state`).catch(() => null);
      if (settings.token && response) return settings.token;
    } catch {}
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  throw new Error(`the Host did not start listening on port ${PORT}`);
}

// Connects the way the native app does: an HMAC of the pairing token bound to the Host certificate, never the
// token itself (see mobile-app/src/host-binding.ts and host/src/tls.rs).
async function bindingAuthorization(pairingToken) {
  const response = await fetch(`http://127.0.0.1:${PORT}/api/local-state`, {
    headers: { Authorization: `Bearer ${pairingToken}` },
  });
  if (!response.ok) throw new Error(`the Host refused its local state (${response.status})`);
  const { fingerprint } = (await response.json()).pairing;
  const nonce = randomBytes(16).toString("base64url");
  const proof = createHmac("sha256", pairingToken).update(`tappad-client-v1\n${fingerprint}\n${nonce}`).digest("hex");
  return `TapPad-Binding ${nonce}.${proof}`;
}

async function exercise(pairingToken) {
  const authorization = await bindingAuthorization(pairingToken);
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(`ws://127.0.0.1:${PORT}/ws`, { headers: { Authorization: authorization } });
    const timer = setTimeout(() => reject(new Error("the Host never sent ready")), 10_000);
    socket.onerror = () => reject(new Error("the WebSocket connection failed"));
    socket.onmessage = async (event) => {
      if (JSON.parse(event.data).type !== "ready") return;
      clearTimeout(timer);
      for (const message of [...canaries.map((value) => JSON.stringify(value)), ...raw]) {
        socket.send(message);
        await new Promise((done) => setTimeout(done, 80));
      }
      // Text, paste, and cmd finish in background tasks; give them time to log.
      await new Promise((done) => setTimeout(done, 1_500));
      socket.close();
      resolve();
    };
  });
}
