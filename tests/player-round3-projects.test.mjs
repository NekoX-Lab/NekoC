import assert from 'node:assert/strict';
import test from 'node:test';
import { spawnSync } from 'node:child_process';
import { mkdtemp, writeFile, rm } from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import { round3Projects, round3Description, assertRound3Work, ROUND3, INDEX_TEXT, INDEX_NEEDLE, COPY_ITEMS } from '../tools/bench/player-round3-projects.mjs';

function nodes(project) {
  const roots = project.compile_result?.flatMap(owner => Object.values(owner.compiled_block_map)) ?? Object.values(project.actors.actorsDict)[0].nekoBlockJsonList;
  const found = [];
  function visit(value) { if (!value || typeof value !== 'object') return; if (value.type) found.push(value); for (const child of Object.values(value)) visit(child); }
  roots.forEach(visit); return found;
}
test('round3 probes are deterministic and contain the intended live operations', async () => {
  const cases = await round3Projects(); assert.deepEqual(cases, await round3Projects());
  assert.deepEqual(Object.keys(cases), ['k4-text-index', 'k4-scalar-length', 'kn-list-copy', 'kn-list-text', 'k4-visibility-targets', 'k4-many-hot-regions']);
  for (const name of Object.keys(cases)) assert.ok(round3Description(name).length > 20);
  assert.equal(nodes(cases['k4-text-index']).filter(n => n.type === 'text_indexOf').length, 3);
  assert.equal(nodes(cases['k4-scalar-length']).filter(n => n.type === 'text_length').length, 2);
  assert.ok(nodes(cases['kn-list-copy']).some(n => n.type === 'list_copy'));
  assert.ok(nodes(cases['kn-list-text']).some(n => n.type === 'text_length' && n.inputs.text.type === 'pure_list_get'));
  const visibilityNodes = nodes(cases['k4-visibility-targets']);
  const fades = visibilityNodes.filter(n => n.type === 'set_entity_show_hide');
  assert.equal(fades.length, ROUND3.fades);
  assert.ok(fades.every(n => n.params.type === 'grad_hide' && n.params.sprite === 'g' && n.params.time.params.NUM === 10000));
  assert.ok(visibilityNodes.some(n => n.type === 'get_3' && n.params.attribute === '8' && n.params.sprite === 'visibility-target-0'));
  assert.equal(Object.values(cases['k4-visibility-targets'].theatre.groups)[0].actors.length, ROUND3.actors);
  assert.equal(nodes(cases['k4-many-hot-regions']).filter(n => n.type === 'start_on_click').length, ROUND3.scripts);
});

test('round3 workload oracles reject inactive, no-work, wrong-result and missing-copy samples', () => {
  const sample = { frames: 2, warmup: 1, active_frames: 2, pen_lines: 0, instructions: ROUND3.textRepeats * 3 * 2,
    final_state: { frame: 3, variables: { tick: 3, haystack: INDEX_TEXT, needle: INDEX_NEEDLE, missing: INDEX_NEEDLE + '!',
      first: INDEX_TEXT.indexOf(INDEX_NEEDLE) + 1, last: INDEX_TEXT.lastIndexOf(INDEX_NEEDLE) + 1, miss: 0 } } };
  assert.doesNotThrow(() => assertRound3Work('k4-text-index', sample));
  for (const mutate of [s => { s.active_frames = 1; }, s => { s.instructions = 1; }, s => { s.final_state.variables.miss = 1; }, s => { s.final_state.variables.tick = 0; }]) {
    const bad = structuredClone(sample); mutate(bad); assert.throws(() => assertRound3Work('k4-text-index', bad));
  }
  const copy = { frames: 1, warmup: 0, active_frames: 1, pen_lines: 0, instructions: ROUND3.listCopies,
    final_state: { frame: 1, variables: { tick: 1, source: [...COPY_ITEMS], copy: [...COPY_ITEMS], length: COPY_ITEMS.length } } };
  assert.doesNotThrow(() => assertRound3Work('kn-list-copy', copy));
  copy.final_state.variables.copy = []; assert.throws(() => assertRound3Work('kn-list-copy', copy));
});

test('optional SDK smoke proves each generated project stays active and changes its expected state', {
  skip: !process.env.NEKOC_ROUND3_SDK,
}, async () => {
  const directory = await mkdtemp(path.join(os.tmpdir(), 'nekoc-round3-'));
  try {
    for (const [name, project] of Object.entries(await round3Projects())) {
      const input = path.join(directory, name + (name.startsWith('kn-') ? '.json' : '.bcm'));
      await writeFile(input, JSON.stringify(project));
      for (const interpreted of [false, true]) {
        const run = spawnSync(process.env.NEKOC_ROUND3_SDK, [input, '--frames', '3', '--warmup', '1', ...(interpreted ? ['--interpreter'] : [])], { encoding: 'utf8', timeout: 120000, maxBuffer: 64 * 1024 * 1024 });
        assert.equal(run.status, 0, `${name}: ${run.error?.message ?? run.stderr}`);
        assertRound3Work(name, JSON.parse(run.stdout));
      }
    }
  } finally {
    assert.equal(path.dirname(path.resolve(directory)), path.resolve(os.tmpdir()));
    assert.ok(path.basename(directory).startsWith('nekoc-round3-'));
    await rm(directory, { recursive: true, force: true });
  }
});
