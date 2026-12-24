import { readFileSync } from "node:fs";

const files = {
  hostContract: "host/src/host_contract.rs",
  mobileProtocol: "mobile-app/src/protocol.ts",
  nativeControls: "mobile-app/src/NativeControlSurface.tsx",
};

const text = Object.fromEntries(
  Object.entries(files).map(([name, path]) => [name, readFileSync(path, "utf8")]),
);

const desktopActions = rustConstArrayActions(text.hostContract, "ACTION_IDS");
const nativeActions = [
  ...uniqueMatches(text.mobileProtocol + text.nativeControls, /action:\s*'([^']+)'/g),
  // ACTION_GROUPS rows are [label, action, done-message] tuples.
  ...uniqueMatches(text.nativeControls, /\[\s*'[^']*',\s*'([^']+)',\s*'[^']*'\s*\]/g),
];
const rustContractVersion = requiredMatch(text.hostContract, /HOST_CONTRACT_VERSION:\s*u16\s*=\s*(\d+)/, "Rust Host Contract version");
const mobileContractVersion = requiredMatch(text.mobileProtocol, /HOST_CONTRACT_VERSION\s*=\s*(\d+)/, "mobile Host Contract version");

assertNoRawShellDesktopAction(desktopActions, "Desktop host actions");

assertSubset(nativeActions, desktopActions, "native app actions", "Host Contract actions");
if (rustContractVersion !== mobileContractVersion) {
  fail(`Host Contract version mismatch: Rust=${rustContractVersion}, mobile=${mobileContractVersion}`);
}

console.log(
  `Desktop Action check passed for Host Contract v${rustContractVersion}, ${new Set(nativeActions).size} native app actions, and ${desktopActions.length} host actions.`,
);

function uniqueMatches(source, pattern) {
  return [...new Set([...source.matchAll(pattern)].map((match) => match[1]))].sort();
}

function rustConstArrayActions(source, name) {
  const match = source.match(new RegExp(`const\\s+${name}:\\s*&\\[&str\\]\\s*=\\s*&\\[([\\s\\S]*?)\\];`));
  if (!match) {
    fail(`Rust const array ${name} not found.`);
  }
  return uniqueMatches(match[1], /"([^"]+)"/g);
}

function requiredMatch(source, pattern, label) {
  const match = source.match(pattern);
  if (!match) fail(`${label} not found.`);
  return match[1];
}

function assertNoRawShellDesktopAction(actions, label) {
  if (actions.includes("raw-shell")) {
    fail(`${label} includes raw shell-command action, which is outside Desktop Actions.`);
  }
}

function assertSubset(subset, superset, subsetLabel, supersetLabel) {
  const missing = difference(subset, superset);
  if (missing.length > 0) {
    fail(`${supersetLabel} missing ${subsetLabel}: ${missing.join(", ")}`);
  }
}

function difference(left, right) {
  const rightSet = new Set(right);
  return left.filter((item) => !rightSet.has(item));
}

function fail(message) {
  console.error(message);
  process.exit(1);
}
