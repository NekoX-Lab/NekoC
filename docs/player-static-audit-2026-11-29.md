# 播放器静态性能审查：2026-11-29

本文件记录第二轮并行静态审查及候选取舍，以 `6265afb` 为比较起点。
“已落地”表示已进入本轮补丁；全量检查和正式配对结果见[第二轮报告](player-performance-round2-2026-11-29.md)。
第一轮正式数据见[第一轮报告](player-performance-2026-11-29.md)。
下面的候选没有因为出现在表中就获得实现、正确性或整帧加速认证。
行号对应整理时工作区，后续编辑应以所列函数名定位。

## 已落地的工作区改动

| 路径与入口 | 消除的工作 | 成立条件及边界 |
| --- | --- | --- |
| `src/engine/k4decimal/compact/number.rs:14`，`from_decimal` | 常见精确十进制结果无需格式化再解析；有界整数/有理数完成一次正确舍入 | 系数先截为最多 20 位；较大指数、次正规数及有符号下溢保留解析器后备 |
| `src/engine/jit.rs:766`，`h_actor_number_pointer` | 角色变量类型 guard 与数值读取合并；同一操作复用 SSA 数值 | 指针仅在非空分支立即加载，后续不保留容器内指针；写入、通用 helper、合并和操作边界失效 |
| `src/engine/jit.rs:1756`，`clear_boxed` | 已成功 guard 的自更新目标省去重复 tag 读取与清理分支 | 只复用当前操作支配路径上的未装箱事实；未 guard 的旧 Cell 仍释放 |
| `src/player.rs:450`，`Player::frame` | 根据上一帧头大小预留容量，避免尾部容量加固定 1 KiB 仍容不下 JSON 时再次扩容 | 只保存一个大小，最小 1024；大帧后的下一小帧仍可能按旧提示多预留一次，随后收缩 |
| `src/engine.rs:8540`，`ValueExpr::Contains` | 两个已有连续文本直接借用，省两份临时字符串 | `Text::as_flat_str` 不创建新缓存；未展开 rope 和其他 Cell 仍走原转换，保留输入求值顺序 |
| `src/engine.rs:10599`，KN ready 队列 | 一次归一化加两段范围追加，取代每任务取模 | 空任务安全；保留轮转顺序、新任务追加规则及预算语义 |
| `src/engine.rs`，`Op::PenPath` | 直接预留四点，常见有效路径少一次 realloc | 三/四点最终容量同旧路径；只有一点的退化路径每活动角色多预留 48 字节 |
| `web/renderer.js:132`，`visitDrawingStamps` | 三路稳定线性归并取代合并数组、对象展开和排序 | 输入为已校验普通数据；同 rank 保留文本先于图像，旧 fill/image 标志优先级不变 |
| `web/renderer.js:616`，K4 线段提交 | Canvas 路径不再上传未使用的 GL 线段缓冲 | KN 每次仍上传当前数据；58,000 线段可少传 2,088,000 字节，尚不是 GPU 耗时结论 |
| `web/pen-k4.js:5`，画笔与包围盒 | 直接索引代替逐线 `subarray`，单次绘制复用相同 RGB 字符串 | 保留每条 Canvas 属性赋值、圆点和闭合描边；不跨调用缓存 Context 状态 |
| `web/renderer.js:969`，`queueTexture` | 九次直接 f32 写入代替每 quad 数组和 tint 展开 | 认证内部四通道 tint；GPU 布局、满批次及纹理切换顺序不变 |
| `web/renderer.js:252`，`textureLimit` | 同 GL context 的纹理上限只查询一次 | 按 GL 对象身份隔离，新 context 重新读取；不跟踪其他 GL 状态 |
| `web/renderer.js:1287`，`softMeshUVAt` | 三次顶点索引代替每三角形的临时 `map` 数组 | 逆序、退化阈值、算术次序和透明穿透保持不变 |
| `web/renderer.js:346`，造型加载 | 像素准备后只上传最终来源，取消立即被覆盖的纹理分配/上传 | K4 SVG 仍使用原九参数 Canvas 栅格结果；失败及取消不保留新纹理 |

Trace 默认关闭门卫作为最后一个 Rust 增量进入补丁，已通过门卫专项测试、全量检查和隔离配对测量。
已有逐位数值、Cell/错误时点、完整 Canvas 调用、f32 打包、素材像素和资源释放的独立对照测试。
浏览器实际像素测试若未运行，仍应标为跳过，不能由 stub 轨迹替代。

## 证据口径

- 静态分配、调用次数、复杂度和真实目标码可以证明“存在重复工作”，不能直接证明整帧速度比。
- 独立 CPU 探针与主任务的编译/测试有重叠，所有探索计时仅用于筛选；保留负面样本。
- noop Canvas/GL 测量只覆盖 CPU 准备与提交逻辑，不包含栅格化、驱动、GPU、浏览器帧调度或 FPS。
- SDK 摘要比较全部 JSON 字段值（仅去 `execute_us`）及画笔尾部每一字节；原始 JSON 字面量、长度前缀和 padding 由独立编码测试验证。
- 以下优先级综合验证投入、证据强度及适用负载；窄功能的巨大局部收益不等于所有作品都会变快。

## 优先验证：重复工作与局部分配

1. **关闭 trace 时在调用前返回（已实施并验证）。** `src/engine.rs:5486/5530/5541` 的三个 trace 函数在解释器逐指令路径调用。
   release LTO 目标码显示，检查 `Option::None` 前已有较大栈序言；候选为可内联关闭门卫加 cold worker。
   保留启用 trace 的记录顺序、上限和列表变化采样；专项测试验证启用语义，正式隔离计时覆盖默认无 trace 模式。
   证据在 `dist/player-perf2/static-audit/instrumentation/`；该项已有 inline 门卫和 cold/noinline worker，其他下列项仍未落地。

2. **KN 列表复制直接移出独占 Vec。** `src/engine/kn_lists.rs:5` 的 `copy_items` 深复制后又浅复制整个顶层 Vec。
   `Rc::try_unwrap(snapshot)` 成功时可 `into_inner`；根回指导致失败时保留旧浅复制，不能破坏图身份。
   适合反复复制长列表；`tests/kn_r3_partial.rs:134/151/167` 已覆盖自复制、新图和 Object 回指根，另需分配计数。

3. **标量文本长度免物化。** `src/engine/value.rs:178` 的非 Text `text_length` 总先分配字符串。
   Number 可用栈 Ryu 长度，Bool/Null/Undefined/对象类用原 ASCII 拼写长度；List 保留可变、循环和转换语义。
   需要所有 Cell tag、负零、非有限数和极端指数的原表达式对照，以及确定性零分配检查。

4. **渐隐动画移动目标列表而非每帧复制。** `src/engine/visibility.rs:17` 的 `anim.clone()` 复制 `targets` Vec。
   可先借用检查时间，再 `take` 并在未完成时放回同一动画；300 目标的一份列表约 4.8 KB/次。
   不能跳过 done 任务的最后 alpha delta；需验证竞争动画、停止调用者和 clone disposal，并检查缓冲指针复用。

5. **Studio 预览复用渲染专用副本。** `src/engine.rs:5627` 的 `studio_render_snapshot` 仍完整克隆 Sprite。
   现有 `clone_for_frame` 已保留 `NativeSprite::from` 需要的字段，可省造型 ID、变量 SlotMap 和活动填充路径复制。
   需保留方向/flip 修正及 soft mesh 覆盖；作用范围是原生 Studio 预览，不能计为 Web Player 稳态收益。

6. **物理形状签名先借用比较。** `src/engine/physics.rs:1105` 的 `signature` 每次克隆造型 ID。
   可只在 style/两个缩放乘积变化时拥有新字符串；NaN 的原 `!=` 行为及软体同步时点不能改变。
   需分配计数和更换造型、负缩放、禁用/重启的轨迹对照；无物理作品已有立即返回，不承担此成本。

7. **录制验证和哈希减少临时容器。** `src/player.rs:471` 只为验证构造随后丢弃的 repro Input；`src/repro.rs:482` 为 key/标量反复分配编码 Vec。
   可分别增加借用验证及单次哈希内复用 scratch；保留诊断优先级、排序、JSON 转义、JS 数字拼写和 `-0→0`。
   两项仅影响启用录制/复现的路径；不能跳过 typed SDK 验证，需完整输入错误及哈希向量回归。

8. **旧对象数值键判定免格式化。** `src/engine/kn_objects.rs:224` 的 `js_index` 用 `to_string` 校验规范索引，排序多次调用。
   可按 ASCII 位、前导零和 checked u32 解析；排除 `u32::MAX`，覆盖 `+1/01/-0/空白/非ASCII`。
   普通 TS 对象走全局列表堆，不经过该旧对象属性排序，不能借此宣称 TS `obj.x` 加速。

## 需要算法或调度级对照的候选

9. **文本索引避开 UTF-16 临时 Vec。** `src/engine.rs` 的 `ValueExpr::TextIndex` 当前构造两份 `Vec<u16>` 并窗口搜索。
   有效 UTF-8 可 `find/rfind` 后计命中前缀的 UTF-16 长度；保留空 needle、List 特殊分支、非 Text 错误和一次 needle 转换。
   独立 8192 次 JS first/last 对照已相等；仍需 Rust 完整表达式、补充平面字符和官方索引回归。

10. **列表转字符串流式写最终缓冲。** `src/engine/value.rs:188` 的 `text_guarded` 逐项 String、收集 Vec 再 join。
    1024 项探索分配计数：数字列表 1027→11，文本列表 1027→13，输出字节一致；不是墙钟或峰值内存结论。
    保留深度 128、当前路径循环判定、Null/Undefined 元素的空内容和逗号；不能直接复用带新 16 MB 上限的 bounded 转换。

11. **输入分派复用活动任务集合。** `src/engine.rs` 的 `dispatch_held_keys`、`src/engine/input.rs:105`、`src/engine/k4_media.rs:595` 对每实例扫描 tasks。
    有匹配输入时惰性建 `(script,actor)` 集合可消 O(A×T) 检查；确定性操作计数例为 948150 次比较→3000 项建表+301 次查询。
    保留 `!done`、等待占位、4096 spawn 限额及顺序；小任务数可能不划算。非本角色 pointer 匹配还可移出实例循环。

12. **广播预索引事件类型。** `src/engine.rs` 的 `broadcast` 每次广播扫描所有 scripts，可预存原序的 Broadcast 脚本索引。
    仅索引帽子类型，不跳过动态消息表达式副作用；保留 scene、payload 身份、创建及 broadcast-and-wait 结束顺序。
    `clone_index.slots()` 使用 swap-remove，不能直接取代按 sprite slot 升序的 `instances()`。

13. **颜色触碰一次准备有序几何。** `src/engine.rs:7212` 的 `stage_color` 每采样点扫全部 order、线性 `layers.contains` 并重建几何。
    单查询约 2000 点，可在查询内构建原序图层/几何，将画笔前后两段保留，避免跨帧缓存失效问题。
    必须逐字节/逐结果对照半透明叠加、画笔层级、隐藏被查角色、纹理透明、枢轴和 5/5/4 位容差。

14. **感色填充裁剪行及覆盖不透明像素。** `src/engine.rs:7143` 的 `raster_fill` 扫全部舞台行，且 alpha=1 仍逐像素浮点混合。
    可按多边形 Y 界裁剪行，并预算 RGBA 后连续写 span；需保持非零 winding、半像素、ceil、屏外和覆盖顺序。
    仅 `uses_color` 感色栅格获益；先测安全字节写循环，再检查向量化。WASM SIMD128 需能力检测与标量后备，不能无条件要求。

15. **大整数 Prime 换有界确定性算法。** `src/engine.rs:203` 的试除真实生成循环整数 DIV。
    `9007199254740881` 一次约 4745 万次奇数试除，探索约 134–148 ms；这是单个 reporter，不是平均帧时间。
    需核实覆盖 `2..=2^53-1` 的确定性 Miller–Rabin 见证集合，验证强伪素数/Carmichael/范围边界；不能换概率版本。

## 启动、JIT 与传输

16. **复用 Cranelift 编译 scratch。** `src/engine/jit.rs:2442/2444` 每 region 新 Context/FunctionBuilderContext，清空后立即 drop。
    依赖源码明确支持跨小函数复用；成功后保留容量，异常/失败后重建，并限制罕见大 region 的容量峰值。
    比较多短脚本晋级的编译次数、分配和启动 p95；不要计为稳态指令吞吐收益。

17. **跳过必然弃用的独立终端跳板。** `jit_try` 的热度晋级与 `build_region:2367` 会编译只调用一个 reentrant helper 的独立入口，32 次后永久退回解释。
    可在晋级时直接标 `COLD_NEVER`，保留包含有用数值前缀的区域；需完整状态、错误位置、指令数及现有采样策略测试。
    另有无用 locals/local_values 入口 load 和 K4 `sort_by_cached_key` 临时 key Vec，优先级低，需先量绝对成本。

18. **过程可达性扫描追加尾部。** `src/engine.rs:1551` 每波全扫 ops/values 并线性查 definitions，深调用链可能 O(M·D²)。
    两个扫描游标加定义索引可减少重复遍历；每波仍按原 BTreeSet 顺序编译，需完整 `oracle_program` 和首个诊断位置对照。

19. **导入报告用计数 Writer。** `src/bcmkn.rs:33` 仅为 byte_len 序列化整份 JSON Vec 后丢弃。
    同 Serializer/serde_stacker 计数可省输出缓冲，仍有遍历与格式化；保留“紧凑重序列化长度”，不能改为原文件字节数。

20. **扩展帧头只解析一次。** `web/player.js:40` 先解析扩展 metadata，`decodeFrame` 随后再解析同一帧。
    假 socket 调用计数为无扩展 1、有扩展 2；共享弱键缓存可复用已校验结果，不保留历史帧。
    保留校验、Promise 交付前的扩展更新时间及旧连接丢帧；无扩展作品不能记这项收益。

21. **消费 JSON 请求的自有输入。** `src/player.rs` 的 `frame_json/parse_event/apply` 对事件 JSON 和已解码 Costume 再复制。
    内部消费型 apply 可 move，但公共 `frame(&FrameInput)` 的可重复借用语义保留；整请求解析验证后才应用，顺序及 repro 校验不变。

22. **重开仅复用稳定素材；视频按新帧上传。** `web/play.js:109/153/276/281` 重复 load，`renderer.load` 重做派生像素及 GPU 上传。
    最保守的缓存只认相同 `data:image` 内容，仍重置画笔/场景/视频；远程同 URL 可变化，旧 context 纹理不可复用。
    `drawVideos` 每次 render 的视频上传可用新解码帧标志减少；需 seek/load/generation、无 rVFC 后备及释放对照，尚无正式计时。

## 汇编候选的保留条件

23. **Ryu 回读用 u64。** `src/engine/k4decimal/compact.rs:20` 现有逐位 i128 链可先去 ASCII 尾零，再用不超过 17 位的 u64 累加。
    目标码从 mul/adc 链变为 LEA；探索常见数值 34.71→31.33 ms，但短小数 14.68→15.33 ms 回退，暂未采用。
    只能接受当前有限 Number 的 Ryu 拼写；固定格式可有 21 位，必须先去尾零并保留原指数/符号规则。

24. **受限 x64 DIV 同时求商余。** `compact/number.rs:60` 的 u128 除法仍 call `__udivti3` 并乘减求余。
    分母适合 u64 且分子高半小于分母时，单条 DIV 可安全求 53 位商及余数；其他分母/架构必须保留 Rust 路径。
    探索整数混合 22.23→19.80 ms，但极端后备 31.68→33.52 ms 回退；10 万随机操作数对×四算术位等仍不足以宣布真实作品收益。

25. **Even/Odd 位判断取代 fmod。** `src/engine.rs:194/195` 的 `%2.0` 真实生成 fmod libcall。
    指数/有效数位可精确判整数奇偶；需 ±0、非有限数、次正规数、半整数及 `2^52/2^53` 边界和随机位对照。
    探索 100 万次混合查询 6.926→4.273 ms，仅用于筛选；先改可移植标量算法，再考虑直接生成 JIT IR。

持续补位池的新增候选、推翻记录和原始证据另保留于忽略目录
`dist/player-perf2/static-audit/new-findings.md` 及其 JSON 索引。
这些记录不提交第三方作品或官方运行时，也不把尚未实施的方案并入本轮加速统计。

## 持续补位后的新候选

协调池可核对的派发记录包含 63 个独立审查/验证任务及其完成记录，另有 3 个管理/产物任务；
复核和反证也计作任务，不能把任务数当成不同优化点数。首批索引含 40 个新候选、1 个主文重复
和已实施的 trace 项，末批另有 10 个去重候选。很多只有源码证据，均未并入正式提速统计。

| 候选与位置 | 已有证据 | 继续实施前的边界 |
| --- | --- | --- |
| 软体远距离粒子对先判平方距离，`src/engine/physics_soft.rs` | 独立模型/格点 phase 的 127,097 组位级对照；开方计数 523,776→832 | 真实 Particles 差分仍待做，保留原位更新、零距离、NaN 及溢出路径 |
| 无错误时绕过定位 worker，`src/engine/error_location.rs:169` | 归档真实 fat-LTO 对象在 None 判断前有 3 push、80 字节栈帧 | 内层 reporter 返回后须立即定位；只能门控 None，不能跳过已有错误 |
| 音频/语音命令线性归并，`web/audio.js:95` | 实际方法 stub 的游标读取 128,128→1,120，分派轨迹相同 | 公开同步 onDone 可修改帧，是可复现反例；先明确原生帧契约 |
| 对话框帧投影省未来页，`src/engine/stage_dialog.rs:5` | 10 万 ASCII 字符示例每帧复制 1,923 个未来页 String、99,948 字节 | 只能认证 wire/显示字段，Debug 会改变，more 必须保留 |
| KN 丢弃回调结果时免 Vec/排序，`src/engine/kn_async.rs:82` | 4096 个到期 timer 的分配计数 12→0，完整状态位相同 | 保留 NaN 比较、注册 tick、重复 timer 更新和一次/tick 规则 |

独立反证已排除了几类过度简化：公开云回调可经共享 Rc 修改后续数据，不能全局删掉快照；
任务 ID 回绕会破坏二分前提；运动队列出错的当前项可能已经保留；对话框私有字段仍可被 Debug 观察。
这些是候选的约束，不是本轮已修复的缺陷，也没有产生新的整帧速度承诺。
