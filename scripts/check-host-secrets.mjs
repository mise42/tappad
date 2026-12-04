// Fails when Host code could leak user input or credentials: a log macro or a
// child-process argument that names a sensitive value. Lengths and emptiness
// checks (`text.len()`, `password.is_empty()`) are allowed.
import { readFileSync, readdirSync } from "node:fs";
import path from "node:path";

const SENSITIVE =
  /^(token|password|passwd|secret|credential|credentials|value|text|payload|raw|frame|body|clipboard|message|msg|effect|request|binding)$/i;
const SAFE_SUFFIX = /^\s*\.\s*(len\(\)|is_empty\(\)|chars\(\)\s*\.\s*count\(\))/;
const SINKS = [
  { name: "log", pattern: /\b(?:log::)?(?:trace|debug|info|warn|error)!\s*\(/g },
  { name: "eprintln", pattern: /\beprint(?:ln)?!\s*\(/g },
  { name: "process argument", pattern: /\.(?:arg|args|env)\s*\(|\bCommand::new\s*\(/g },
];

const failures = [];
for (const file of rustFiles("host/src")) {
  const source = stripComments(readFileSync(file, "utf8"));
  for (const sink of SINKS) {
    for (const match of source.matchAll(sink.pattern)) {
      const start = match.index + match[0].length;
      const body = balanced(source, start);
      for (const name of sensitiveNames(body)) {
        const line = source.slice(0, match.index).split("\n").length;
        failures.push(`${file}:${line}: ${sink.name} uses \`${name}\``);
      }
    }
  }
}

if (failures.length > 0) {
  console.error("Host code must not log or pass user input or credentials to child processes:");
  for (const failure of failures) console.error(`- ${failure}`);
  console.error("Log metadata (lengths, durations, exit status, client ids) instead.");
  process.exit(1);
}
console.log("Host logs and child-process arguments name no user input or credentials.");

function rustFiles(dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) return rustFiles(full);
    return entry.name.endsWith(".rs") ? [full] : [];
  });
}

function stripComments(source) {
  // Test modules may assert on fixture secrets; only production code is checked.
  const withoutTests = source
    .replace(/#\[cfg\(test\)\]\s*mod\s+tests\s*\{[\s\S]*$/, "")
    // Raw strings hold Omarchy shell snippets with quotes; char literals may be '"'.
    .replace(/r(#+)"[\s\S]*?"\1/g, '""')
    .replace(/'(?:\\.|[^'\\])'/g, "' '");
  let output = "";
  let inString = false;
  for (let index = 0; index < withoutTests.length; index += 1) {
    const char = withoutTests[index];
    if (inString) {
      if (char === "\\") {
        output += char + (withoutTests[index + 1] ?? "");
        index += 1;
        continue;
      }
      if (char === '"') inString = false;
    } else if (char === '"') {
      inString = true;
    } else if (char === "/" && withoutTests[index + 1] === "/") {
      const end = withoutTests.indexOf("\n", index);
      index = (end === -1 ? withoutTests.length : end) - 1;
      continue;
    }
    output += char;
  }
  return output;
}

function balanced(source, start) {
  let depth = 1;
  let index = start;
  let inString = false;
  while (index < source.length && depth > 0) {
    const char = source[index];
    if (inString) {
      if (char === "\\") index += 1;
      else if (char === '"') inString = false;
    } else if (char === '"') inString = true;
    else if (char === "(") depth += 1;
    else if (char === ")") depth -= 1;
    index += 1;
  }
  return source.slice(start, index - 1);
}

function sensitiveNames(body) {
  const names = [];
  // Inline format placeholders, such as {token} or {value:?}.
  for (const literal of body.matchAll(/r#*"(?:[^"\\]|\\.)*"#*|"(?:[^"\\]|\\.)*"/g)) {
    for (const placeholder of literal[0].matchAll(/\{([A-Za-z_][A-Za-z0-9_.]*)[^}]*\}/g)) {
      for (const part of placeholder[1].split(".")) if (SENSITIVE.test(part)) names.push(part);
    }
  }
  // Expressions outside string literals, such as `, value)` or `.arg(&token)`.
  const code = body.replace(/r#*"(?:[^"\\]|\\.)*"#*|"(?:[^"\\]|\\.)*"/g, '""');
  for (const identifier of code.matchAll(/[A-Za-z_][A-Za-z0-9_]*/g)) {
    const rest = code.slice(identifier.index + identifier[0].length);
    if (SENSITIVE.test(identifier[0]) && !SAFE_SUFFIX.test(rest)) names.push(identifier[0]);
  }
  return names;
}
