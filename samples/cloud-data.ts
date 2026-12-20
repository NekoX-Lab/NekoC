// Kitten N. Save a template with public variables “总签到”, “签到簿” and
// “签到簿#2” to bind this example. An unbound build also works offline.
const visits = cloud.variable("总签到", 0);
const mine = cloud.privateVariable("我的签到", 0);
const history = cloud.localList<number>("我的记录");
const guestbook = cloud.list<string>("签到簿", { shards: 2 });
let done = 0;
let stored = false;
let latest = "";
let count = 0;

keyButton("32", "翻看");
onStart(() => {
  visits.add(1);
  mine.add(1);
  history.push(mine.get());
  stored = guestbook.tryPush(`第${mine.get()}次签到`);
  count = guestbook.length();
  if (count > 0) latest = guestbook.get(count);
  visits.show();
  console.log(visits.get(), mine.get(), history.length(), count, latest, stored);
  done = 1;
  if (stored) say(`我的签到 ${history.length()} 次，空格翻看签到簿`);
  else say("签到簿已满或格式有误，原记录已保留");
});

onKey("space", () => {
  count = guestbook.length();
  if (count > 0) say(`共 ${count} 条，最近记录为“${guestbook.get(count)}”`);
  else say("签到簿是空的");
});
