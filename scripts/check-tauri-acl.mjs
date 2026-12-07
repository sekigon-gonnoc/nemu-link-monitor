import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const sourcePath = fileURLToPath(new URL('../src/', import.meta.url));
const handlerPath = fileURLToPath(new URL('../src-tauri/src/main.rs', import.meta.url));
const buildPath = fileURLToPath(new URL('../src-tauri/build.rs', import.meta.url));
const monitorCapabilityPath = fileURLToPath(new URL('../src-tauri/capabilities/monitor.json', import.meta.url));
const studioCapabilityPath = fileURLToPath(new URL('../src-tauri/capabilities/studio.json', import.meta.url));

function sourceFiles(directory) {
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const path = join(directory, entry.name);
    return entry.isDirectory() ? sourceFiles(path) : /\.(svelte|ts)$/.test(entry.name) ? [path] : [];
  });
}

function assert(condition, message) {
  if (!condition) {
    console.error(`Tauri ACL check failed: ${message}`);
    process.exitCode = 1;
  }
}

const invokes = new Set();
for (const file of sourceFiles(sourcePath)) {
  const source = readFileSync(file, 'utf8');
  for (const match of source.matchAll(/\binvoke(?:<[^>]*>)?\(\s*['"]([^'"]+)['"]/gs)) {
    invokes.add(match[1]);
  }
}

const handlerSource = readFileSync(handlerPath, 'utf8');
const handlerBlock = handlerSource.match(/tauri::generate_handler!\s*\[([\s\S]*?)\]/)?.[1];
assert(handlerBlock, 'could not find tauri::generate_handler! command list');
const handlers = new Set((handlerBlock ?? '').split(',').map((item) => item.trim().split('::').at(-1)).filter(Boolean));

const buildSource = readFileSync(buildPath, 'utf8');
const buildBlock = buildSource.match(/\.commands\(&\[([\s\S]*?)\]\)/)?.[1];
assert(buildBlock, 'could not find tauri-build command list');
const buildCommands = new Set([...((buildBlock ?? '').matchAll(/"([a-z_]+)"/g))].map((match) => match[1]));

const monitorPermissions = new Set(JSON.parse(readFileSync(monitorCapabilityPath, 'utf8')).permissions);
const studioPermissions = new Set(JSON.parse(readFileSync(studioCapabilityPath, 'utf8')).permissions);
const allPermissions = new Set([...monitorPermissions, ...studioPermissions]);

for (const command of handlers) {
  assert(buildCommands.has(command), `${command} is missing from tauri_build command list`);
  const permission = `allow-${command.replaceAll('_', '-')}`;
  assert(allPermissions.has(permission), `${command} is missing ${permission} from all capabilities`);
}
for (const command of buildCommands) {
  assert(handlers.has(command), `${command} is in the Tauri build list but missing from generate_handler!`);
}
for (const command of invokes) {
  assert(handlers.has(command), `${command} is invoked by the Monitor frontend but missing from generate_handler!`);
  assert(buildCommands.has(command), `${command} is invoked by the Monitor frontend but missing from tauri_build command list`);
  assert(monitorPermissions.has(`allow-${command.replaceAll('_', '-')}`), `${command} is missing its allow permission in monitor.json`);
}

if (process.exitCode !== 1) {
  console.log(`Tauri ACL check passed for ${invokes.size} frontend commands and ${handlers.size} registered commands.`);
}
