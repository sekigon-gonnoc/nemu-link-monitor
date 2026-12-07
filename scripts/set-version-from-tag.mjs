import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const tag = process.env.RELEASE_TAG ?? process.env.GITHUB_REF_NAME;
const version = tag?.replace(/^v/, '');
if (!version || !/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/.test(version)) {
  throw new Error(`Release tag must be a SemVer tag such as v0.1.1; got ${tag ?? '<missing>'}`);
}

function readJson(path) {
  return JSON.parse(readFileSync(join(root, path), 'utf8'));
}

function writeJson(path, value) {
  writeFileSync(join(root, path), `${JSON.stringify(value, null, 2)}\n`);
}

const packageJson = readJson('package.json');
packageJson.version = version;
writeJson('package.json', packageJson);

const packageLock = readJson('package-lock.json');
packageLock.version = version;
packageLock.packages[''].version = version;
writeJson('package-lock.json', packageLock);

const tauriConfig = readJson('src-tauri/tauri.conf.json');
tauriConfig.version = version;
writeJson('src-tauri/tauri.conf.json', tauriConfig);

const cargoTomlPath = join(root, 'src-tauri', 'Cargo.toml');
const cargoToml = readFileSync(cargoTomlPath, 'utf8');
const cargoTomlVersion = /(^\[package\][\s\S]*?^version\s*=\s*")[^"]+("\s*$)/m;
if (!cargoTomlVersion.test(cargoToml)) throw new Error('Could not find the Cargo.toml package version');
const nextCargoToml = cargoToml.replace(cargoTomlVersion, `$1${version}$2`);
writeFileSync(cargoTomlPath, nextCargoToml);

const cargoLockPath = join(root, 'src-tauri', 'Cargo.lock');
const cargoLock = readFileSync(cargoLockPath, 'utf8');
let found = 0;
const lineEnding = cargoLock.match(/\r\n|\n|\r/)?.[0] ?? '\n';
const cargoLockLines = cargoLock.split(/\r\n|\n|\r/);
for (let start = 0; start < cargoLockLines.length; start += 1) {
  if (cargoLockLines[start].trim() !== '[[package]]') continue;
  let end = start + 1;
  while (end < cargoLockLines.length && cargoLockLines[end].trim() !== '[[package]]') end += 1;
  const nameIndex = cargoLockLines.findIndex(
    (line, index) => index > start && index < end && line === 'name = "nemu-link-monitor"',
  );
  if (nameIndex === -1) continue;
  const versionIndex = cargoLockLines.findIndex(
    (line, index) => index > nameIndex && index < end && /^version = ".*"$/.test(line),
  );
  if (versionIndex === -1) continue;
  cargoLockLines[versionIndex] = `version = "${version}"`;
  found += 1;
}
if (found !== 1) throw new Error(`Expected one nemu-link-monitor Cargo.lock entry, found ${found}`);
writeFileSync(cargoLockPath, cargoLockLines.join(lineEnding));

console.log(`Set npm, Cargo, and Tauri package versions to ${version} from tag ${tag}`);
