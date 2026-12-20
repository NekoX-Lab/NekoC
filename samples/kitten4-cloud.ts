// Kitten 4. Compile with compile-ts-kitten4. A native template can bind
// the three resources to a saved work. The offline player starts at 0 / [].
const visits = cloud.variable("总签到", 0);
const mine = cloud.privateVariable("我的签到", 0);
const guestbook = cloud.list<number>("签到簿");
let count = 0;
let last = 0;
let done = 0;

onStart(() => {
  visits.add(1);
  mine.add(1);
  guestbook.push(mine.get());
  count = guestbook.length();
  if (count > 0) last = guestbook.get(count);
  visits.show();
  done = 1;
  say(`我的签到 ${mine.get()} 次，共 ${count} 条记录`);
});
