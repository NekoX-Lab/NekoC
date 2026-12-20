import ts from "typescript";
import { objectTypes } from "./share-objects.mjs";

// Cloud handles exist only during compilation. Resolve symbols before the
// collection, closure and object passes can mistake them for JS objects.
const scalars = {
  get: ["getVar", 0], set: ["setVar", 1], add: ["changeVar", 1],
  show: ["showVariable", 0], hide: ["hideVariable", 0],
};
const lists = {
  length: ["listLength", 0], get: ["listItem", 1, "any"],
  push: ["appendList", 1], insert: ["insertList", 2],
  set: ["replaceListItem", 2, "any"], delete: ["deleteListItem", 1, "any"],
  clear: ["deleteListItem", 0, "all"], contains: ["listContains", 1], indexOf: ["listIndexOf", 1],
  show: ["showList", 0], hide: ["hideList", 0],
};
const kinds = { variable: "public", privateVariable: "private", localList: "private_list", list: "public_list" };
const unwrap = node => {
  while (node && (ts.isParenthesizedExpression(node) || ts.isAsExpression(node)
    || ts.isTypeAssertionExpression(node) || ts.isSatisfiesExpression(node)
    || ts.isNonNullExpression(node))) node = node.expression;
  return node;
};

// Plain scripts may already use `cloud` as an ordinary variable. Give such
// a script its own scope for the checker, just like an ES module. Its local
// symbol then shadows the ambient namespace, without masking duplicates.
export function shadowsCloud(entry, text) {
  if (!text?.includes("cloud") && !text?.includes("\\u")) return false;
  const file = ts.createSourceFile(entry, text, ts.ScriptTarget.Latest, true);
  if (ts.isExternalModule(file)) return false;
  return file.statements.some(stmt => ts.isVariableStatement(stmt)
    ? stmt.declarationList.declarations.some(d => ts.isIdentifier(d.name) && d.name.text === "cloud")
    : (ts.isFunctionDeclaration(stmt) || ts.isClassDeclaration(stmt)) && stmt.name?.text === "cloud");
}

export function lowerCloudData(input, target, resources, constant, origins, fail) {
  if (!input.text.includes("cloud") && !input.text.includes("\\u")) return input;
  const file = ts.createSourceFile(input.fileName, input.text, ts.ScriptTarget.Latest, true);
  const { checker } = objectTypes([file]);
  const symbol = node => ts.isShorthandPropertyAssignment(node.parent)
    ? checker.getShorthandAssignmentValueSymbol(node.parent) : checker.getSymbolAtLocation(node);
  const handles = new Map(), names = new Set(), reserved = new Set(), edits = [];
  const requireBuiltin = (name, location) => {
    const binding = checker.resolveName(name, location, ts.SymbolFlags.Value, false);
    if (binding?.declarations?.length && !handles.has(binding)) {
      fail(binding.declarations[0], `Cloud operations need the builtin ${name}. Rename this binding`);
    }
  };
  const walk = (node, visit) => {
    if (ts.isTypeNode(node)) return;
    visit(node);
    ts.forEachChild(node, child => walk(child, visit));
  };
  const factory = call => ts.isPropertyAccessExpression(call.expression)
    && ts.isIdentifier(call.expression.expression) && call.expression.expression.text === "cloud"
    && !symbol(call.expression.expression)?.declarations?.length;
  const declared = new Set();
  for (const statement of file.statements) {
    if (!ts.isVariableStatement(statement)) continue;
    for (const decl of statement.declarationList.declarations) {
      if (ts.isIdentifier(decl.name)) declared.add(decl.name.text);
    }
  }
  const literal = value => {
    const node = unwrap(value);
    if (node && ts.isIdentifier(node)) {
      const binding = symbol(node)?.valueDeclaration;
      if (binding && ts.isVariableDeclaration(binding) && binding.parent.flags & ts.NodeFlags.Const
        && binding.initializer && binding.end < node.getStart(file)) return constant(unwrap(binding.initializer));
    }
    return node ? constant(node) : null;
  };
  const claim = (name, node) => {
    if (names.has(name) || declared.has(name) && node.name.text !== name) {
      fail(node, `Duplicate cloud resource or conflicting global variable ${JSON.stringify(name)}`);
    }
    names.add(name);
  };
  walk(file, call => {
    if (!ts.isCallExpression(call) || !factory(call)) return;
    const kind = call.expression.name.text;
    if (!Object.hasOwn(kinds, kind)) fail(call, `Unknown cloud declaration cloud.${kind}`);
    const decl = call.parent;
    if (!resources || !ts.isVariableDeclaration(decl) || !ts.isIdentifier(decl.name)
      || !ts.isVariableDeclarationList(decl.parent) || !(decl.parent.flags & ts.NodeFlags.Const)
      || decl.parent.declarations.length !== 1 || !ts.isVariableStatement(decl.parent.parent)
      || !ts.isSourceFile(decl.parent.parent.parent) || decl.parent.parent.modifiers?.length
      || call.questionDotToken || call.expression.questionDotToken) {
      fail(call, `Declare cloud.${kind} as a separate top-level const in the entry file`);
    }
    const type = kinds[kind], name = literal(call.arguments[0]);
    if (typeof name !== "string" || !name.trim() || name.startsWith("__")
      || name.includes("NEKO_SCRIPT_VARIABLE_TYPE") || /[\x00-\x1f]/.test(name)) {
      fail(call, "Cloud data needs a nonempty constant name without control characters or reserved __ prefix");
    }
    const isList = kind === "localList" || kind === "list";
    const shared = kind === "list" && target === "kitten-n";
    if (kind === "localList" && target === "kitten4") fail(call, "cloud.localList needs Kitten N. Kitten 4 uses cloud.list for shared lists");
    if (call.arguments.length > (isList ? 2 : 3) || call.arguments.some(ts.isSpreadElement)) {
      fail(call, `Invalid arguments for cloud.${kind}`);
    }
    let value;
    if (kind === "localList") {
      const array = unwrap(call.arguments[1]);
      if (array && !ts.isArrayLiteralExpression(array)) fail(array, "cloud.localList needs a literal array of numbers or strings");
      value = Array.from(array?.elements ?? [], literal);
      if (value.some(item => typeof item !== "string" && typeof item !== "number")) {
        fail(array, "Each local list item must be a finite number or string constant");
      }
    } else if (kind === "list") {
      value = [];
    } else {
      value = literal(call.arguments[1]);
      if (typeof value !== "string" && typeof value !== "number") fail(call, "Cloud variables need a finite number or string constant as the initial value");
      if (type === "public" && target === "kitten-n" && typeof value === "string" && value.length > 128) {
        fail(call, "KN public strings must fit in 128 UTF-16 code units");
      }
    }
    const argument = call.typeArguments?.[0];
    const element = argument ? argument.kind === ts.SyntaxKind.StringKeyword ? "string"
      : argument.kind === ts.SyntaxKind.NumberKeyword ? "number" : null
      : isList ? typeof (value[0] ?? "") : typeof value;
    if (!element || call.typeArguments?.length > 1
      || (isList ? value : [value]).some(v => typeof v !== element)) {
      fail(call, "Choose one cloud value type, number or string, matching the initial value");
    }
    const options = kind === "localList" ? null : unwrap(call.arguments[isList ? 1 : 2]);
    let requireBinding = false, shards = 1;
    if (options) {
      if (!ts.isObjectLiteralExpression(options)) fail(options, "Use a literal cloud options object");
      const keys = new Set();
      for (const prop of options.properties) {
        const key = prop.name?.text;
        if (!ts.isPropertyAssignment(prop) || keys.has(key)) fail(prop, "Use distinct literal cloud option names");
        const option = literal(prop.initializer);
        if (key === "shards" && shared) {
          if (!Number.isInteger(option) || option < 1 || option > 10) fail(prop, "KN cloud.list shards must be an integer from 1 to 10");
          shards = option;
        } else if (key === "requireBinding" && typeof option === "boolean" && (type !== "private" || target === "kitten4")) {
          requireBinding = option;
        } else {
          fail(prop, "Use requireBinding only for server resources and shards only for KN cloud.list");
        }
        keys.add(key);
      }
    }
    const keys = Array.from({ length: shards }, (_, i) => i ? `${name}#${i + 1}` : name);
    const info = { name, type, element, shared, decl, keys, prefix: `__nekocCloud_${resources.length}` };
    handles.set(symbol(decl.name), info);
    const { line, character } = file.getLineAndCharacterOfPosition(call.getStart(file));
    for (const key of keys) {
      claim(key, decl);
      resources.push({ name: key, type: shared ? "public" : type, value: shared ? "" : value,
        requireBinding, target, line: line + 1, column: character + 1 });
    }
    // Keep subsequent lines aligned with the original source.
    const statement = decl.parent.parent;
    edits.push([statement.getStart(file), statement.end, statement.getText(file).replace(/[^\r\n]/g, " ")]);
  });
  if (!handles.size) return input;
  if (target === "kitten-n" && resources.filter(r => r.type === "public").length > 10) {
    const overflow = resources.filter(r => r.type === "public")[10];
    const handle = [...handles.values()].find(info => info.keys.includes(overflow.name));
    fail(handle.decl, "KN supports at most 10 public cloud variables including shared list storage");
  }

  // `build` may be called without a TypeScript check. Catch known wrong
  // primitives, handles and containers even in that path. The lightweight
  // symbol checker intentionally leaves imported/builtin results unresolved.
  const incompatible = (arg, expected) => {
    const expr = unwrap(arg);
    const actual = literal(arg);
    if (actual !== null) return typeof actual !== expected;
    if (ts.isCallExpression(expr) && ts.isPropertyAccessExpression(expr.expression)) {
      const { expression: receiver, name } = expr.expression;
      const other = ts.isIdentifier(receiver) && handles.get(symbol(receiver));
      if (other) {
        const type = name.text === "get" ? other.element : ["indexOf", "length"].includes(name.text) ? "number" : null;
        return type !== expected;
      }
    }
    const type = checker.getTypeAtLocation(expr);
    const allowed = (expected === "number" ? ts.TypeFlags.NumberLike : ts.TypeFlags.StringLike)
      | ts.TypeFlags.Any | ts.TypeFlags.Unknown | ts.TypeFlags.TypeParameter;
    return (type.isUnion() ? type.types : [type]).some(part => !(part.flags & allowed));
  };

  const helpers = new Map();
  walk(file, node => {
    if (!ts.isIdentifier(node)) return;
    if (node.text.startsWith("__nekocCloud_")) fail(node, "Names starting with __nekocCloud_ are reserved");
    const info = handles.get(symbol(node));
    if (!info || info.decl.name === node) return;
    const access = node.parent, call = access.parent;
    if (!ts.isPropertyAccessExpression(access) || access.expression !== node
      || !ts.isCallExpression(call) || call.expression !== access
      || access.questionDotToken || call.questionDotToken || call.typeArguments?.length) {
      fail(node, "Cloud handles cannot be reassigned, passed or stored. Call a method directly on the declared const");
    }
    const { name, type, element, shared } = info;
    const method = access.name.text;
    const methods = type.endsWith("_list") ? lists : scalars;
    const attempt = shared && ["tryPush", "trySet", "tryInsert"].includes(method);
    const op = attempt ? method[3].toLowerCase() + method.slice(4) : method;
    const spec = Object.hasOwn(methods, op) && methods[op];
    if (!spec || method === "add" && element !== "number" || shared && ["show", "hide"].includes(method)) {
      fail(call, `Unsupported ${method} on ${type} cloud data for ${target}`);
    }
    const [builtin, arity, mode] = spec;
    if (arity !== call.arguments.length || call.arguments.some(ts.isSpreadElement)) {
      fail(call, `Cloud ${method} expects ${arity} argument(s)`);
    }
    const reader = attempt || ["get", "length", "contains", "indexOf"].includes(method);
    if (!reader && !ts.isExpressionStatement(call.parent)) fail(call, `Use cloud ${method} as a statement`);
    for (const [i, arg] of call.arguments.entries()) {
      const expected = i === 0 && type.endsWith("_list") && ["get", "set", "insert", "delete"].includes(op) ? "number" : element;
      if (incompatible(arg, expected)) {
        fail(arg, `Cloud ${method} argument ${i + 1} must be a ${expected}`);
      }
    }
    if (!reader && !type.endsWith("_list") && method === "set" && target === "kitten-n"
      && type === "public" && literal(call.arguments[0])?.length > 128) {
      fail(call, "KN public strings must fit in 128 UTF-16 code units");
    }
    const start = call.getStart(file);
    if (shared) {
      const helper = `${info.prefix}_${op}`;
      helpers.set(helper, { info, method: op });
      edits.push([start, access.end, helper]);
      return;
    }
    requireBuiltin(builtin, call);
    const prefix = [JSON.stringify(name)];
    if (mode) prefix.push(JSON.stringify(mode));
    if (method === "clear") prefix.push("0");
    // Only replace the call prefix. Nested arguments keep their own edits,
    // their original evaluation order, and exactly one evaluation each.
    const typed = method === "get";
    edits.push([start, call.arguments.pos, `${typed ? "(" : ""}${builtin}(${prefix.join(",")}${arity ? "," : ""}`]);
    if (typed) edits.push([call.end, call.end, ` as ${element})`]);
  });
  const generated = sharedListHelpers(helpers, reserved);
  for (const name of reserved) requireBuiltin(name, file);
  // Keep user offsets for diagnostics, including calls nested inside method
  // arguments. Generated codec bodies refer to their resource declaration.
  let code = "", cursor = 0;
  const segments = [];
  for (const [start, end, replacement] of edits.sort((a, b) => a[0] - b[0])) {
    code += input.text.slice(cursor, start);
    const offset = code.length;
    code += replacement;
    segments.push({ offset, start, after: code.length, end });
    cursor = end;
  }
  code += input.text.slice(cursor);
  const result = ts.createSourceFile(file.fileName, code + generated, ts.ScriptTarget.Latest, true);
  // AST traversal is in source order. Once the current node starts after a
  // replacement, the following nodes only need that replacement's delta.
  let next = 0, delta = 0;
  const generatedAt = new Map();
  for (const { info } of helpers.values()) generatedAt.set(info.prefix, info.decl.initializer.getStart(file));
  for (const statement of result.statements) {
    const prefix = ts.isFunctionDeclaration(statement) && statement.name?.text.match(/^(__nekocCloud_\d+)_/)?.[1];
    const declaration = prefix ? generatedAt.get(prefix) : undefined;
    walk(statement, node => {
      const offset = node.getStart(result);
      while (next < segments.length && offset >= segments[next].after) {
        const segment = segments[next++];
        delta = segment.end - segment.after;
      }
      const active = segments[next];
      const position = declaration ?? (active && offset >= active.offset ? active.start : offset + delta);
      if (position < input.text.length) origins.set(node, { file: input, offset: position });
    });
  }
  return result;
}

function sharedListHelpers(helpers, reserved) {
  if (!helpers.size) return "";
  for (const name of ["getVar", "setVar", "length", "join", "selectText", "toNumber", "and", "or", "eq", "not"]) reserved.add(name);
  const bodies = [];
  const stores = new Set();
  for (const [fn, { info, method }] of helpers) {
    const keys = info.keys.map(key => JSON.stringify(key)), numeric = info.element === "number";
    const value = `v: ${info.element}`, index = "i: number";
    const args = { get: index, push: value, insert: `${index}, ${value}`, set: `${index}, ${value}`,
      delete: index, indexOf: value, contains: value }[method] ?? "";
    const writer = ["push", "insert", "set", "delete", "clear"].includes(method);
    const result = method === "get" ? info.element : ["contains", "push", "set", "insert"].includes(method) ? "boolean" :
      writer ? "void" : "number";
    const fallback = { number: "0", string: '""', boolean: "false", void: "" }[result];
    const abort = `return ${fallback};`;
    // Each record is the decimal 100+UTF16 length followed by the data.
    // A fixed-width header keeps separators, numeric strings and empty items
    // distinct. Never split a value or submit a truncated snapshot.
    const add = `${numeric ? 'if (not(eq(v - v, 0))) return false;' : ""}
      const item = join("", v); if (length(item) > 125) return false;
      const packet = join(length(item) + 100, item);`;
    const store = `${info.prefix}_store`;
    const commit = keys.length === 1
      ? `if (length(out) <= 128) { setVar(${keys[0]}, out); ${result === "boolean" ? "return true;" : ""} }`
      : `${result === "boolean" ? "return " : ""}${store}(out);`;
    if (keys.length > 1 && writer && method !== "clear" && !stores.has(store)) {
      stores.add(store);
      // Greedy packing of complete records. Stage all parts before the first
      // write, so a capacity failure cannot commit a prefix of the new list.
      bodies.push(`function ${store}(data: string): boolean {
        ${keys.map((_, i) => `let part${i} = "";`).join("\n")}
        let shard = 0; let pos = 1; let used = 0;
        while (pos <= length(data)) {
          const size = toNumber(selectText(data, pos, pos + 2)) - 97;
          if (used + size > 128) { shard += 1; used = 0; }
          if (shard >= ${keys.length}) return false;
          const record = selectText(data, pos, pos + size - 1);
          ${keys.map((_, i) => `if (shard === ${i}) part${i} = join(part${i}, record);`).join("\n")}
          pos += size; used += size;
        }
        ${keys.map((key, i) => `setVar(${key}, part${i});`).join("\n")}
        return true;
      }`);
    }
    let body;
    if (method === "clear") body = keys.map(key => `setVar(${key}, "");`).join("\n");
    else {
      const action = {
        push: "", length: "",
        get: `if (count === i) return ${numeric ? "decoded" : "current"};`,
        contains: `if (${numeric ? "decoded" : "current"} === v) return true;`,
        indexOf: `if (${numeric ? "decoded" : "current"} === v) return count;`,
        insert: `if (count === i) out = join(out, packet); out = join(out, record);`,
        set: `if (count === i) out = join(out, packet); else out = join(out, record);`,
        delete: `if (count !== i) out = join(out, record);`,
      }[method];
      const append = method === "push";
      const edits = ["insert", "set", "delete"].includes(method);
      body = `
        let raw = "";
        ${keys.map((key, i) => `const raw${i} = join("", getVar(${key}));
          if (length(raw${i}) > 128) { ${abort} }
          if (and(raw${i} !== "0", length(raw${i}) > 0)) {
            ${i > 0 ? `if (end${i-1} === ${i === 1 ? 0 : `end${i-2}`}) { ${abort} }` : ""}
            raw = join(raw, raw${i});
          }
          ${i + 1 < keys.length ? `const end${i} = length(raw);` : ""}`).join("\n")}
        ${writer && method !== "delete" ? add : ""}
        ${edits ? `let out = ""; if (or(i < 1, i % 1 !== 0)) { ${abort} }` : ""}
        let pos = 1; let count = 0;
        while (pos <= length(raw)) {
          if (pos + 2 > length(raw)) { ${abort} }
          const header = selectText(raw, pos, pos + 2);
          const size = toNumber(header) - 100;
          if (not(and(and(size >= 0, size <= 125), and(eq(header, join("", size + 100)), pos + 2 + size <= length(raw))))) { ${abort} }
          ${keys.slice(1).map((_, i) => `if (and(pos <= end${i}, pos + 2 + size > end${i})) { ${abort} }`).join("\n")}
          count += 1;
          ${edits ? "const record = selectText(raw, pos, pos + 2 + size);" : ""}
          ${numeric || !writer && method !== "length" ? 'let current = ""; if (size > 0) current = selectText(raw, pos + 3, pos + 2 + size);' : ""}
          ${numeric ? `const decoded = toNumber(current);
            if (not(and(eq(decoded - decoded, 0), eq(current, join("", decoded))))) { ${abort} }` : ""}
          ${action}
          pos += size + 3;
        }
        ${append ? `const out = join(raw, packet); ${commit}` : ""}
        ${method === "insert" ? "if (i === count + 1) out = join(out, packet);" : ""}
        ${edits ? `if (i <= count${method === "insert" ? " + 1" : ""}) { ${commit} }` : ""}
        ${method === "length" ? "return count;" : result !== "void" && !(append && keys.length > 1) ? abort : ""}`;
    }
    bodies.push(`function ${fn}(${args}): ${result} { ${body} }`);
  }
  return `\n${bodies.join("\n")}\n`;
}
