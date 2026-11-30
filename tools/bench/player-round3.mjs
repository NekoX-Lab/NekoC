// Fresh-process encoded SDK comparisons for the third-round repository-owned probes.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFile, writeFile, mkdir } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs, phase } from './player-performance.mjs';
import { validateSdkSample, assertSdkEquivalent } from './player-sdk-paired.mjs';
import { round3Projects, round3Description, assertRound3Work } from './player-round3-projects.mjs';
const root = fileURLToPath(new URL('../../', import.meta.url));
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const median = xs => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];

async function main() {
  const options = parseArgs(process.argv.slice(2));
  if (!options) { console.log('Use --before/--after SDK binaries --out directory; --only k4-many-hot-regions --warmup 0 --frames 64 for cold JIT.'); return; }
  const cases = await round3Projects();
  for (const name of options.only) if (!Object.hasOwn(cases, name)) throw Error(`Unknown round3 case ${name}`);
  if (options.only.includes('k4-many-hot-regions') && options.warmup !== 0) throw Error('Cold JIT probe requires --warmup 0; use a separate invocation');
  const selected = Object.entries(cases).filter(([name]) => options.only.length ? options.only.includes(name) : name !== 'k4-many-hot-regions' || options.warmup === 0);
  if (selected.some(([name]) => name === 'k4-visibility-targets') && options.frames + options.warmup > 10000) throw Error('Visibility probe supports at most 10000 total frames');
  const binaries = Object.fromEntries(await Promise.all(['before', 'after'].map(async version => [version, { path: options[version], sha256: sha(await readFile(options[version])) }])));
  await Promise.all(['inputs', 'raw'].map(dir => mkdir(path.join(options.out, dir), { recursive: true })));
  const report = { schema: 'nekoc-round3-sdk-paired-v1', options, binaries,
    host: { os: process.platform, arch: process.arch, cpu: os.cpus()[0]?.model, node: process.version },
    scope: 'Player::frame with fixed virtual clock and seed1. Diagnostics excluded from timing. All normalized wire values and drawing bytes, work/final state and workload-specific oracles must match. Cold JIT includes native promotion/compilation only with zero warmup.',
    excluded: selected.length === Object.keys(cases).length ? [] : Object.keys(cases).filter(name => !selected.some(([n]) => n === name)), results: [] };
  const save = () => writeFile(path.join(options.out, 'results.json'), JSON.stringify(report, null, 2) + '\n');
  const env = { ...process.env }; delete env.NEKOC_JIT; delete env.NEKOC_JIT_TIMING;
  await save();
  try {
    for (const [name, project] of selected) {
      const input = path.join(options.out, 'inputs', name + (name.startsWith('kn-') ? '.json' : '.bcm'));
      await writeFile(input, JSON.stringify(project)); const inputHash = sha(await readFile(input));
      for (const tier of ['jit', 'interpreter']) {
        const row = { name, tier, description: round3Description(name), input_sha256: inputHash, pairs: [] }; report.results.push(row);
        let expected;
        for (let round = 0; round < options.rounds; round++) {
          const pair = { order: round % 2 ? ['after', 'before'] : ['before', 'after'] }; row.pairs.push(pair);
          for (const version of pair.order) {
            if (sha(await readFile(input)) !== inputHash) throw Error('Round3 input changed');
            const args = [input, '--frames', String(options.frames), '--warmup', String(options.warmup), ...(tier === 'interpreter' ? ['--interpreter'] : [])];
            const raw = path.join(options.out, 'raw', `${name}-${tier}-${round + 1}-${version}.json`);
            const run = spawnSync(binaries[version].path, args, { cwd: root, env, encoding: 'utf8', timeout: 120000, maxBuffer: 64 * 1024 * 1024 });
            await writeFile(raw, run.stdout ?? ''); if (run.stderr) await writeFile(raw + '.stderr', run.stderr);
            if (run.error || run.status !== 0) throw Error(`${name}/${tier}/${version}: ${run.error?.message ?? run.stderr}`);
            const sample = JSON.parse(run.stdout), state = validateSdkSample(sample, input, { ...options, interpreter: tier === 'interpreter' });
            assertRound3Work(name, sample);
            if (expected) assertSdkEquivalent(expected, state); else expected = state;
            pair[version] = { raw, semantic_sha256: sha(JSON.stringify(state)), measured: phase(sample.frame_ms), warmup: phase(sample.warmup_ms) };
            await save();
          }
          pair.equal = true;
        }
        row.equal = true;
        row.before_ms = median(row.pairs.map(p => p.before.measured.total_ms));
        row.after_ms = median(row.pairs.map(p => p.after.measured.total_ms));
        row.speedup = row.before_ms / row.after_ms;
        console.log(`${name} ${tier}: ${row.before_ms.toFixed(3)} -> ${row.after_ms.toFixed(3)} ms (${row.speedup.toFixed(3)}x)`);
        await save();
      }
      if (sha(await readFile(input)) !== inputHash) throw Error('Round3 input changed');
    }
    for (const binary of Object.values(binaries)) if (sha(await readFile(binary.path)) !== binary.sha256) throw Error('Round3 binary changed');
    report.complete = true; await save();
  } catch (error) { report.complete = false; report.error = String(error.stack ?? error); await save(); throw error; }
}
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main().catch(error => { console.error(error); process.exitCode = 1; });
