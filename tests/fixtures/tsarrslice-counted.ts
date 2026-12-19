// Keep this a single script so KN can use its shared traversal cursor.
const row = [1];
const rows = [row, [2], row];
let calls = 0;
function readRows(): number[][] { calls++; return rows; }
const all = readRows().slice();
const part = readRows().slice(0.9, 2.9);
const tail = readRows().slice(-1);
const empty = readRows().slice(2, 1);
const another = readRows().slice(2, 1);
part[0].push(3);
tail[0].push(4);
empty.push(row);
all.pop();
console.log(calls, rows.length, all.length, part.length, tail.length, empty.length, another.length);
console.log(row.join(","), rows[2].join(","), all[0].join(","), part[0].join(","), tail[0].join(","));

const values = [10, 20, 30];
const bounds = [NaN, -Infinity, -3.1, -1.9, -1, -0.9, 0, 0.9, 1, 1.9, 3.1, Infinity];
for (const start of bounds) {
  for (const end of bounds) {
    const copy = values.slice(start, end);
    console.log(copy.length, copy.join(","));
  }
}
const saved = values.slice(1, 99);
values.pop();
console.log(saved.join(","), values.slice(1, 99).join(","), values.slice(2).length);
values.length = 0;
console.log(values.slice().length, values.slice(0, 2).length, values.slice(-2).length);
