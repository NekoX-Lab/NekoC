import assert from 'node:assert/strict';
import test from 'node:test';
import { assertSdkEquivalent, sdkProjects, validateSdkSample } from '../tools/bench/player-sdk-paired.mjs';

const options = { frames: 2, warmup: 1, interpreter: false };
const sample = () => ({ schema: 'nekoc-player-sdk-perf-v1', input: 'probe.json', seed: 1,
  deterministic: true, frames: 2, warmup: 1, interpreter: false,
  frame_ms: [1, 2], warmup_ms: [5], instructions: 100, pen_lines: 9, active_frames: 2,
  normalized_wire_sha256: 'a'.repeat(64), final_state: { variables: { score: 10 } }, encoded_bytes: 200 });

test('SDK measurements require complete samples from the requested execution tier', () => {
  assert.doesNotThrow(() => validateSdkSample(sample(), 'probe.json', options));
  for (const mutate of [s => { s.interpreter = true; }, s => { s.seed = 2; },
    s => { s.frame_ms.pop(); }, s => { s.warmup_ms[0] = Infinity; },
    s => { s.active_frames = 3; }, s => { s.active_frames = 1; }, s => { s.instructions = -1; },
    s => { s.normalized_wire_sha256 = 'bad'; }, s => { delete s.final_state; },
    s => { s.input = 'other.json'; }, s => { s.deterministic = false; }, s => { s.deterministic = 1; }]) {
    const invalid = sample(); mutate(invalid);
    assert.throws(() => validateSdkSample(invalid, 'probe.json', options), /Invalid SDK sample/);
  }
});

test('SDK comparisons retain wire, work and final state while excluding timings and padded byte counts', () => {
  const expected = validateSdkSample(sample(), 'probe.json', options);
  const faster = sample(); faster.frame_ms = [0.1, 0.2]; faster.encoded_bytes = 192;
  assert.doesNotThrow(() => assertSdkEquivalent(expected, validateSdkSample(faster, 'probe.json', options)));
  for (const mutate of [s => { s.normalized_wire_sha256 = 'b'.repeat(64); },
    s => { s.instructions++; }, s => { s.pen_lines++; },
    s => { s.final_state.variables.score++; }]) {
    const changed = sample(); mutate(changed);
    assert.throws(() => assertSdkEquivalent(expected, validateSdkSample(changed, 'probe.json', options)), /SDK state\/wire mismatch/);
  }
});

test('SDK probes exercise repeated private reads and sustained large drawing and metadata frames', async () => {
  const cases = await sdkProjects();
  assert.deepEqual(cases, await sdkProjects());
  assert.equal(cases['actor-private'].variables.log.is_global, false);
  const actorBlocks = Object.values(Object.values(cases['actor-private'].theatre.actors)[0].block_data_json.blocks);
  assert.equal(actorBlocks.filter(b => b.type === 'variables_get').length, 3);
  const lineActor = Object.values(cases['kn-lines-heavy'].actors.actorsDict)[0];
  const repeat = lineActor.nekoBlockJsonList[0].next.next.statements.DO.statements.DO;
  assert.equal(Number(repeat.inputs.times.fields.NUM), 29000);
  assert.equal(repeat.statements.DO.next.type, 'self_move_to');
  const headerActors = Object.values(cases['kn-header-heavy'].actors.actorsDict);
  assert.equal(headerActors.length, 32);
  assert.ok(headerActors.every(a => {
    const body = a.nekoBlockJsonList[0].next.statements.DO;
    return body.type === 'change_variables' && body.fields.variable === 'header-tick' &&
      body.next.inputs.x.fields.variable === 'header-tick';
  }));
});
