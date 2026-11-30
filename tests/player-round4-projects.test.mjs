import assert from 'node:assert/strict';
import test from 'node:test';
import { spawnSync } from 'node:child_process';
import { mkdtemp, writeFile, rm } from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import { validateSdkSample, assertSdkEquivalent } from '../tools/bench/player-sdk-paired.mjs';
import { round4Projects, round4ExpectedState, round4Description, assertRound4Work, ROUND4, ROUND4_NAMES, ROUND4_ORIGINS, ROUND4_CONTROLLER, ROUND4_SCENE } from '../tools/bench/player-round4-projects.mjs';

function nodes(project) {
  const found = [];
  function visit(value) {
    if (!value || typeof value !== 'object') return;
    if (value.type) found.push(value);
    for (const child of Object.values(value)) visit(child);
  }
  for (const owner of project.compile_result) for (const root of Object.values(owner.compiled_block_map)) visit(root);
  return found;
}

test('round4 projects fix the same original population and actual split/dispose or eviction operations', async () => {
  const cases = await round4Projects();
  assert.deepEqual(cases, await round4Projects());
  assert.deepEqual(Object.keys(cases), ROUND4_NAMES);
  for (const [name, project] of Object.entries(cases)) {
    assert.ok(round4Description(name).length > 40);
    const ids = [ROUND4_CONTROLLER, ...ROUND4_ORIGINS];
    assert.deepEqual(Object.keys(project.theatre.actors), ids);
    assert.deepEqual(project.theatre.scenes[ROUND4_SCENE].actors, ids);
    assert.deepEqual(project.theatre.groups['round4-group'].actors, ids);
    assert.equal(project.compile_result.length, ids.length);
    assert.ok(Object.values(project.theatre.actors).every(actor => !Object.hasOwn(actor, 'block_data_json')));
    const all = nodes(project);
    assert.equal(all.filter(node => node.type === 'dispose').length, ROUND4.origins);
    assert.equal(all.filter(node => node.type === 'controls_if_no_else' && node.conditions[0].type === 'logic_compare' && node.conditions[0].params.OP === 'GT').length, ROUND4.origins);
    const creators = all.filter(node => node.type === (name === 'k4-clone-512-eviction' ? 'mirror' : 'clone'));
    assert.equal(creators.length, name === 'k4-clone-many-origins' ? ROUND4.origins : 1);
    assert.ok(creators.every(node => ROUND4_ORIGINS.includes(node.params.sprite)));
    const controller = Object.values(project.compile_result[0].compiled_block_map)[0];
    assert.equal(controller.next_block.type, 'repeat_forever');
    assert.equal(controller.next_block.child_block[0].type, 'warp');
    const repetitions = all.filter(node => node.type === 'repeat_n_times');
    assert.equal(repetitions.reduce((sum, node) => sum + node.params.times.params.NUM, 0), ROUND4.creations);
    assert.ok(ROUND4.creations <= 256);
    assert.ok(!all.some(node => ['self_change_layer', 'set_top', 'self_move', 'self_move_to'].includes(node.type)));
  }
});

test('round4 arithmetic oracles prove creation, deferred deletion and oldest eviction at exact frame boundaries', () => {
  const single = round4ExpectedState('k4-clone-single-origin', 6);
  assert.deepEqual(single.variables, { tick: 6, created: 768, started: 640, disposals: 640, clone_index_sum: 205120, live: 256 });
  assert.equal(Object.keys(single.actors).length, 33 + 256);
  // JSON fixture emission canonicalizes this source coordinate before import.
  assert.equal(Object.is(single.actors[ROUND4_ORIGINS[0]].y, -0), false);
  assert.ok(single.actors[`${ROUND4_ORIGINS[0]}#513`]);
  assert.ok(single.actors[`${ROUND4_ORIGINS[0]}#768`]);
  assert.ok(!single.actors[`${ROUND4_ORIGINS[0]}#512`]);
  const many = round4ExpectedState('k4-clone-many-origins', 6);
  assert.equal(many.variables.clone_index_sum, 6720);
  assert.equal(many.variables.disposals, 640);
  assert.ok(many.actors[`${ROUND4_ORIGINS[0]}#513`]);
  assert.ok(many.actors[`${ROUND4_ORIGINS[31]}#768`]);
  for (const origin of ROUND4_ORIGINS) assert.equal(Object.values(many.actors).filter(actor => actor.prototype_id === origin && actor.id !== origin).length, 8);
  const evict = round4ExpectedState('k4-clone-512-eviction', 6);
  assert.deepEqual(evict.variables, { tick: 6, created: 768, started: 0, disposals: 0, clone_index_sum: 0, live: 512 });
  assert.ok(evict.actors[`${ROUND4_ORIGINS[0]}#257`]);
  assert.ok(!evict.actors[`${ROUND4_ORIGINS[0]}#256`]);
  assert.ok(evict.actors[`${ROUND4_ORIGINS[0]}#768`]);
  assert.equal(Object.keys(round4ExpectedState('k4-clone-many-origins', 1).actors).length, 33 + 128);
  assert.equal(Object.keys(round4ExpectedState('k4-clone-many-origins', 2).actors).length, 33 + 256);
});

test('round4 oracle rejects no work, missing originals, stale clones and wrong deletion counts', () => {
  const sample = { frames: 2, warmup: 4, active_frames: 2, pen_lines: 0,
    instructions: 2 * ROUND4.creations * 2, final_state: round4ExpectedState('k4-clone-many-origins', 6) };
  assert.doesNotThrow(() => assertRound4Work('k4-clone-many-origins', sample));
  for (const mutate of [
    s => { s.active_frames = 1; }, s => { s.instructions = 0; }, s => { s.warmup = 0; },
    s => { delete s.final_state.actors[ROUND4_ORIGINS[1]]; },
    s => { s.final_state.variables.disposals--; },
    s => { s.final_state.actors['stale#1'] = s.final_state.actors[ROUND4_ORIGINS[0]]; },
    s => { s.final_state.actors[`${ROUND4_ORIGINS[0]}#513`].prototype_id = ROUND4_ORIGINS[1]; },
  ]) { const bad = structuredClone(sample); mutate(bad); assert.throws(() => assertRound4Work('k4-clone-many-origins', bad)); }
});

// Explicitly opt in to an archived SDK; no timing threshold is asserted.
test('optional SDK smoke validates active clone lifecycle, full wire and all final state', { skip: !process.env.NEKOC_ROUND4_SDK }, async () => {
  const directory = await mkdtemp(path.join(os.tmpdir(), 'nekoc-round4-'));
  try {
    for (const [name, project] of Object.entries(await round4Projects())) {
      const input = path.join(directory, name + '.bcm'); await writeFile(input, JSON.stringify(project));
      let expected;
      for (const interpreter of [false, true]) {
        const run = spawnSync(process.env.NEKOC_ROUND4_SDK, [input, '--frames', '3', '--warmup', '4', ...(interpreter ? ['--interpreter'] : [])], { encoding: 'utf8', timeout: 120000, maxBuffer: 64 * 1024 * 1024 });
        assert.equal(run.status, 0, `${name}: ${run.error?.message ?? run.stderr}`);
        const sample = JSON.parse(run.stdout), state = validateSdkSample(sample, input, { frames: 3, warmup: 4, interpreter });
        assertRound4Work(name, sample);
        if (expected) assertSdkEquivalent(expected, state); else expected = state;
      }
    }
  } finally {
    assert.equal(path.dirname(path.resolve(directory)), path.resolve(os.tmpdir()));
    assert.ok(path.basename(directory).startsWith('nekoc-round4-'));
    await rm(directory, { recursive: true, force: true });
  }
});
