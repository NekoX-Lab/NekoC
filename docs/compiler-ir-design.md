# TS → Kitten N 编译器重构：从翻译到编译

## 问题

现在的 `compile-ts-bcmkn` 是逐语句翻译：TS 语法树直接变成积木，`--optimize` 只在积木上折叠常量算术（实测几乎总是 `folded=0`）。翻译时的取舍（内联、临时变量、递归帧）都是按 NekoC 运行时的代价定的，NekoC 里全局变量读写几乎不要钱，所以这些取舍在官方运行时里正好选反了。

## 官方运行时的实测代价（2026-12-06）

方法：`node tools/bench/kn-op-cost.mjs --bundle-dir <本地官方编辑器目录>`。脚本读取本机保存的完整 Kitten N 编辑器（页面、主包、运行时包和懒加载分块都来自本地副本，不入库），打开官方 `deterministic` 模式（warp 按迭代次数让出，不受 4 ms 墙钟预算影响），只累计 `OptiRunner.step` 的耗时。每个样例在 `warp` 里循环 2 万次；先预热一次，然后各样例轮流测 7 轮，取中位数。每次运行都核对最终变量值，NekoC 的运行结果与官方一致。

| 样例 | 每轮内容 | 中位耗时 |
|---|---|---|
| empty | 空循环 + 恒假判断 | 15.1 ms |
| globalWrite1 | 写 1 次全局变量 | 283 ms |
| globalWrite2 | 再多写 1 次全局变量 | 432 ms |
| scriptWrite | 改为多写 1 次脚本变量 | 283 ms |
| globalRead4 | 读 4 次全局变量并相加比较 | 230 ms |
| scriptRead4 | 改为读 4 次脚本变量 | 66 ms |
| call | 调用多返回函数（现在生成三层过程和一个临时列表），写 1 次全局 | 350 ms |
| inlineTemp | 现在的内联产物：临时值放全局变量（写 2、读 2） | 544 ms |
| listPush | 每次 `push` 包一层过程 | 128 ms |

换算成单次操作（扣除对照样例）：

| 操作 | 单次代价 | 说明 |
|---|---|---|
| 写全局变量 | 约 7.4 µs | 每次写都会同步向事件总线发送 `variable_update`（官方 `UserVariableImpl.set_variable` → `report_variable_updated`） |
| 读全局变量（含一次加法） | 约 2.7 µs | |
| 写脚本变量 | 测不出差别（< 0.5 µs） | 不发事件 |
| 读脚本变量（含一次加法） | 约 0.63 µs | |
| 过程调用 | 约 1.1 µs | 由 call 与 globalWrite1 之差除以 3 次调用估算，含临时列表 |
| `push`（含一层过程） | 约 5.6 µs | 列表写入同样发 `list_update` 事件 |
| 空循环一轮 | 约 0.76 µs | |

机器负载会让单次结果波动 30% 以上，所以必须交替测量、看中位数；只按样例顺序连续跑会推出负的代价。

结论：

1. 官方运行时里最贵的是**全局变量写入**，约为一次过程调用的 7 倍。“套函数”本身代价不大。
2. 现在的内联把参数和局部变量落到全局变量上，同一段逻辑内联版比三层过程调用还慢约 55%。
3. 脚本变量是官方提供的廉价局部存储：写入几乎不要钱，读比全局便宜约 4 倍。限制见下文。
4. 列表写入也要发事件，每次约 5 µs，列表当临时存储同样不划算。

## 目标结构

```
TS 语法树
  → HIR：带作用域、类型、闭包/对象降级后的结构化程序
  → MIR：基本块 + 值，副作用显式标注（全局变量、列表、角色状态、让出点、广播）
  → 优化 pass（按官方代价模型决策）
  → 积木选择：存储类分配、控制流选型
  → .bcmkn 输出 + 编辑器兼容检查
```

### 存储类

后端为每个 MIR 值和可变局部选择存储，按代价从低到高：

| 存储 | 代价 | 限制 |
|---|---|---|
| 直接嵌入表达式 | 0 | 只能用一次，或是纯且便宜的表达式 |
| 过程参数 | 读很便宜 | 只读；只在过程内可见 |
| 脚本变量 | 读写都便宜 | 按名字存储在解释器里，同一脚本调用的自制积木共享同一份（官方已验证）；不跨脚本；递归时不会按调用层隔离 |
| 全局变量 | 贵 | 用户可见、跨脚本共享；只用于真正的全局状态 |

递归函数里在递归调用之后还要用的局部值，不能只放脚本变量。做法是改成参数传递，或在调用前后保存/恢复（按代价选择）。

### 优化 pass（第一批）

1. 常量折叠与传播，包括比较、逻辑运算和字符串常量。
2. 死代码与无用存储删除。
3. 复制传播，消除只转手一次的临时值。
4. 纯表达式的公共子表达式消除，用于重复读同一变量或属性。
5. **全局写下沉**：把同一个全局变量的多次写合并成区间末尾的一次（先用脚本变量累计）。原先假设 warp 区间里其他脚本观察不到中间值，**实测不成立**：官方运行时的 warp 跑久了会让出，一个 18 秒的 warp 循环里，另一个脚本运行了 5 次并读到了中间值（见下文“进展”）。所以只能对其他脚本和同一脚本的其他实例都碰不到的变量下沉，适用面比预期小得多。
6. 按代价内联：只有在内联后不引入全局临时变量时才内联；有脚本变量可用后，大多数函数又可以安全内联。
7. 循环选型：边界不变的计数循环用 `traverse_number` 或 `repeat_n_times`；`for…of` 不复制源列表，不在每轮重新取长度（列表在循环内不被修改时）。
8. 去掉不必要的递归帧过程和 `temporary_list` 帧。

## 验证方式

- 代价表由 `tools/bench/kn-op-cost.mjs` 产生：官方编辑器目录通过 `--bundle-dir` 显式指定，只读本地副本，官方代码不入库。官方版本更新后重测。
- 每个 pass 必须满足：官方基准变快，NekoC 基准不退化，`editor-compat` 通过，语义测试交给 CI。
- 每个 pass 可以单独开关（类似 `-C` 选项），方便二分定位回归。

### KN 字符串查找与拆分

只有一个执行脚本且内置函数没有被遮蔽时，可以把逐字符循环移到原版字符串积木里。`indexOf` 先比较开头，再复用 `replace` 的前缀保护。原版拆分会把 `"007"` 变成数字 `7`，因此在待查文本前加一个不会匹配查询词开头的非数字字符，取首段长度后减一。`lastIndexOf` 反转允许查找的前缀和查询词再做首次查找，保留重叠匹配。反转前先确认词在已通过 BMP 检查的文本中出现，避免拆开代理对。`split` 在没有截断结果时直接返回原生积木新建的列表。

基线 `44d6b655` 和候选版用同一份源码、`--optimize` 和本地存档的原版分享播放器 `main.0f3db563.js`。默认调度，交替三轮，从首次执行到末次执行的中位数如下。编辑器预览探针 `tools/bench/kn-op-cost.mjs` 也提供对应样例。

| 样例 | 基线 | 优化后 |
| --- | ---: | ---: |
| `textSearch`，靠近末尾命中 | 220.6 ms | 63.6 ms |
| `textLastSearch`，带起点的反向查找 | 255.4 ms | 89.4 ms |
| `textSplit`，不截断结果 | 325.1 ms | 26.2 ms |

原生拆分需要临时列表，额外空间随匹配次数增加。短文本在开头命中时直接返回，避免生成整份拆分结果。

### KN 批量初始化列表

`--optimize` 在全局写下沉之后、循环外提和公共子表达式消除之前识别 `warp` 中的定长初始化循环。原版播放器每次更改具名列表都可能通知舞台。对于初始为空的表，编译器可以预先算出整数序列，让原版 `text_split` 将文本拆成数字，再用 `list_copy` 一次写入。单个数字组成的序列按字符拆分，其他序列用逗号分隔。

只处理启动脚本中连续追加或从零开始逐项写入的循环。循环体不得有其他操作，每轮最多写四张不同的表。先检查表的归属和使用方式，排除可逃逸的引用、可从其他脚本访问的表、克隆及 `tell`。运行时先检查所有目标表的长度，只要有一张非空，就执行原循环，保留已有数据和追加次序。普通循环保留逐帧让出。

只接受 64 到 16,384 次迭代和可精确求值的非负整数运算。任何一步超出 `u32`、除数为零或无法证明下标连续时都保留原循环。每份工程新增的数字文本最多 96 KiB。以空间换时间只对这类初始化有效，加载时间和后续计算仍需分开测量。

可用 `tools/bench/kn-op-cost.mjs` 的 `arrayFill` 和 `listInitPair` 在本地复测。原版分享播放器 `main.0f3db563.js` 默认调度下，12,000 次 `a[i] = i * 2 + 3` 的五轮中位数依次为 490.1 ms（`44d6b655`）、127.9 ms（去掉逐项范围检查）和 6.1 ms（批量写入）。计时从首次到末次脚本执行，排除加载。每轮逐项核对数组。含后续计算的 5,000 以内素数筛从 173.2 ms 降至 150.3 ms。

### KN 动态列表写入

无法预计算的循环仍逐轮运行。若循环体只对一张独占的具名列表追加或替换标量，KN 可以在空表上把本轮读写都转向脚本变量里的临时列表，循环结束时用一次 `list_copy` 更新原表。这样可以省去逐项通知舞台的开销。入口已有数据时，脚本变量直接引用原表，保留元素及内层列表的身份。紧接清空语句的循环可省掉空表判断。

适用范围限于启动脚本及其独占的非递归过程，循环必须直接位于 `warp` 内且有 16 到 16,384 次迭代。每个工程最多改写 32 处。循环内允许纯计算和变量赋值，排除调用、等待、分支、提前退出及可能写入引用的表达式。只要原表的引用逃逸、存在其他访问脚本或临时变量无法使用脚本存储，就保留原路径。临时列表会占用额外空间，复制完成即释放引用。

`tools/bench/kn-op-cost.mjs` 的 `listBuffer` 在原版分享播放器 `main.0f3db563.js` 默认调度下执行 8,000 次动态追加，交替五轮，首末脚本执行间隔中位数从 133.4 ms 降到 66.2 ms。预先写入两项再反复替换首项的对照从 67.3 ms 变为 65.7 ms，未观察到稳定收益。

### KN 固定数组位置

在形如 `a[1] -= i` 的循环中，KN 原版播放器每轮都要校验列表和位置，替换后还会查找列表所属的舞台变量。`src/mir/bulk/slots.rs` 在循环前读出需要的元素，循环内按原顺序读写脚本变量，结束时只把改过的位置各写回一次。原数组保留身份。每次重新进入循环都会重新取值。

只处理启动脚本 `warp` 中至少迭代 8 次的平坦计数循环。数组由标量字面量初始化，所有下标都必须落在初始长度以内。每个循环最多处理 8 个不同位置，整个工程最多 32 个。遇到缩短数组、动态下标、提前退出、其他脚本观察、别名逃逸或无法确认存储类型等情况时保留普通读写。`scalarSlots` 统计改写的位置数。

本地 `tools/bench/kn-op-cost.mjs` 的 `arrayCompound` 使用 12,000 轮、每轮两次复合赋值。在原版分享播放器 `main.0f3db563.js` 的默认调度下，同一份源码开启 `--optimize` 交替运行七轮，首末脚本执行间隔中位数从 366.3 ms 降到 91.5 ms，积木数从 60 增至 67。每轮核对了完整数组和最终总和。

## 迁移顺序

1. 搭 MIR 骨架，先让现有后端从 MIR 生成同样的积木（输出逐字节不变，用现有测试兜底）。
2. 存储类分配：临时值和局部变量改用脚本变量或参数。预期收益最大。
3. 常量折叠和传播、复制传播、死代码删除。
4. 全局写下沉（单独做语义论证）。
5. 内联策略和循环选型。
6. 去掉递归帧过程。

## 进展（2026-12-07）

官方运行时单次代价补测（2 万次迭代，扣除空循环；`kn-op-cost.mjs` 的 `listItem`、`listReplace`、`listInsert`、`listLength`、`callLocal` 用例）：

| 操作 | 单次代价 |
|---|---|
| 读列表项（含比较） | 约 4.1 µs |
| 替换列表项 | 约 3.5 µs |
| 在列表头插入 | 约 3.4 µs |
| 取列表长度（含比较） | 约 2.5 µs |
| 普通过程调用 | 约 1.8 µs |
| 带一个局部变量的过程调用（旧编法：外壳 + 建帧 + 实现） | 约 11 µs |

已做的 pass，均在官方运行时里对比过新旧结果：

1. **自制积木的局部变量改用脚本变量**（前端）：非递归函数编成单个过程，局部变量放进以函数名为前缀的脚本变量，不再建帧列表、不再经过外壳和选择过程。脚本变量在过程和调用者之间按名字共享、每次执行声明都会重置为 0，所以名字必须按函数区分。经回调（例如 `repeatTimes` 的箭头函数）的递归也算递归。`callLocal` 388 ms → 241 ms。
2. **单参数无副作用的 `push` / `unshift` 直接生成列表积木**（前端）：不再包一层冻结求值顺序的过程。`push` 59.9 ms → 48.8 ms，`unshift` 82.3 ms → 66.5 ms。
3. **单次使用的临时变量前推**（MIR，`src/mir/forward.rs`）：只赋值一次、只在下一句输入里读一次、值无副作用的临时变量，把值直接放到读的位置。条件很严，测试语料里 31 个单次使用的临时变量命中 9 个；典型循环约快 7%。
4. **`for…of` 固定长度快路径**（前端，`ts/control-flow.mjs`）：在确认循环期间列表长度不变（数组/字符串字面量、未逃逸且循环体未改长度的私有局部数组，或单脚本无并发且循环体无改长度操作/未知函数调用的共享列表或过程参数）时，不再用每轮重读 `list_length` 和写计数器的 `repeat_forever_until`。非重入、非并发场景用外层 `list_length > 0` 守卫的 `traverse_number`（1 到长度，以 `traverse_number_param` 当索引）；可能并发或递归的场景改用 `repeat_n_times`（避免官方 `runtime_data.arbitrary_data` 按积木 id 全局共享串值）。块级只读循环变量未读时省略 `list_item`，在元素不变且不在内层循环里只读一次时直接嵌入 `list_item`，多次读或元素可能被原地修改（如 `reverse`）时保留变量（非递归函数内自动落入脚本变量）。官方运行时 2 万次迭代交替测 7 轮中位数：`forOfOld` 143.1 ms → `forOfNew` 98.4 ms（约快 31%）。
5. **计数 `for` 循环非常量边界快路径**（前端，`ts/control-flow.mjs`）：复用 `for…of` 的并发与循环体副作用分析，将快路径扩展到 `for (let i = a; i < n; i++)`、`for (let i = a; i < xs.length; i++)`、倒数及正整数常量步长循环。适用条件：Kitten N 目标、`let`/`const` 块级声明、正整数常量步长、循环体不写循环变量、起点可证明为整数（整数常量、`.length`、`Math.floor`/`ceil`/`round`/`trunc`、位运算、外层范围变量或不可变整数变量）且终点表达式在循环期间不变（终点变量与列表长度不被循环体、别名、未知函数调用或并发脚本修改）。非整数终点配合严格不等号按 `Math.ceil(to) - 1` / `Math.floor(to) + 1` 换算并由外层 `controls_if` 守卫 0 次迭代与 `NaN`。非并发/非递归场景用 `traverse_number`，可能并发或递归场景改用 `repeat_n_times` + `__for_local_` 局部计数器（自动落入脚本变量/帧槽）。不满足条件时保守回退到 `repeat_forever_until`。官方运行时 2 万次迭代交替测 7 轮中位数：`forCountedOld` 91.0 ms → `forCountedNew` 33.6 ms（耗时下降 63%）。
6. **按官方代价调整内联策略与数组辅助函数脚本变量**（前端，`ts/compile-ts.mjs`）：
   - 实测结论：单次读纯表达式直接内联已最优（`inlineExpr1` 29.7 ms vs `procParam1` 36.6 ms vs `procScript1` 47.5 ms），廉价实参多次读亦然（36.9 ms vs 43.5 ms）；但四类场景旧策略明显偏慢：
     1. 带参数且含局部变量的语句函数（`simpleStatement`）内联时会生成 `kn-proc-choice-*` 过程，导致过程内局部变量无法被 MIR 提升为脚本变量而落成全局变量；改为直接编成 `scriptLocals` 过程（排除 `setPenColor` 字段包装、递归与事件捕获）。`inlineStmtLocal2` 208.0 ms → 141.3 ms（-32%）。
     2. 无局部变量、所有非常量实参均无副作用/无列表读取且在函数体内不被改写、形参只读一次且不在循环/回调内的语句函数，跳过（函数体含调用或循环时，循环每轮让出、调用可能改写全局变量，实参里的全局变量不直接代入） `evaluatedStatement` 直接代入实参。`inlineStmtParam1` 116.5 ms → 106.8 ms（-8.3%）。
     3. 表达式函数多次读参数且实参含列表读取（`list_item` / `list_length`）时，改为经 `evaluatedValue` 冻结一次实参，避免重复读列表。`inlineExprMultiList` 151.4 ms → 82.7 ms（-45%）。
     4. 非递归且不捕获事件帧的数组/字符串辅助函数（`__arr_*`、`__str_*`、`__map*`、`__filter*`、`__forEach*`、`__reduce*`、`__find*`、`__some*`、`__every*`）以及未被嵌套回调捕获、非递归的 `__cb*` 回调，启用 `scriptLocals` 替代列表帧；经回调递归或被嵌套回调捕获外层局部时仍保守保留帧列表。`arrayIncludes` 484.5 ms → 152.2 ms（-69%），`arrayMap` 184.1 ms → 70.5 ms（-62%），`arrayReduce` 186.3 ms → 63.3 ms（-66%）。
7. **去掉递归函数不必要的帧过程**（前端，`ts/recursive-frames.mjs`、`ts/compile-ts.mjs`、`ts/control-flow.mjs`）：
   - 做了什么：在积木图上对递归函数做反向活跃分析，只读形参继续直接走过程参数；在可重入调用之后不再被读的局部变量（含内部临时/循环变量）放进脚本变量；在可重入调用之后仍活跃的局部变量，在该调用点经辅助过程参数在调用前冻结、调用后恢复脚本变量（并共享一个返回暂存脚本变量用于 `ROUND` 调用），省掉外壳过程与每次调用新建的 `temporary_list` 帧。若函数没有任何跨调用存活的局部变量（如 `fib`），直接编成单个过程；同时在 `ts/control-flow.mjs` 中禁止递归函数使用全局共享状态的 `traverse_number`。
   - 适用条件：Kitten N 目标、直接递归或互相递归、无事件帧捕获/类生成/对象槽/数组或回调辅助函数、函数名未作为值传递、且不含 `callProc`/`callReporter`/`forRange`/`tell`/`setTimeout`/`setInterval`。
   - 回退情况：经回调递归（`repeatTimes`、`.map` 等回调）、存在未覆盖语句输入积木、单调用点跨调用存活局部超过 10 个，或按官方实测代价模型估算脚本变量 + 保存参数开销高于帧列表时，保守回退到原有的外壳 + 帧列表编法。
   - 耗时：官方运行时里跑一组递归程序（fib、互相递归、树形递归带跨调用局部、循环里递归、汉诺塔、中途 return、gcd），结果与 JS 一致，`OptiRunner.step` 累计约 23.1 ms → 14.3 ms；测试语料 113 个可编译样例新旧前端运行结果全部一致。
8. **公共子表达式消除（CSE，单语句 + 跨语句）**（MIR，`src/mir/cse.rs`）：在 `forward::forward_single_use` 之后、`storage::promote_temporaries` 之前运行。在满足 `storage` 脚本变量提升条件的单个事件脚本内（非过程定义工作区、非 `procedures_*` 根、`body_of` 唯一）以及独占非递归被调过程 `P(S)` 内：
   - **跨语句 CSE**：在同一语句链里找出不含让出点（等待、非 warp 循环、过程调用、异步积木、广播并等待等）、不含循环（含 warp 内 counted 循环）及未知积木的连续区间 `R`（允许 `controls_if` 等分支结构及无循环 `warp`），若同一未提升全局变量、同一纯索引 `list_item(L, e)` 或同一 `list_length(L)` 在 `R` 内按执行路径重复读 ≥ 2 次（满足 `orig + k * 0.63 < k * orig` 代价模型）且 `R` 内没有写入该变量/列表或 `e` 依赖的变量/列表的积木，则在 `R` 首句前插入 `variables_set __nekoc_ts_cse_<n> = <expr>` 并替换为读取该临时变量（对 `list_item` 额外要求至少一处必达读取以避免越界推测求值；确认全部新建临时变量均可由 `storage::promote_temporaries` 提升为脚本变量，否则整根回退）。
   - **单语句 CSE**：若普通单次求值语句的纯输入表达式树里（无过程调用、无副作用/让出积木）同一未提升全局变量读 ≥ 3 次，或同一 `list_item`/`list_length` 读 ≥ 2 次，同样提到该语句前（保守排除写入同一变量/列表及别名写、循环/等待条件与含 `elseif` 的 `controls_if`）。
   - 实测：单语句版在 113 个可编译样例上 `same=113 diff=0 optfail=0`，命中 6 个文件（共 6 处）；官方运行时单语句实测（2 万次迭代，每轮 `total += y * y + y + a[2] * a[2]`，交替 3 轮）：约 394 ms → 约 306 ms（约快 22%），结果一致。扩展跨语句与 `P(S)` 后，113 个可编译样例 `same=113 diff=0 optfail=0`，`cse` 命中由 **6 个文件**提升至 **32 个文件**（`samples/pen_display_columns.ts` 达 `cse=194`、`samples/pen_polyhedron.ts` `cse=54`、`samples/pen_display_fast.ts` `cse=31`、`tests/fixtures/ts-share-objects.ts` `cse=17`、`tests/fixtures/tsmap.ts` `cse=16`、`tiny_lm.ts` `cse=12` 等），命中最多的 `samples/pen_display_columns.ts` 优化产物通过 `editor-compat.mjs`（`ok: true`）；跨语句部分官方运行时实测：warp 循环体内跨语句重复读一个会被另一个脚本改写的全局、重复 list_item 和 list_length，新旧结果一致；耗时 792.4/788.8 ms 降到 610.6/590.7 ms。前提“warp 只在循环迭代边界让出”也实测过：warp 循环体先写 g=1 再连读两次，另一个脚本每帧写 g=100，25 秒内让出约 60 次，150 万次迭代里两次读不一致和读到 100 的次数都是 0。
9. **常量传播、字符串/比较折叠与无用存储删除**（MIR，`src/mir/constprop.rs`、`src/mir/fold.rs`）：在 `optimize_report_for_kn` 中于 `forward::forward_single_use` 前后迭代运行 `constprop::propagate_constants` 与 `fold::run`，随后运行 `constprop::eliminate_dead_stores`（再接 `cse` 与 `storage`）。适用条件：仅处理匹配 `storage::LOCAL_PREFIXES` 且不在 `initialValues` 中、不带脚本变量描述符的编译器临时变量（绝不处理用户变量和 `__` 开头的库变量）；常量传播要求整个报告仅有一次 `variables_set`、无 `change_variables` 等其他引用、赋值右侧为有限 `math_number`/`text`/`logic_boolean` 字面量、且所有 `variables_get` 都在同一非过程事件脚本内结构上严格受该赋值支配（不跨 `if`/`else`/循环体向外支配，也不跨越未知槽位）；无用存储删除要求全报告无任何读或其他引用、且赋值右侧为无副作用/无调用的纯表达式树（支持删除后级联清理）；`fold.rs` 新增全字面量 `text_join` 折叠与同类型字面量 `logic_compare` 折叠（文本按 Kitten N 的 UTF-16 码元字典序与严格类型相等，混用类型组合不折叠）。对比语料 113 个可编译样例全部结果一致（`same=113 diff=0 optfail=0`），其中 `propagated` 与 `dead stores` 均命中 2 个文件（`samples/inline_function_locals.ts`、`tests/fixtures/tsargorder-defaults.ts`，后者进一步触发 `folded=1, removed=4, simplified=1`），`folded` 共命中 22 个文件，`cse` 命中 6 个文件。官方运行时耗时待测。
10. **全局写下沉（安全子集）**（MIR，`src/mir/sink.rs`）：在 `cse::eliminate_common_subexpressions` 之后、`storage::promote_temporaries` 之前运行（统计字段 `sunk`）。先统计 113 个可编译样例中的安全候选全局变量（非 `LOCAL_PREFIXES` 且非 `__` 开头的用户变量；整份报告内所有引用都在同一个非并发 `on_running_group_activated` 事件脚本中、不在过程/其他脚本/`show_hide_variables`/监视帽子/`tell` 体/含 `mirror` 克隆的角色启动脚本中）：共命中 73 个文件、304 个候选变量，其中 19 个文件、35 个变量在循环体内被写。对存在写操作且满足收益条件（循环体内写、写 ≥ 2 次或读 ≥ 2 次）且控制流安全（无未知语句槽、无带过程调用或异步叶子的循环/等待条件、无循环外 `break`/`continue`）的候选变量，在脚本开头加载 `__nekoc_ts_sink_<n> = 全局`（确认可由 `storage` 提升为脚本变量），脚本内读写改用影子脚本变量，并在脚本末尾、显式让出/等待、过程调用/异步输入语句、`stop`/`restart`/返回、非 warp 循环的 `break`/`continue`、非 warp 循环体末尾以及最外层 warp 循环结束处插回 `全局 = 影子`（warp 循环内部不插回）。对比语料 113 个可编译样例全部结果一致（`same=113 diff=0 optfail=0`），`sunk` 命中 45 个文件（共下沉 125 个变量，含 `pen_display_fast.ts`、`pen_polyhedron.ts`、`three_body.ts`、`tiny_lm.ts` 等）。官方运行时实测：warp 内 2 万次累加两个全局变量，303.7/290.3 ms 降到 43.3/44.6 ms（约 6.7 倍）；普通循环每轮让出、每轮都要插回，耗时基本持平（2022/1840 ms 对 1983/1925 ms，在波动范围内）。另起一个启动脚本在中途读结果变量，两种编译结果一致。**扩展到单脚本调用过程与前端普通全局**（`src/mir/sink.rs`、`src/mir/storage.rs`）：利用官方运行时“同一脚本调用的自制积木共享同一份脚本变量”的语义，允许全局变量与 `storage` 临时变量跨越非并发启动脚本 `S` 及其独占的非递归被调过程集合 `P(S)`（`P(S)` 内过程仅被 `S` 及 `P(S)` 调用，排除递归与 `tell` 体调用），同时放开已确认的 TS 前端普通全局（如 `__flow_*`、`__objectTarget*` 等，仍排除库变量）；在 `S` 开头声明并加载影子脚本变量，`S` 与 `P(S)` 内读写改用影子，调用 `P(S)` 内部过程前不再写回，过程内等待/非 warp 循环末尾/`stop`/调用 `P(S)` 以外过程前仍照常写回。相比 `mir-hoist` 基线，113 个可编译样例 `same=113 diff=0 optfail=0`，`sunk` 由 45 个文件 / 125 个变量提升到 61 个文件 / 585 个变量（新增命中 16 个文件、合计多下沉 460 个变量，其中 `tiny_lm.ts` 2 → 238、`pen_polyhedron.ts` 3 → 60），`tiny_lm.ts` 优化产物通过 `editor-compat.mjs`（`ok: true`）；官方运行时实测（跨过程部分）：启动脚本调用的非递归过程在 warp 和普通循环里累加两个全局变量，另一个启动脚本同时运行，新旧结果一致，过程里读到的影子变量值正确（同一脚本调用的过程共享脚本变量）；耗时 187.8/181.8 ms 降到 169.5/172.3 ms。**写回精确化与前端/模块 `__` 全局变量放开**（`src/mir/sink.rs`）：基于保守前向数据流传播“脏集合”（分支取并集、`warp` 循环按入口 = 循环前 ∪ 循环体末尾/continue 迭代求不动点、追踪 `break` 跳出循环的脏集合、统计 `P(S)` 过程是否沿全部正常返回路径必然写回以在单次无条件调用返回后清空调用方已写回变量），各写回点只写回自上次写回或加载以来可能被写过的影子变量；同时核实 `samples/kitten-n-0.27.4.bcmkn`（`variablesDict` 为空）、`ts/` 与 `src/` 无按名字特殊处理的内置库变量后，放开 `__pd_*`、`__pf_*`、`__pc_*`、`__arrDestructure<数字>`、`__discardTimer` 与 `__flow_<数字>(_value|_case)`，其余 `__` 名称（含 `__nekoc_pack_*`、帧与未知 `__` 变量）保持排除。113 个可编译样例 `same=113 diff=0 optfail=0`，`sunk` 增至 62 个文件 / 644 个变量（`pen_display_fast` 5 → 31、`pen_polyhedron` 60 → 78、`pen_display_columns` 1 → 14、`pen_display` `hoisted` 1 → 13），113 个产物中目标为下沉变量的写回积木总数由 3,796 降至 1,746（`tiny_lm.ts` 2,808 → 772），`tiny_lm.ts` 通过 `editor-compat.mjs`（`ok: true`）。写回精确化没有单独测耗时：省掉的写回主要在普通循环每轮让出处，单帧调度开销远大于一次写全局，测不出有意义的差别；可下沉的变量只有一个脚本使用，其他脚本观察不到中间值，正确性由最终值对比（113 个样例一致）和单元测试保证。
11. **循环不变读外提（LICM）**（MIR，`src/mir/hoist.rs`）：在 `sink::sink_globals` 之后、`storage::promote_temporaries` 之前运行（统计字段 `hoisted`）。面向循环内不变读放宽全局只读分析：允许其他脚本和过程定义**只读**候选全局变量与列表，仅要求整份报告中所有写操作都在同一个非并发 `on_running_group_activated` 事件脚本 `S` 内（有 `mirror` 克隆时不处理角色脚本）、没有任何过程定义写它、且无 `tell`/`show_hide_*`/不可达/非读写或别名逃逸引用；全局变量允许用户变量及确认由 TS 前端生成的普通全局（如 `__nekocObjectHeap`、`__flow_*`、`__objectTarget*`、`__nekocClass_*`、`__nekocMap_*` 等，排除 `__` 库变量与 `LOCAL_PREFIXES`）。在 `S` 中任意目标循环 `L`（嵌套循环取最外层满足条件者）内，若 `L` 的整个子树（`DO` 与条件）不含写该变量/列表的积木、不含未知/扩展积木、且被调过程（传递闭包）也不写它时，在 `L` 前插入 `__nekoc_ts_hoist_<n> = 全局`（每轮路径读 ≥ 1 或总读 ≥ 2）或 `__nekoc_ts_hoist_<n> = list_length(列表)`（`L` 内无动态列表写且出现每轮路径 `list_length` 读），并确认可由 `storage` 提升为脚本变量后改写 `L` 内读取；未命中外层循环的安全 `warp` 区域仍保留原有 ≥ 2 次只读外提。对比语料 113 个可编译样例全部结果一致（`same=113 diff=0 optfail=0`），`hoisted` 命中 12 个文件、共外提 48 处（含 `samples/js_compat.ts`、`samples/kitten4-demo.ts`、`samples/pen_display.ts`、`tests/fixtures/tsmap.ts`、`tests/fixtures/ts-share-objects.ts` 等）。官方运行时耗时官方运行时实测：一个启动脚本在普通循环里读 2000 次、在 warp 里读 2 万次只在本脚本写的全局变量，另一个启动脚本同时读它并改写另一个全局，结果新旧一致（被别的脚本写的那个变量没有外提）；耗时 393.9/418.5 ms 降到 254.6/255.2 ms（与全局写下沉叠加）。
12. **去掉琐碎 `kn-proc-choice-*` 包装过程**（前端，`ts/compile-ts.mjs`、`ts/js-equality.mjs`、`ts/nil-intrinsics.mjs`）：
    - 放宽 `compileInlineExpressionArguments` / `compileEvaluatedInlineExpression` 的纯度判断：将只读原生 API（`getVar`、`scriptVar`、`param`、`rangeValue`、`getList`、`listItem`、`listLength`、`listIndexOf`、`listContains` 及对应句柄方法）与非调用数学/文本原语视为无副作用、不让出、不含过程调用；仅在存在局部捕获、副作用、过程调用或实参/局部含 `list_item`/`list_length`/对象属性读取等较贵操作且被展开多次（含经由内联局部变量传递的多重读取）时保留 `evaluatedValue` 冻结，并对混合参数只冻结需要冻结的参数。
    - 放宽 `compileNativeBinaryExpression`、`jsEquality`、`compileNilIntrinsic`（`Is` / `LooseEq`）和 `withFunctionArguments`：对已知非 `NaN`（扩展至 `.length`、`traverse_number` 范围变量、按位运算、`indexOf`/`lastIndexOf`）的数值相等比较直接降成 `logic_compare(EQ/NEQ)`；对需要保留 `NaN !== NaN` 或混型严格相等语义的 `===`/`!==`/`LooseEq`，当两边均为廉价且无副作用的纯读取（字面量、变量读、脚本变量读、参数读及可解析的纯内联包装）时直接内联有序比较或 `equalityValue`，不经 `evaluatedChoice` 包装。
    - 113 个可编译样例对比：`kn-proc-choice-*` 总数由 4,283 降至 3,255（其中单条返回语句的琐碎过程由 2,188 降至 1,160；`tiny_lm.ts` 727 → 12、`pen_display_columns.ts` 365 → 135、`pen_polyhedron.ts` 78 → 30、`pen_display.ts` 23 → 12）；`samples/pen_display_columns` 与 `tiny_lm` 均通过 `editor-compat.mjs`（`ok: true`）。官方运行时耗时待测。
13. **过程副作用摘要与复合纯表达式 LICM / 跨语句 CSE**（MIR，`src/mir/effects.rs`、`src/mir/hoist.rs`、`src/mir/cse.rs`）：
    - 在调用图上通过 Tarjan SCC 逆拓扑序（自底向上）计算每个过程的传递效应摘要（写的全局变量、脚本变量、`traverse_number` 计数变量、修改的列表含动态/别名写、是否含循环/等待/广播/异步等可能让出、是否含未知积木；递归过程按不动点迭代，未收敛或存在不确定因素保守标记为全效应）。
    - `hoist.rs` 结合副作用摘要穿透循环内不写目标变量/列表的过程调用，并将外提对象从单个全局/列表长度读扩展到复合纯子树（`math_arithmetic`、`math_function`、`math_round`、`logic_compare`、`logic_operation`、`text_join`、`list_item` 等，叶子为字面量、全局/脚本/参数/范围变量与列表读；排除 `random_num`、计时器、传感器、鼠标/键盘等读外部状态积木），在必达路径上按最大不变纯子树与官方代价模型（`cost > 0.63 µs`）外提，同时覆盖单脚本独占非递归过程 `P(S)` 内的循环。
    - `cse.rs` 允许跨语句安全区间 `R` 跨越不让出、无未知积木且不写缓存依赖的过程调用（会让出或含未知积木的调用仍作为边界），并按最大公共纯子树贪心匹配消除重复复合纯表达式（满足必达路径与官方代价模型 `0.5 + cost(E) + k * 0.63 < k * cost(E)`）。
    - 相比 `mir-flush` 基线，113 个可编译样例全部结果一致（`same=113 diff=0 optfail=0`）：`cse` 由 **32 个文件 / 542 处**提升至 **45 个文件 / 815 处**（`pen_display_columns` 290 → 296、`pen_polyhedron` 63 → 97、`pen_display_fast` 37 → 69、`ts-share-objects` 21 → 52、`tsmap` 16 → 37、`ts-nullable` 8 → 34、`r2-tsobject` 11 → 27、`pen_display` 12 → 18），`hoisted` 由 **7 个文件 / 27 处**提升至 **17 个文件 / 83 处**（`tsargorder-splice` 0 → 24、`tsargorder-generic` 0 → 15、`pen_display` 13 → 14、`tsmap` 5 → 6、`tsarrayfix-eval` 0 → 5、`tiny_lm` 0 → 3）；`samples/pen_display_columns`、`samples/pen_display`、`tests/fixtures/tsargorder-splice` 优化产物均通过 `editor-compat.mjs`（`ok: true`）。官方运行时实测：循环里调用只读过程、复合算术表达式重复出现、另有一个被别的脚本改写的全局，新旧结果一致；该例耗时以过程调用为主，新旧都在 745–942 ms 之间波动，测不出差别。后续在 `mir-licm2` 中调整 pass 顺序为 `sink -> hoist -> cse -> hoist`，在 `hoist.rs` 中同步刷新 `promotable` 并对循环/安全 `warp` 外提迭代至不动点（将未被循环及所调过程修改的 `hoist`/`sink` 影子、前端脚本变量与外层 `traverse_number` 值作为不变叶子，将复合纯子树外提到已外提叶子的赋值之后），同时 `cse` 不再为先被外提成脚本变量的读建冗余拷贝；113 个可编译样例 `same=113 diff=0 optfail=0`，相比 `mir-expr` 基线，`hoisted` 由 **17 个文件 / 83 处**提升至 **23 个文件 / 146 处**（`tsmap` 6 → 27、`js_compat` 1 → 13、`ts-nullable` 3 → 10、`pen_polyhedron` 1 → 5、`ts-share-object-lifetime` 0 → 4、`ts-share-object-timer` 0 → 4、`r2-determinism` 0 → 3、`pen_display` 14 → 16、`pen_display_columns` 4 → 6），`sunk` 由 **61 个文件 / 595 处**升至 **63 个文件 / 658 处**，`cse` 由 **45 个文件 / 815 处**降为 **26 个文件 / 517 处**（消除了原先在循环内对后来会下沉/外提的变量建立的冗余缓存），`tests/fixtures/tsmap` 与 `samples/pen_display_columns` 优化产物均通过 `editor-compat.mjs`（`ok: true`）。

14. **按槽位判断列表读的 LICM 与 CSE**（MIR，`src/mir/effects.rs`、`src/mir/hoist.rs`、`src/mir/cse.rs`）：列表读写按目标与槽位建模。对 `replace_list_item(L, 常量j, v)` 按 Kitten N 官方正整数语义规范化常量下标（`"1"`、`"1.0"` 与 `1` 归一为同一 1-based 槽位；`0`、负数、小数、`"last"` 等保守视为非常量），仅作废目标及其可能别名列表的槽位 `j` 读与所有非常量下标读（含 `list_length` / `list_index_of` / `list_is_exist`），不作废其他常量槽位 `k ≠ j` 的 `list_item(L, k)`；动态下标替换、`append`/`insert`/`delete`/`copy`/清空、别名逃逸写及写该列表/槽位的过程调用仍作废对应列表全部读，全局列表并发写检查保持不变。同时结合调用点实参与逃逸分析识别单脚本独占过程 `P(S)` 中由 `temporary_list` 新建且未逃逸的帧参数（如 `__nekocFrame`），使循环与安全区间内不被写槽位的常量读得以按现有代价模型外提或合并。对比 `main` 基线，113 个可编译样例 `same=113 diff=0 optfail=0`：`hoisted` 由 **23 个文件 / 146 处**增至 **28 个文件 / 183 处**，`cse` 由 **26 个文件 / 517 处**增至 **31 个文件 / 581 处**；受影响最大的 `tests/fixtures/tsmap.ts`（`+15`）与 `tests/fixtures/ts-classes.ts`（`+14`）优化产物均通过 `editor-compat.mjs`（`ok: true`）。

15. **数组写入**（TS 前端）。KN 的 `replace_list_item` 遇到超出末尾的位置会追加一项。普通动态写入先保存下标和右值，等右值求完再读一次长度，只在下标是非负整数且不大于当前长度时执行替换。这样保留右值的副作用，也能防止把空洞写成追加。Kitten 4 保留单独的追加分支。
    - 写入 `xs[xs.length]` 且右值无副作用时可直接追加。从零开始、步长为一、每轮只执行 `xs[i] = 纯表达式` 的单脚本原生计数循环可直接替换。初始长度至少为零，每次写入后长度至少为 `i + 1`，因此下一轮不会跳过一项。条件写入、非连续步长与可能并发的循环保留检查。
    - 下标、右值和复合赋值中保存的列表引用与旧值沿用 TS 局部变量的存储分配。非递归过程使用脚本变量，递归或捕获时沿用调用帧分析。不同事件脚本无须通过全局变量交换这些值。
    - 本地对比可用 `tools/bench/kn-op-cost.mjs` 的 `arrayFill`、`arrayRing`、`arrayCompound`，例如指定 `--iterations 12000`。以 `44d6b655` 为基线，本地存档的原版分享播放器 `main.0f3db563.js` 在确定性调度下累计 `OptiRunner.step`，连续填表五轮中位数约 389 → 92 ms，环形更新和复合赋值三轮中位数约 389 → 197 ms、805 → 216 ms。计时不含加载与渲染，逐轮核对最终数组与用户变量。收益取决于循环中写入所占的比例。

实测结论：

- 列表赋值是引用（`b = a` 后改 `b` 会改到 `a`），前推不改变别名关系。
- warp 不是不可打断的：跑久了会让出给其他脚本（18 秒的 warp 循环里，另一个脚本运行了 5 次并读到中间值）。全局写下沉不能依赖 warp。
- 官方运行时中 `traverse_number` 的 `to` 与 `repeat_n_times` 的 `times` 都只在入口求值一次；`traverse_number` 在 `from=1, to=0` 时会倒序迭代 2 次（1、0），必须外包 `length > 0` 守卫，而 `repeat_n_times(0)` 原生执行 0 次。另外 `traverse_number` 的当前值存在全局 `runtime_data.arbitrary_data[block.id]`，并发或递归会互相覆盖。
- 脚本变量在 `warp` 外跨帧让出后保持原值；两个并发脚本里同名的脚本变量互不影响（官方运行时实测）。所以把只在一个脚本里用的值放进脚本变量，不需要在让出点前后另行保存。
- warp 区域里只读全局和列表长度外提到脚本变量：113 个可编译样例命中 0 个文件（现有 warp 区域都含过程调用或修改列表，或变量已被全局写下沉处理），实现留在 `mir-hoist` 分支，暂不合并。

## 从头查找数组元素

原版 KN 的 `list_index_of` 和 `list_is_exist` 都按严格相等比较。前者首次命中时从 1 计数，未命中时返回 0，减去 1 就得到 JS 的 `indexOf`。`includes` 还要匹配 `NaN`，因此可能为 `NaN` 的数字实参先求值一次，只有确实为 `NaN` 时才进入逐项检查。起点不确定或非零、实参有求值顺序风险、其他脚本可能在两次比较之间运行时保留原过程。

同名的字符串和数组方法共用前端的发现阶段。KN 先登记共享辅助过程的签名，再从实际调用出发生成所需的过程和它们的依赖。用户函数和事件回调保持原先的生成规则。KN 组装和 IR 报告按前端分配的编号排列脚本，例如 `b5` 先于 `b13`。辅助过程数量变化不再让并发启动脚本意外换序。含自定义根 ID 的工作区仍按字典序排列。

下表使用本地存档的 KN 分享播放器 `main.0f3db563.js`，与 `44d6b655` 用相同源码和 `--optimize` 对比。默认调度下交替运行五轮，记录从首次到末次脚本执行的耗时中位数，不计资源加载。每轮核对全部用户变量和数组。

| 本地样例 | 原耗时 | 优化后 | 积木数 |
| --- | ---: | ---: | ---: |
| 128 个数字，500 次 `indexOf` 和 `includes` | 876.3 ms | 23.8 ms | 747 → 57 |
| 10 个单词，4500 次 `includes` 和 `indexOf` | 777.2 ms | 60.5 ms | 741 → 51 |

这两组样例主要测查找。可用 `tools/bench/kn-op-cost.mjs` 的 `arraySearch` 和 `arrayWords` 在编辑器预览中复查同一工作量。预览探针使用确定性调度，累计脚本执行时间，和表中计时口径不同。

## 未决问题

- 克隆体里脚本变量的隔离方式。目前 TS 前端没有“作为克隆体启动”帽子，提升和下沉也都避开有克隆的角色脚本，暂不影响正确性。
- 全局写下沉的安全子集：变量只被一个不会并发、不会被克隆的脚本引用，且不可见、不是云变量。值得做到什么程度，要先看真实作品里这种变量有多少。
