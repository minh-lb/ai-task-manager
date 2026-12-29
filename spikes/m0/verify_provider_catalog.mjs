import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { OPENAI_MODELS } from "./node_modules/@earendil-works/pi-ai/dist/providers/openai.models.js";
import { ANTHROPIC_MODELS } from "./node_modules/@earendil-works/pi-ai/dist/providers/anthropic.models.js";
import { GOOGLE_MODELS } from "./node_modules/@earendil-works/pi-ai/dist/providers/google.models.js";

const rust = readFileSync(new URL("../../crates/application/src/settings.rs", import.meta.url), "utf8");
for (const [label, pinned, endpoint] of [
  ["OPENAI", OPENAI_MODELS, "https://api.openai.com/v1"],
  ["ANTHROPIC", ANTHROPIC_MODELS, "https://api.anthropic.com"],
  ["GOOGLE", GOOGLE_MODELS, "https://generativelanguage.googleapis.com/v1beta"],
]) {
  const match = rust.match(new RegExp(`const ${label}:\\s*&\\[&str\\]\\s*=\\s*&\\[([\\s\\S]*?)\\];`));
  assert.ok(match, label);
  const ids = [...match[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
  assert.ok(ids.length > 0);
  assert.equal(new Set(ids).size, ids.length);
  for (const id of ids) {
    assert.equal(pinned[id]?.id, id, `${label}/${id} is not in pinned Pi chat models`);
    assert.equal(pinned[id].baseUrl, endpoint, `${label}/${id} destination drift`);
  }
  assert.ok(rust.includes(`"${endpoint}"`));
  console.log(`PASS: ${label} ${ids.length} pinned models, ${endpoint}`);
}
