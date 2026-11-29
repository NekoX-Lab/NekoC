// Fresh-process comparison of the actual encoded Player::frame SDK path.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFile, writeFile, mkdir } from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { isDeepStrictEqual } from 'node:util';
import { parseArgs, phase, projects } from './player-performance.mjs';
import { workspace } from '../compat/k4-scheduling-fixtures.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const median = values => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];

export function validateSdkSample(sample, input, options) {
  if (sample.schema !== 'nekoc-player-sdk-perf-v1' || sample.input !== input || sample.seed !== 1 || sample.deterministic !== true ||
      sample.frames !== options.frames || sample.warmup !== options.warmup || sample.interpreter !== options.interpreter ||
      !Array.isArray(sample.frame_ms) || sample.frame_ms.length !== options.frames ||
      !Array.isArray(sample.warmup_ms) || sample.warmup_ms.length !== options.warmup ||
      [...sample.frame_ms, ...sample.warmup_ms].some(n => !Number.isFinite(n) || n < 0) ||
      ![sample.instructions, sample.pen_lines, sample.active_frames].every(n => Number.isSafeInteger(n) && n >= 0) ||
      sample.active_frames !== options.frames || !/^[0-9a-f]{64}$/.test(sample.normalized_wire_sha256) ||
      !sample.final_state || typeof sample.final_state !== 'object') throw Error('Invalid SDK sample');
  // encoded_bytes includes variable execute_us digits/padding. The Rust digest
  // removes only execute_us and retains every other metadata/drawing byte.
  return { instructions: sample.instructions, pen_lines: sample.pen_lines, active_frames: sample.active_frames,
    normalized_wire_sha256: sample.normalized_wire_sha256, final_state: sample.final_state };
}

export function assertSdkEquivalent(expected, actual) {
  if (!isDeepStrictEqual(expected, actual)) throw Error('SDK state/wire mismatch');
}

export async function sdkProjects() {
  const cases = await projects();
  const actor = structuredClone(cases.numeric);
  actor.project_name = 'NekoC numeric actor-variable reads';
  actor.variables.log.is_global = false;
  const schema = JSON.parse(await readFile(new URL('../../docs/kitten4-block-schema.json', import.meta.url), 'utf8')).blocks;
  const b = (type, fields = {}, inputs = {}, statements = {}) => ({ id: '', type, fields, inputs, statements });
  const n = value => b('math_number', { NUM: String(value) });
  const get = () => b('variables_get', { VAR: 'log' });
  const math = (op, a, c) => b('math_arithmetic', { OP: op }, { A: a, B: c });
  const value = math('ADD', math('MINUS', math('ADD', get(), get()), get()), n(1));
  const start = b('start_on_click');
  start.next = b('repeat_forever', {}, {}, { DO: b('warp', {}, {}, {
    DO: b('repeat_n_times', {}, { times: n(4000) }, { DO: b('variables_set', { VAR: 'log' }, { VALUE: value }) }),
  }) });
  Object.values(actor.theatre.actors)[0].block_data_json = workspace([start], schema);
  cases['actor-private'] = actor;

  const blank = JSON.parse(await readFile(new URL('../../samples/kitten-n-0.27.4.bcmkn', import.meta.url), 'utf8'));
  const lines = structuredClone(blank), move = b('self_move_to', {}, { x: n(100), y: n(100) });
  move.next = b('self_move_to', {}, { x: n(-100), y: n(-100) });
  Object.values(lines.actors.actorsDict)[0].nekoBlockJsonList = [{ type: 'on_running_group_activated', next: {
    type: 'self_pen_down', next: b('repeat_forever', {}, {}, { DO: b('warp', {}, {}, {
      DO: b('repeat_n_times', {}, { times: n(29000) }, { DO: move }),
    }) }),
  } }];
  lines.projectName = 'NekoC SDK 58000-line frame';
  cases['kn-lines-heavy'] = lines;

  const actors = structuredClone(blank), template = Object.values(actors.actors.actorsDict)[0];
  actors.actors.actorsDict = {};
  const scene = actors.scenes.scenesDict[actors.scenes.currentSceneId];
  scene.actorIds = [];
  actors.variables.variablesDict['header-tick'] = {
    id: 'header-tick', name: 'header-tick', value: 0, type: 'any', isGlobal: true,
    currentEntityId: template.id, visible: false, position: { x: 0, y: 0 },
  };
  for (let i = 0; i < 32; i++) {
    const id = `header-actor-${i}`, sprite = structuredClone(template);
    sprite.id = id;
    const tick = b('change_variables', { variable: 'header-tick' }, { value: n(1) });
    tick.next = b('self_move_to', {}, { x: b('variables_get', { variable: 'header-tick' }), y: n(i) });
    sprite.nekoBlockJsonList = [{ type: 'on_running_group_activated', next: b('repeat_forever', {}, {}, { DO: tick }) }];
    actors.actors.actorsDict[id] = sprite; scene.actorIds.push(id);
  }
  actors.projectName = 'NekoC SDK dirty sprite metadata';
  cases['kn-header-heavy'] = actors;
  return cases;
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  if (!options) { console.log('Use --before/--after encoded SDK benchmark executables, --out, optional --rounds/--frames/--warmup/--only'); return; }
  const cases = await sdkProjects();
  for (const name of options.only) if (!Object.hasOwn(cases, name)) throw Error(`Unknown case ${name}`);
  const binaries = Object.fromEntries(await Promise.all(['before', 'after'].map(async name => [name, { path: options[name], sha256: sha(await readFile(options[name])) }])));
  await Promise.all(['inputs', 'raw'].map(dir => mkdir(path.join(options.out, dir), { recursive: true })));
  const report = { schema: 'nekoc-player-sdk-paired-v1', options, binaries,
    host: { os: process.platform, arch: process.arch, cpu: os.cpus()[0]?.model, node: process.version },
    scope: 'Encoded Player::frame. Each process uses virtual clock/seed1. Equality includes every normalized wire metadata field and all drawing bytes across warmup+measurement, work counts and final JSON state.', results: [] };
  const save = () => writeFile(path.join(options.out, 'results.json'), JSON.stringify(report, null, 2) + '\n');
  await save();
  const env = { ...process.env }; delete env.NEKOC_JIT; delete env.NEKOC_JIT_TIMING;
  try {
    for (const [name, project] of Object.entries(cases)) {
      if (options.only.length && !options.only.includes(name)) continue;
      const input = path.join(options.out, 'inputs', `${name}.${name.startsWith('kn-') ? 'json' : 'bcm'}`), bytes = JSON.stringify(project);
      await writeFile(input, bytes); const inputHash = sha(bytes);
      for (const tier of ['jit', 'interpreter']) {
        const result = { name, tier, input_sha256: inputHash, pairs: [] }; report.results.push(result);
        let expected;
        for (let round = 0; round < options.rounds; round++) {
          const pair = { order: round % 2 ? ['after', 'before'] : ['before', 'after'] }; result.pairs.push(pair);
          for (const version of pair.order) {
            if (sha(await readFile(input)) !== inputHash) throw Error('SDK input changed');
            const args = [input, '--frames', String(options.frames), '--warmup', String(options.warmup), ...(tier === 'interpreter' ? ['--interpreter'] : [])];
            const raw = path.join(options.out, 'raw', `${name}-${tier}-${round + 1}-${version}.json`);
            const run = spawnSync(binaries[version].path, args, { cwd: root, env, encoding: 'utf8', timeout: 120000, maxBuffer: 64 * 1024 * 1024 });
            await writeFile(raw, run.stdout ?? '');
            if (run.stderr) await writeFile(raw + '.stderr', run.stderr);
            if (run.error || run.status !== 0) throw Error(`${name}/${tier}/${version}: ${run.error?.message ?? run.stderr}`);
            const sample = JSON.parse(run.stdout), state = validateSdkSample(sample, input, { ...options, interpreter: tier === 'interpreter' });
            if (expected) assertSdkEquivalent(expected, state);
            expected ??= state;
            pair[version] = { raw, semantic_sha256: sha(JSON.stringify(state)), measured: phase(sample.frame_ms), warmup: phase(sample.warmup_ms) };
            await save();
          }
          pair.equal = true;
        }
        result.equal = true;
        result.before_ms = median(result.pairs.map(p => p.before.measured.total_ms));
        result.after_ms = median(result.pairs.map(p => p.after.measured.total_ms));
        result.speedup = result.before_ms / result.after_ms;
        console.log(`${name} ${tier}: ${result.before_ms.toFixed(3)} -> ${result.after_ms.toFixed(3)} ms (${result.speedup.toFixed(3)}x)`);
        await save();
      }
      if (sha(await readFile(input)) !== inputHash) throw Error('SDK input changed');
    }
    for (const binary of Object.values(binaries)) if (sha(await readFile(binary.path)) !== binary.sha256) throw Error('SDK binary changed');
    report.complete = true; await save();
  } catch (error) { report.error = String(error.stack || error); report.complete = false; await save(); throw error; }
}
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main().catch(error => { console.error(error); process.exitCode = 1; });
