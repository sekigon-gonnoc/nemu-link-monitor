import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const outputPath = join(root, 'src', 'third-party-licenses.txt');
const cargoManifest = join(root, 'src-tauri', 'Cargo.toml');

function hostTarget() {
  const rustc = spawnSync('rustc', ['-vV'], { encoding: 'utf8' });
  const target = rustc.stdout?.match(/^host: (.+)$/m)?.[1];
  if (rustc.status !== 0 || !target) {
    process.stderr.write(rustc.stderr || 'Could not determine the Rust host target.\n');
    process.exit(rustc.status ?? 1);
  }
  return target;
}

function licenseFiles(packageRoot, declaredFile) {
  const paths = new Set();
  if (declaredFile) paths.add(resolve(packageRoot, declaredFile));
  let names;
  try {
    names = readdirSync(packageRoot);
  } catch {
    names = [];
  }
  for (const name of names) {
    if (/^(license|licence|copying)(?:[-_.].*)?$/i.test(name)) {
      paths.add(join(packageRoot, name));
    }
  }
  return [...paths]
    .sort()
    .flatMap((path) => {
      try {
        return [{ name: path.slice(packageRoot.length + 1), text: readFileSync(path, 'utf8').trim() }];
      } catch {
        return [];
      }
    })
    .filter((file) => file.text.length > 0);
}

function packageEntry(source, name, version, expression, sourceUrl, packageRoot, declaredFile) {
  const files = licenseFiles(packageRoot, declaredFile);
  return {
    title: `## ${name} ${version} (${source})`,
    expression: expression || 'Not specified',
    sourceUrl,
    text: files.length
      ? files.map((file) => `--- ${file.name} ---\n${file.text}`).join('\n\n')
      : '',
  };
}

const entries = [];

const npmLock = JSON.parse(readFileSync(join(root, 'package-lock.json'), 'utf8'));
for (const [key, locked] of Object.entries(npmLock.packages ?? {})) {
  if (!key.startsWith('node_modules/') || locked.dev === true) continue;
  const packageRoot = join(root, key);
  let manifest;
  try {
    manifest = JSON.parse(readFileSync(join(packageRoot, 'package.json'), 'utf8'));
  } catch {
    manifest = locked;
  }
  entries.push(packageEntry(
    'npm',
    manifest.name ?? key.slice('node_modules/'.length),
    manifest.version ?? locked.version ?? 'unknown',
    typeof manifest.license === 'string' ? manifest.license : JSON.stringify(manifest.license ?? 'Not specified'),
    `https://www.npmjs.com/package/${manifest.name ?? key.slice('node_modules/'.length)}/v/${manifest.version ?? locked.version ?? 'unknown'}`,
    packageRoot,
    manifest.licenseFile,
  ));
}

const target = process.env.TAURI_ENV_TARGET_TRIPLE || hostTarget();
const cargo = spawnSync('cargo', [
  'metadata', '--format-version=1', '--locked', '--filter-platform', target,
  '--features', 'custom-protocol', '--manifest-path', cargoManifest,
], { cwd: root, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 });
if (cargo.status !== 0) {
  process.stderr.write(cargo.stderr || 'cargo metadata failed\n');
  process.exit(cargo.status ?? 1);
}
const metadata = JSON.parse(cargo.stdout);
const packages = new Map(metadata.packages.map((pkg) => [pkg.id, pkg]));
const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
const rootId = metadata.resolve.root;
const included = new Set([rootId]);
const pending = [rootId];
while (pending.length > 0) {
  const id = pending.pop();
  const node = nodes.get(id);
  for (const dep of node?.deps ?? []) {
    const dependency = packages.get(dep.pkg);
    const normalDependency = (dep.dep_kinds ?? []).some((kind) => kind.kind === null);
    const isProcMacro = dependency?.targets.some((target) => target.kind.includes('proc-macro'));
    if (normalDependency && dependency && !isProcMacro && !included.has(dep.pkg)) {
      included.add(dep.pkg);
      pending.push(dep.pkg);
    }
  }
}

for (const id of included) {
  const pkg = packages.get(id);
  if (!pkg || pkg.source === null) continue;
  const manifestPath = pkg.manifest_path;
  entries.push(packageEntry(
    'Cargo',
    pkg.name,
    pkg.version,
    pkg.license ?? 'Not specified',
    `https://crates.io/crates/${pkg.name}/${pkg.version}`,
    dirname(manifestPath),
    pkg.license_file ? resolve(dirname(manifestPath), pkg.license_file) : undefined,
  ));
}

const textByLicense = new Map();
for (const entry of entries) {
  if (entry.text && !textByLicense.has(entry.expression)) {
    textByLicense.set(entry.expression, entry.text);
  }
}
entries.sort((a, b) => a.title.localeCompare(b.title));
const notices = entries.map(({ title, expression, sourceUrl, text }) => {
  const body = text || textByLicense.get(expression)
    || 'No license text file was included with any package using this license identifier.';
  return `${title}\nLicense: ${expression}\nSource: ${sourceUrl}\n\n${body}`;
});
writeFileSync(outputPath, `${notices.join('\n\n')}\n`);
console.log(`Wrote ${entries.length} dependency license entries to ${outputPath}`);
