// Repository-owned, steady Player probes for actual K4 clone deletion.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';

export const ROUND4 = Object.freeze({ origins: 32, creations: 128, perOrigin: 4, liveLimit: 512, minWarmup: 4, defaultWarmup: 200 });
export const ROUND4_CONTROLLER = 'round4-controller';
export const ROUND4_ORIGINS = Object.freeze(Array.from({ length: ROUND4.origins }, (_, i) => `round4-origin-${String(i).padStart(2, '0')}`));
export const ROUND4_SCENE = '10000000-0000-4000-8000-000000000001';
export const ROUND4_NAMES = Object.freeze(['k4-clone-single-origin', 'k4-clone-many-origins', 'k4-clone-512-eviction']);
const b = (type, fields = {}, inputs = {}, statements = {}) => ({ type, fields, inputs, statements });
const number = value => b('math_number', { NUM: value });
const get = id => b('variables_get', { VAR: id });
const set = (id, value) => b('variables_set', { VAR: id }, { VALUE: value });
const add = (left, right) => b('math_arithmetic', { OP: 'ADD' }, { A: left, B: right });
const increment = (id, value = number(1)) => set(id, add(get(id), value));
const chain = (...nodes) => { nodes.slice(1).forEach((node, i) => { nodes[i].next = node; }); return nodes[0]; };
const start = body => chain(b('start_on_click'), body);
const repeat = (times, body) => b('repeat_n_times', {}, { times: number(times) }, { DO: body });
// The fixture writer emits JSON +0 for source 0's y coordinate. Match that
// input boundary explicitly; keep every other snapshot field strictly compared.
const position = index => ({ x: index * 3, y: index === 0 ? 0 : -index * 2 });

// Conditions/DO0 are the native published control shape used by catalog tests.
function published(node, serial) {
  const id = `round4-${++serial.value}`, params = { ...node.fields };
  for (const [key, value] of Object.entries(node.inputs ?? {})) params[key] = published(value, serial);
  const result = { id, kind: 'domain_block', type: node.type, params, child_block: [] };
  if (node.type === 'controls_if_no_else') {
    result.conditions = [params.IF0]; delete params.IF0;
    result.child_block = [published(node.statements.DO0, serial)];
  } else if (node.statements?.DO) result.child_block = [published(node.statements.DO, serial)];
  if (node.next) result.next_block = published(node.next, serial);
  return result;
}

function cloneHandler() {
  return start(b('controls_if_no_else', {}, { IF0: b('logic_compare', { OP: 'GT' }, { A: b('get_current_clone_index'), B: number(0) }) }, {
    DO0: chain(increment('started'), increment('disposals'), increment('clone_index_sum', b('get_current_clone_index')), b('dispose')),
  }));
}

function project(base, name) {
  const result = structuredClone(base), template = Object.values(result.theatre.actors)[0];
  result.project_name = `NekoC round 4 ${name}`;
  for (const scene of Object.values(result.theatre.scenes)) { delete scene.block_data_json; scene.actors = []; scene.group_order = []; }
  result.theatre.current_scene = ROUND4_SCENE;
  result.theatre.current_entity = ROUND4_CONTROLLER;
  result.theatre.actors = Object.fromEntries([ROUND4_CONTROLLER, ...ROUND4_ORIGINS].map((id, i) => {
    const actor = { ...structuredClone(template), id, name: id, scene: ROUND4_SCENE, ...position(i - 1), visible: true };
    delete actor.block_data_json;
    return [id, actor];
  }));
  result.theatre.scenes[ROUND4_SCENE].actors = [ROUND4_CONTROLLER, ...ROUND4_ORIGINS];
  result.theatre.scenes[ROUND4_SCENE].group_order = ['round4-group'];
  result.theatre.groups = { 'round4-group': { id: 'round4-group', name: '', is_fold: false, is_group: false,
    actors: [ROUND4_CONTROLLER, ...ROUND4_ORIGINS], scene: ROUND4_SCENE, visible: true } };
  result.variables = Object.fromEntries(['tick', 'created', 'started', 'disposals', 'clone_index_sum', 'live'].map(id => [id, {
    id, name: id, value: 0, type: 'any', is_global: true, current_entity: ROUND4_CONTROLLER,
    visible: false, position: { x: 0, y: 0 },
  }]));
  result.variable_order = Object.keys(result.variables);
  const many = name === 'k4-clone-many-origins', eviction = name === 'k4-clone-512-eviction';
  const usedOrigins = many ? ROUND4_ORIGINS : [ROUND4_ORIGINS[0]], perOrigin = many ? ROUND4.perOrigin : ROUND4.creations;
  const emitters = usedOrigins.map(id => {
    const index = ROUND4_ORIGINS.indexOf(id), p = position(index);
    // split executes Start in the next scheduler tick; mirror keeps empty code.
    const clone = eviction ? b('mirror', { sprite: id }) : b('clone', { sprite: id }, { x: number(p.x), y: number(p.y) });
    return repeat(perOrigin, chain(clone, increment('created')));
  });
  const count = ROUND4_ORIGINS.map(id => increment('live', b('get_clone_num', { sprite: id })));
  const controller = start(b('repeat_forever', {}, {}, { DO: b('warp', {}, {}, { DO: chain(...emitters, set('live', number(0)), ...count, increment('tick')) }) }));
  const serial = { value: 0 };
  result.compile_result = [
    [ROUND4_CONTROLLER, controller],
    ...ROUND4_ORIGINS.map(id => [id, cloneHandler()]),
  ].map(([id, root]) => {
    const entry = published(root, serial);
    return { id, procedures: {}, compiled_block_map: { [entry.id]: entry } };
  });
  return result;
}

export async function round4Projects() {
  const base = JSON.parse(await readFile(new URL('../../tests/fixtures/kitten4/scheduling-order.bcm', import.meta.url), 'utf8'));
  return Object.fromEntries(ROUND4_NAMES.map(name => [name, project(base, name)]));
}

export function round4Description(name) {
  assert.ok(ROUND4_NAMES.includes(name), `Unknown round4 case ${name}`);
  return name === 'k4-clone-512-eviction'
    ? '128 mirror creations/frame, one origin, oldest-clone eviction at 512 live; 32 originals retained as the control population'
    : `${ROUND4.creations} split creations and deferred deletions/frame, ${name === 'k4-clone-many-origins' ? '32 origins x 4' : 'one origin x 128'}, same 32-original population; no movement or layer detachment`;
}

function actorSnapshot(id, origin, index) {
  return { id, prototype_id: origin, name: origin, ...position(index), rotation: 0,
    current_style_id: 'costume-a', scale: 100, scale_y: 100, visible: true };
}

// This is an independent arithmetic oracle, not a simulation of the cleanup map.
// Source-zero coordinates match JSON.stringify(project), before VM import.
export function round4ExpectedState(name, total) {
  assert.ok(ROUND4_NAMES.includes(name), `Unknown round4 case ${name}`);
  assert.ok(Number.isSafeInteger(total) && total >= 1 && total <= 100000);
  const many = name === 'k4-clone-many-origins', eviction = name === 'k4-clone-512-eviction';
  const actors = { [ROUND4_CONTROLLER]: actorSnapshot(ROUND4_CONTROLLER, ROUND4_CONTROLLER, -1) };
  ROUND4_ORIGINS.forEach((id, i) => { actors[id] = actorSnapshot(id, id, i); });
  const created = ROUND4.creations * total, started = eviction ? 0 : ROUND4.creations * (total - 1);
  const first = eviction ? Math.max(1, created - ROUND4.liveLimit + 1) : Math.max(1, ROUND4.creations * (total - 2) + 1);
  for (let serial = first; serial <= created; serial++) {
    const originIndex = many ? Math.floor(((serial - 1) % ROUND4.creations) / ROUND4.perOrigin) : 0;
    const origin = ROUND4_ORIGINS[originIndex], id = `${origin}#${serial}`;
    actors[id] = actorSnapshot(id, origin, originIndex);
  }
  const observedPerOrigin = (many ? ROUND4.perOrigin : ROUND4.creations) * (total - 1);
  const variables = { tick: total, created, started, disposals: started,
    clone_index_sum: eviction ? 0 : (many ? ROUND4.origins : 1) * observedPerOrigin * (observedPerOrigin + 1) / 2,
    live: created - first + 1 };
  return { frame: total, current_scene_id: ROUND4_SCENE, actors, variables,
    entity_variables: Object.fromEntries(Object.keys(actors).map(id => [id, {}])) };
}

export function assertRound4Work(name, sample) {
  assert.ok(sample.warmup >= ROUND4.minWarmup, 'Round4 steady probes require at least 4 warmup frames');
  assert.equal(sample.active_frames, sample.frames);
  assert.equal(sample.pen_lines, 0);
  assert.ok(sample.instructions >= sample.frames * ROUND4.creations * 2, 'clone creation/deletion workload did not execute');
  assert.deepEqual(sample.final_state, round4ExpectedState(name, sample.frames + sample.warmup), `${name}: incorrect creation, disposal, eviction or actor state`);
}
