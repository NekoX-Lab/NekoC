// Fixed-work lifetime probe: the Rust harness advances a virtual clock.
// Each callback allocates two objects, while references from startup stay live.
const first = { value: 7, nested: { value: 11 } };
const firstAlias = first;
const nestedAlias = first.nested;
const retained = [first];
const root = { child: first };
const rootAlias = root;
let rounds = 0;

console.log("ready");
console.log(root.child.value);
console.log(nestedAlias.value);

const interval = setInterval(() => {
  rounds += 1;
  const fresh = { value: rounds, nested: { value: rounds * 2 } };
  root.child = fresh;
  firstAlias.value += 1;
  nestedAlias.value += 3;
  rootAlias.child.nested.value += 5;

  if (rounds % 1024 === 0) {
    console.log(rounds);
    console.log(first.value);
    console.log(retained[0].nested.value);
    console.log(root.child.value);
    console.log(rootAlias.child.nested.value);
    console.log(firstAlias === retained[0]);
    console.log(root.child === retained[0]);
    console.log(nestedAlias === first.nested);
  }
  if (rounds === 4096) clearInterval(interval);
}, 1000);
