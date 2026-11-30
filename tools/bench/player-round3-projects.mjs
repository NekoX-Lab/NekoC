// Repository-owned probes for text/list work, visibility targets and cold JIT compilation.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';

export const ROUND3 = Object.freeze({ textRepeats: 128, scalarRepeats: 4000,
  listCopies: 64, listItems: 2048, listTextRepeats: 128,
  actors: 300, fades: 32, scripts: 64, jitIterations: 600 });
export const INDEX_TEXT = 'head:' + 'abc中😀e\u0301-'.repeat(512) + ':tail';
export const INDEX_NEEDLE = '中😀';
export const COPY_ITEMS = Object.freeze(Array.from({ length: ROUND3.listItems }, (_, i) => i + .25));
export const TEXT_ITEMS = Object.freeze(Array.from({ length: 1024 }, (_, i) =>
  i % 7 === 0 ? null : i % 3 === 0 ? `cell-${i}中😀` : i + .25));
const listTextLength = TEXT_ITEMS.map(v => v === null ? '' : String(v)).join(',').length;
const b = (type, fields = {}, inputs = {}, statements = {}) => ({ type, fields, inputs, statements });
const num = n => b('math_number', { NUM: n });
const get = name => b('variables_get', { VAR: name });
const set = (name, value) => b('variables_set', { VAR: name }, { VALUE: value });
const plus = (a, c) => b('math_arithmetic', { OP: 'ADD' }, { A: a, B: c });
const chain = (...nodes) => { nodes.slice(1).forEach((node, i) => { nodes[i].next = node; }); return nodes[0]; };
const tick = () => set('tick', plus(get('tick'), num(1)));
const repeat = (count, body) => b('repeat_n_times', {}, { times: num(count) }, { DO: body });
const forever = body => b('repeat_forever', {}, {}, { DO: body });
const batch = (count, body) => forever(b('warp', {}, {}, { DO: chain(repeat(count, body), tick()) }));
const start = body => chain(b('start_on_click'), body);

// Match the native published AST already covered by kitten4_catalog.rs. This
// avoids inventing missing editor schema entries for text_indexOf/effects/fades.
function published(node, serial) {
  const id = `round3-${++serial.value}`, params = { ...node.fields };
  for (const [key, child] of Object.entries(node.inputs ?? {})) params[key] = published(child, serial);
  const result = { id, kind: 'domain_block', type: node.type, params, child_block: [] };
  if (node.statements?.DO) result.child_block.push(published(node.statements.DO, serial));
  if (node.next) result.next_block = published(node.next, serial);
  return result;
}

function k4Project(base, name, values, roots) {
  const project = structuredClone(base), owner = Object.keys(project.theatre.actors)[0];
  project.project_name = `NekoC round 3 ${name}`;
  for (const section of ['actors', 'scenes']) for (const entity of Object.values(project.theatre[section])) delete entity.block_data_json;
  project.variables = Object.fromEntries(Object.entries(values).map(([id, value]) => [id, {
    id, name: id, value, type: 'any', is_global: true, current_entity: owner,
    visible: false, position: { x: 0, y: 0 },
  }]));
  project.variable_order = Object.keys(values);
  const serial = { value: 0 }, entries = roots.map(root => published(root, serial));
  project.compile_result = [{ id: owner, procedures: {}, compiled_block_map: Object.fromEntries(entries.map(root => [root.id, root])) }];
  return project;
}

function knProject(blank, name, values, body) {
  const project = structuredClone(blank), actor = Object.values(project.actors.actorsDict)[0];
  project.projectName = `NekoC round 3 ${name}`;
  project.variables.variablesDict = Object.fromEntries(Object.entries(values).map(([id, value]) => [id, {
    id, name: id, value, type: Array.isArray(value) ? 'list' : 'any', isGlobal: true,
    currentEntityId: actor.id, visible: false, position: { x: 0, y: 0 },
  }]));
  actor.nekoBlockJsonList = [chain(b('on_running_group_activated'), forever(b('warp', {}, {}, { DO: body })))];
  return project;
}

export async function round3Projects() {
  const [base, blank] = await Promise.all([
    readFile(new URL('../../tests/fixtures/kitten4/scheduling-order.bcm', import.meta.url), 'utf8').then(JSON.parse),
    readFile(new URL('../../samples/kitten-n-0.27.4.bcmkn', import.meta.url), 'utf8').then(JSON.parse),
  ]);
  const search = end => b('text_indexOf', { END: end }, { VALUE: get('haystack'), FIND: get('needle') });
  const index = k4Project(base, 'Unicode first/last/missing index',
    { tick: 0, haystack: INDEX_TEXT, needle: INDEX_NEEDLE, missing: INDEX_NEEDLE + '!', first: -1, last: -1, miss: -1 },
    [start(batch(ROUND3.textRepeats, chain(set('first', search('FIRST')), set('last', search('LAST')),
      set('miss', b('text_indexOf', { END: 'FIRST' }, { VALUE: get('haystack'), FIND: get('missing') })))))]);
  const length = value => b('text_length', {}, { VALUE: value });
  const scalar = k4Project(base, 'scalar text lengths', { tick: 0, number: 1234567890123456, flag: true, number_length: 0, bool_length: 0 },
    [start(batch(ROUND3.scalarRepeats, chain(set('number_length', length(get('number'))), set('bool_length', length(get('flag'))))))]);
  const list = id => b('pure_list_get', { list: id });
  const knNum = n => b('math_number', { NUM: n });
  const knSet = (id, value) => b('variables_set', { variable: id }, { value });
  const knTick = () => b('change_variables', { variable: 'tick' }, { value: knNum(1) });
  const copy = knProject(blank, 'independent list copy', { tick: 0, source: [...COPY_ITEMS], copy: [], length: 0 }, chain(
    repeat(ROUND3.listCopies, b('list_copy', {}, { list: list('source'), target_list: list('copy') })),
    knSet('length', b('list_length', {}, { list: list('copy') })), knTick()));
  const stringify = knProject(blank, 'list text length coercion', { tick: 0, source: [...TEXT_ITEMS], length: 0 }, chain(
    repeat(ROUND3.listTextRepeats, knSet('length', b('text_length', {}, { text: list('source') }))), knTick()));

  const visibility = k4Project(base, 'visibility target lifetime', { fade_progress: 0 }, []);
  const owner = Object.keys(visibility.theatre.actors)[0], template = visibility.theatre.actors[owner];
  const ids = Array.from({ length: ROUND3.actors }, (_, i) => `visibility-target-${i}`);
  ids.forEach((id, i) => { visibility.theatre.actors[id] = { ...structuredClone(template), id, name: id, visible: true, x: i, y: i % 10 }; });
  visibility.theatre.scenes[visibility.theatre.current_scene].actors = [owner, ...ids];
  visibility.theatre.groups = { g: { id: 'g', actors: ids } };
  // K4's property reporter rounds to 0.01%, so the long duration still needs
  // an observable early delta. Up to 10,000 frames keep all alphas positive.
  const fades = Array.from({ length: ROUND3.fades }, () => start(b('set_entity_show_hide', { type: 'grad_hide', sprite: 'g' }, { time: num(10000) })));
  fades.push(start(forever(set('fade_progress', b('get_3', { attribute: '8', sprite: ids[0] })))));
  const serial = { value: 0 }, fadeEntries = fades.map(root => published(root, serial));
  visibility.compile_result[0].compiled_block_map = Object.fromEntries(fadeEntries.map(root => [root.id, root]));
  const jit = k4Project(base, 'many numeric JIT regions', { log: 0 }, Array.from({ length: ROUND3.scripts }, () =>
    start(forever(b('warp', {}, {}, { DO: repeat(ROUND3.jitIterations, set('log', plus(get('log'), num(1)))) })))));
  return { 'k4-text-index': index, 'k4-scalar-length': scalar, 'kn-list-copy': copy,
    'kn-list-text': stringify, 'k4-visibility-targets': visibility, 'k4-many-hot-regions': jit };
}

export function round3Description(name) {
  const descriptions = {
    'k4-text-index': `${ROUND3.textRepeats} first/last/missing searches of one ${INDEX_TEXT.length}-UTF16-unit Unicode string per frame`,
    'k4-scalar-length': `${ROUND3.scalarRepeats} Number/Bool length pairs per frame; values are read through mutable globals`,
    'kn-list-copy': `${ROUND3.listCopies} copies of ${ROUND3.listItems} numeric Cells per frame`,
    'kn-list-text': `${ROUND3.listTextRepeats} coercions/UTF16 lengths of a mixed 1024-item list per frame`,
    'k4-visibility-targets': `${ROUND3.fades} ongoing group fades over ${ROUND3.actors} actors, plus an opacity reporter`,
    'k4-many-hot-regions': `${ROUND3.scripts} independently hot numeric scripts, ${ROUND3.jitIterations} increments per script/frame; cold scope requires warmup=0`,
  };
  assert.ok(Object.hasOwn(descriptions, name), `Unknown round3 case ${name}`);
  return descriptions[name];
}

export function assertRound3Work(name, sample) {
  const total = sample.frames + sample.warmup, state = sample.final_state, vars = state.variables;
  assert.equal(state.frame, total);
  assert.equal(sample.active_frames, sample.frames);
  assert.equal(sample.pen_lines, 0);
  const exact = expected => { for (const [key, value] of Object.entries(expected)) assert.deepEqual(vars[key], value, `${name}/${key}`); };
  const minInstructions = n => assert.ok(sample.instructions >= n * sample.frames, `${name} is not doing the intended work`);
  if (name === 'k4-text-index') {
    exact({ tick: total, haystack: INDEX_TEXT, needle: INDEX_NEEDLE, missing: INDEX_NEEDLE + '!',
      first: INDEX_TEXT.indexOf(INDEX_NEEDLE) + 1, last: INDEX_TEXT.lastIndexOf(INDEX_NEEDLE) + 1, miss: 0 });
    minInstructions(ROUND3.textRepeats * 3);
  } else if (name === 'k4-scalar-length') {
    exact({ tick: total, number: 1234567890123456, flag: true, number_length: 16, bool_length: 4 });
    minInstructions(ROUND3.scalarRepeats * 2);
  } else if (name === 'kn-list-copy') {
    exact({ tick: total, source: [...COPY_ITEMS], copy: [...COPY_ITEMS], length: COPY_ITEMS.length }); minInstructions(ROUND3.listCopies);
  } else if (name === 'kn-list-text') {
    exact({ tick: total, source: [...TEXT_ITEMS], length: listTextLength }); minInstructions(ROUND3.listTextRepeats);
  } else if (name === 'k4-many-hot-regions') {
    exact({ log: ROUND3.scripts * ROUND3.jitIterations * total }); minInstructions(ROUND3.scripts * ROUND3.jitIterations);
  } else if (name === 'k4-visibility-targets') {
    assert.ok(total <= 10000, 'visibility probe supports at most 10000 total frames');
    assert.equal(Object.keys(state.actors).length, ROUND3.actors + 1);
    for (let i = 0; i < ROUND3.actors; i++) assert.equal(state.actors[`visibility-target-${i}`].visible, true);
    assert.ok(Number.isFinite(vars.fade_progress) && vars.fade_progress >= 0 && vars.fade_progress < 100);
    if (total >= 3) assert.ok(vars.fade_progress > 0, 'target opacity did not change');
    assert.ok(sample.encoded_bytes >= sample.frames * ROUND3.actors * 128, 'expected dirty actor metadata was not emitted');
    minInstructions(ROUND3.fades);
  } else throw Error(`Unknown round3 case ${name}`);
}
