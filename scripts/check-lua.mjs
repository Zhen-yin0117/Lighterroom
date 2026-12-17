// Parses every .lua file in the plug-in as Lua 5.1 (Lightroom Classic's
// runtime) and flags undeclared globals that are not SDK globals.
// Run: npm run check:lua (from apps/desktop).
import { readdirSync, readFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";

const require = createRequire(join(dirname(fileURLToPath(import.meta.url)), "../apps/desktop/package.json"));
const luaparse = require("luaparse");

const pluginDir = join(dirname(fileURLToPath(import.meta.url)), "../plugin/LighterRoom.lrplugin");

// Globals Lightroom Classic provides to plug-ins, plus Lua 5.1 builtins we use.
const ALLOWED = new Set([
  "import", "require", "LOC", "_PLUGIN", "MAC_ENV", "WIN_ENV",
  "string", "table", "math", "os", "io", "pairs", "ipairs", "pcall", "error", "type",
  "tostring", "tonumber", "select", "setmetatable", "getmetatable", "next",
]);

let failed = false;
for (const file of readdirSync(pluginDir).filter((f) => f.endsWith(".lua"))) {
  const src = readFileSync(join(pluginDir, file), "utf8");
  let ast;
  try {
    ast = luaparse.parse(src, { luaVersion: "5.1", scope: true, locations: true });
  } catch (e) {
    console.error(`✗ ${file}: ${e.message}`);
    failed = true;
    continue;
  }
  const bad = new Set();
  (function walk(node) {
    if (!node || typeof node !== "object") return;
    if (Array.isArray(node)) return node.forEach(walk);
    if (node.type === "Identifier" && node.isLocal === false && !ALLOWED.has(node.name)) {
      bad.add(`${node.name} (line ${node.loc.start.line})`);
    }
    for (const k of Object.keys(node)) if (k !== "loc") walk(node[k]);
  })(ast);
  if (bad.size) {
    console.error(`✗ ${file}: unexpected globals: ${[...bad].join(", ")}`);
    failed = true;
  } else {
    console.log(`✓ ${file}`);
  }
}
process.exit(failed ? 1 : 0);
