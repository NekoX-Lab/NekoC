import ts from "typescript";

// Reduce before adding 2**32, even for huge doubles. Route both zeros through
// the second expression so the last remainder always produces positive zero.
const finite = "Math.abs(x) <= 1.7976931348623157e308";
const positiveUint = modulus => `Math.floor(x) % ${modulus}`;
const nonpositiveUint = modulus => `(${modulus} + Math.ceil(x) % ${modulus}) % ${modulus}`;

// All arithmetic stays exact after ToUint32. In particular, discard the high
// bits BEFORE left-shift multiplication (a * 2**31 could exceed 2**53).
const helpers = {
  // Low masks and shift widths use divisors of 2**32 as their modulus.
  uint: { source: `function __nekocBit_uint(x, modulus = 4294967296) {
    if (!(${finite})) return 0;
    if (x > 0) return ${positiveUint("modulus")};
    return ${nonpositiveUint("modulus")};
  }` },
  signed: { source: `function __nekocBit_signed(x) {
    if (x >= 2147483648) return x - 4294967296;
    return x;
  }` },
  // Bias by 2**31 for a signed result. Add another 2**32 for negative
  // remainders to keep the dividend of the final modulo nonnegative.
  int: { source: `function __nekocBit_int(x) {
    if (!(${finite})) return 0;
    if (x > 0) return (2147483648 + Math.floor(x) % 4294967296) % 4294967296 - 2147483648;
    return (6442450944 + Math.ceil(x) % 4294967296) % 4294967296 - 2147483648;
  }` },
  // Keep a procedure boundary for x & 0 and x | -1. The nested block
  // prevents expression inlining from dropping the unused operand.
  zero: { source: `function __nekocBit_zero(x) { { return 0; } }` },
  all: { source: `function __nekocBit_all(x) { { return -1; } }` },
  not: { needs: ["int"], source: `function __nekocBit_not(x) { return -1 - __nekocBit_int(x); }` },
  power: { needs: ["uint"], source: `function __nekocBit_power(x) { return Math.pow(2, __nekocBit_uint(x, 32)); }` },
  shl: { needs: ["uint", "signed"], source: `function __nekocBit_shl(x, power) {
    return __nekocBit_signed(__nekocBit_uint(x, 4294967296 / power) * power);
  }` },
  shr: { needs: ["int"], source: `function __nekocBit_shr(x, power) { return Math.floor(__nekocBit_int(x) / power); }` },
  ushr: { needs: ["uint"], source: `function __nekocBit_ushr(x, power) { return Math.floor(__nekocBit_uint(x) / power); }` },
};
for (const [name, condition] of [["and", "a % 2 + b % 2 === 2"], ["or", "a % 2 + b % 2 > 0"], ["xor", "a % 2 !== b % 2"]]) {
  helpers[name] = { needs: ["uint", "signed"], source: `function __nekocBit_${name}(x, y) {
    let a = __nekocBit_uint(x); let b = __nekocBit_uint(y);
    let result = 0; let bit = 1;
    while (a > 0 || b > 0) {
      if (${condition}) result += bit;
      a = Math.floor(a / 2); b = Math.floor(b / 2); bit *= 2;
    }
    return __nekocBit_signed(result);
  }` };
}

export const bitwiseTokens = new Map([
  [ts.SyntaxKind.AmpersandToken, "and"], [ts.SyntaxKind.BarToken, "or"], [ts.SyntaxKind.CaretToken, "xor"],
  [ts.SyntaxKind.LessThanLessThanToken, "shl"], [ts.SyntaxKind.GreaterThanGreaterThanToken, "shr"],
  [ts.SyntaxKind.GreaterThanGreaterThanGreaterThanToken, "ushr"], [ts.SyntaxKind.TildeToken, "not"],
]);
export const bitwiseAssignments = new Map([
  [ts.SyntaxKind.AmpersandEqualsToken, ts.SyntaxKind.AmpersandToken],
  [ts.SyntaxKind.BarEqualsToken, ts.SyntaxKind.BarToken],
  [ts.SyntaxKind.CaretEqualsToken, ts.SyntaxKind.CaretToken],
  [ts.SyntaxKind.LessThanLessThanEqualsToken, ts.SyntaxKind.LessThanLessThanToken],
  [ts.SyntaxKind.GreaterThanGreaterThanEqualsToken, ts.SyntaxKind.GreaterThanGreaterThanToken],
  [ts.SyntaxKind.GreaterThanGreaterThanGreaterThanEqualsToken, ts.SyntaxKind.GreaterThanGreaterThanGreaterThanToken],
]);

const call = (name, args) => ts.factory.createCallExpression(ts.factory.createIdentifier(`__nekocBit_${name}`), undefined, args);
const number = n => ts.factory.createNumericLiteral(n);

// For each bit the result is either fixed, copied or inverted. Start at
// op(0, mask) and add the change from flipping each set input bit. Bit i's
// unsigned value is (u % 2**(i+1)) - (u % 2**i). Adjacent terms cancel
// inside a run. Only the compiler walks the bits.
function constantMaskPlan(op, operand, mask) {
  const zero = op === "and" ? 0 : mask | 0;
  const ones = op === "and" ? mask : op === "or" ? -1 : ~mask;
  // Discard fixed output bits above the highest varying bit. For & 0xff00
  // we can truncate directly to 16 bits, then return u - u % 256.
  const width = 32 - Math.clz32(ones ^ zero);
  const modulus = 2 ** width;
  const terms = { 1: [], "-1": [], 2: [], "-2": [] };
  if (zero) terms[1].push(String(zero));
  let above = 0;
  for (let i = width - 1; i >= 0; i--) {
    const change = ((ones >>> i) & 1) - ((zero >>> i) & 1);
    const weight = i === 31 ? -change : change; // int32 sign bit
    const coefficient = weight - above;
    above = weight;
    if (coefficient) terms[coefficient].push(i === width - 1 ? "u" : `u % ${2 ** (i + 1)}`);
  }
  // Factor out the common 2 for XOR and the signed high bit. The sum of
  // all proper remainders is below 2**32. Even after doubling and adding
  // u and the constant, every intermediate stays below 2**34 in magnitude.
  const difference = k => (terms[k].join(" + ") || "0")
    + (terms[-k].length ? ` - (${terms[-k].join(" + ")})` : "");
  if (terms[2].length || terms[-2].length) terms[1].push(`2 * (${difference(2)})`);
  const name = `mask_${op}_${mask}`;
  // Fuse conversion into the shared procedure. The argument is evaluated
  // once, and repeated uses of the same mask share the whole body.
  return {
    expression: call(name, [operand]),
    sources: [`function __nekocBit_${name}(x) {
      if (!(${finite})) return ${zero};
      let u = 0;
      if (x > 0) u = ${positiveUint(modulus)}; else u = ${nonpositiveUint(modulus)};
      return ${difference(1)};
    }`],
  };
}

// This same plan is used for discovery and emission, including compound writes
// to synthesized heap/array reads. Only side-effect-free constant expressions
// are eliminated; every remaining argument is evaluated once, left to right.
export function bitwisePlan(operator, left, right, constantNumber) {
  let name = bitwiseTokens.get(operator);
  let args = right ? [left, right] : [left];
  const needs = new Set();
  const need = name => {
    if (needs.has(name)) return;
    for (const dependency of helpers[name].needs ?? []) need(dependency);
    needs.add(name);
  };
  if (right) {
    const b = constantNumber(right);
    if (["shl", "shr", "ushr"].includes(name)) {
      if (b !== null) args = [left, number(2 ** (b & 31))];
      else { need("power"); args = [left, call("power", [right])]; }
      if (b !== null && (b & 31) === 0) { name = name === "ushr" ? "uint" : "int"; args = [left]; }
    } else {
      const constant = b ?? constantNumber(left);
      if (constant !== null) {
        const operand = b === null ? right : left;
        const mask = constant >>> 0;
        if (mask === (name === "and" ? 0xffffffff : 0)) {
          name = "int"; args = [operand];
        } else if ((name === "and" && mask === 0) || (name === "or" && mask === 0xffffffff)) {
          name = mask === 0 ? "zero" : "all"; args = [operand];
        } else if (name === "and" && (mask & (mask + 1)) === 0) {
          name = "uint"; args = [operand, number(mask + 1)];
        } else {
          return constantMaskPlan(name, operand, mask);
        }
      }
    }
  }
  need(name);
  return { expression: call(name, args), sources: [...needs].map(name => helpers[name].source) };
}
