# 播放器性能优化第三轮：2026-11-30

本轮在基线 `a3b0b389881deb0c1f7efa6b3b48c79b26b0723d` 上实现 12 项优化。
正式编码 SDK 的四个目标负载中，JIT 组中位数倍率分别为 Unicode 搜索 **5.8409×**、
标量长度 **2.1894×**、列表复制 **2.4379×**、列表文本 **1.9795×**。
这些是各自固定负载的整帧测量，不能相乘，也不能推广为播放器整体 FPS。
常规 VM、SDK、visibility 和冷 JIT 结果包含负项；部分行存在明显多模态，不能只用中位数
声称性能稳定。下表完整保留全部 54 行，原始五对数组和范围见
[机器可读证据](player-performance-round3-evidence.json)。

本报告比较同机的两个 NekoC 版本，不与官方播放器比较，也不叠乘前两轮的倍率。
after 由本轮冻结源码与归档二进制的 SHA-256 标识，逐文件索引见 evidence。

## 版本与构建身份

| 项目 | 身份 |
| --- | --- |
| before | `a3b0b389881deb0c1f7efa6b3b48c79b26b0723d`，已有 SDK driver，无旧版本手动重链 |
| after | 本轮候选，23 份冻结源码/测试/runner 文件；root 与干净验证副本 LF 内容全部相同，release 后再次核对全部未变 |
| 独立测试修正 | `tests/extensions.test.mjs` 使用 mock clock 和 clearTimeout spy；发生在 release 后，运行时源码/二进制未变，另存哈希 |
| 工具链 | rustc 1.93.1，commit `01f6ddf7588f42ae2d7eb0a2f21d44e8e96674cf`；LLVM 21.1.8；Cargo 1.93.1 |
| 构建目标与配置 | `x86_64-pc-windows-msvc`，release `opt-level=3`、fat LTO、1 codegen unit |
| 测量宿主 | Windows x64，Intel Core i7-14650HX，Node v24.12.0 |
| after rlib SHA-256 | `4771efe5db6f5655f090ab377927d3300b9b7d9c9b9153e307eec6ab2a107e5b` |
| before rlib SHA-256 | `9316009b9ffc5926cabba06cb65e74c1291993377937689d0392d95dcb434823` |
| 汇总器 SHA-256 | `d4806ad66964a361e27e3958d6c2b9221a96eef69d44e420bde5a7dd14e401cd` |

完整 source raw/LF-normalized、五个 before/after 可执行文件、runner、input 和 raw sample
索引均在 evidence JSON。源码快照、rlib 与 release 日志用于关联构建；单个二进制哈希
本身不证明源码派生关系。release 日志记录构建完成，不将其耗时纳入性能数据。

## 本轮实现

以下是同一批补丁的实现拆分，不能视为 12 组独立加速比。

| 实现 | 省去的工作 | 保留的关键边界 |
| --- | --- | --- |
| 标量 `Cell::text_length` | Number 用栈上 ryu_js 缓冲，固定 ASCII 标签不再构造 String | Text 仍使用 UTF-16 缓存；List 仍转换；非有限值、−0、指数拼写与旧 oracle 对照 |
| List 文本流式构造 | 逐元素 String、临时 Vec 和 join 改成一个结果缓冲 | 深度 128、当前路径循环检测、空槽逗号不变；不新增 16 MiB 上限 |
| KN `list_copy` | 深拷贝后独占根 Vec 直接移出，省第二次顶层复制 | 根回引用走旧浅克隆回退；共享子图、源隔离不变 |
| K4 TextIndex | UTF-8 find/rfind 取代两份 UTF-16 Vec 和 windows 搜索 | 命中前缀再换算 UTF-16；求值顺序、空 needle、未命中、1-based 返回和错误不变 |
| 空按键集合门卫 | pressed/released 均空时跳过脚本扫描 | released-only、pressed 跨 tick、single-flight 不变 |
| 非 KN `finish_task` 门卫 | K4 跳过无后续动作的 ready.contains | 待完成计数的减法时点和 KN contains/push 顺序不变 |
| Studio `clone_for_frame` | 观察快照不复制 styles、camp、variables、fill_path 等运行时容器 | NativePreview 消费字段、方向/flip 修正、soft mesh 覆盖不变；普通 Clone 不改 |
| Visibility take/restore | 未结束动画复用同一个 targets Vec | NaN start、done 末次斜率、重复/死亡目标和竞争动画顺序不变 |
| Physics signature 借用 style | 稳定形状比较不再复制 String | 保存时才拥有；tuple 的 NaN/±0、soft 切换与清速度时点不变 |
| Soft particle 平方距离预排除 | 远距离 pair 跳过 sqrt | pair/原位更新顺序不变；其余保留旧 sqrt 与末端严格比较，NaN 走旧路径 |
| Error-location None 门卫 | 正常路径保留可内联判断，定位元数据移入 cold worker | Some 仍定位；首次位置保留，新错误重新定位；缺 source 不读 actor |
| JIT scratch 复用 | 成功小区域复用 Context、FunctionBuilderContext 和 signature 容量 | JITModule 与已有代码不重建；失败、None、panic、超限丢弃 scratch；不跨 Engine 共享 |

公开 `append_text(List)` 仍先完整构造再追加，保留嵌套借用 panic 时调用者输出不被部分修改
的行为。TextIndex 的证明以当前有效 Rust UTF-8 表示为前提，不适用于能保留孤立 surrogate
的新表示。JIT 的 codegen 前后规模门卫为 4096 instructions、8192 values、1024 blocks，
是 IR 实体数量限制，不是严格字节内存上限。第 4 轮隔离候选不属于本报告的实现或结果。

## 测量方法与统计

正式稳态统一为 **600 帧预热、600 帧测量、5 对**，冷 JIT 独立为 **0 预热、64 帧、5 对**。
HOT_THRESHOLD=500；600 帧预热为每帧只进入一次的脚本覆盖晋级门槛与编译队列余量。
这一参数不证明任意负载已完全无后续编译。
每个样本使用新进程，顺序 AB、BA、AB、BA、AB；固定虚拟时钟与 seed=1，移除继承的
`NEKOC_JIT`/`NEKOC_JIT_TIMING`。正式测量前停止本地并行编译和探针。

VM 表只计 headless `Engine::advance`。SDK 与专项表计完整编码后的 `Player::frame`，
包含帧内 native promotion/Cranelift 编译、执行与编码；Project load、转换、
Program::compile、Player::start、解码、hash 和工作量观察在计时外。冷组表示冷 native
区域的晋级/编译及后续执行，不表示完整程序冷启动，也不单独测量 scratch 的编译时间。
浏览器/GPU、真实交互延迟均未计入。

表中 ms/帧为**每轮 measured 总时长的组中位数 ÷ measured 帧数**，不是帧延迟中位数。
倍率为 `median(before 总时长) / median(after 总时长)`；减时为
`(1-median(after)/median(before))*100%`，负值表示变慢。evidence 保留五次 before/after
总时长、各轮平均 ms/帧、逐对倍率，以及 Type 7 的 min/Q1/median/Q3/max：排序后
`h=(n-1)p` 线性插值，5 对时 Q1/median/Q3 为排序第 2/3/4 项。组中位数倍率不等于
逐对倍率的中位数。没有显著性或置信区间结论，不挑最好一轮，不删除慢模式样本。

自有 workload 的同一 tier 十次样本检查工作量和最终 JSON 投影；SDK 还检查全部帧的
规范化 wire，其 metadata 只去掉 execute_us，保留其余字段及 drawing bytes。encoded_bytes
因时长文本位数变化不要求相等。round3 各 case 另有独立 JS 工作量 oracle。此范围不是
任意 Cell/f64 位级证明，也没有额外添加两个 tier 之间的 wire 比较。

## 完整 headless VM 结果：18 行

| workload | tier | before ms/帧 | after ms/帧 | 倍率 | 减时 % |
| --- | --- | ---: | ---: | ---: | ---: |
| numeric | jit | 0.879146 | 0.877824 | 1.0015× | 0.15 |
| numeric | interpreter | 1.152204 | 1.130890 | 1.0188× | 1.85 |
| list | jit | 0.271848 | 0.272118 | 0.9990× | -0.10 |
| list | interpreter | 0.332097 | 0.326283 | 1.0178× | 1.75 |
| string | jit | 2.761861 | 2.942178 | 0.9387× | -6.53 |
| string | interpreter | 0.207421 | 0.212229 | 0.9773× | -2.32 |
| clones | jit | 0.253973 | 0.253168 | 1.0032× | 0.32 |
| clones | interpreter | 0.251462 | 0.264955 | 0.9491× | -5.37 |
| broadcast | jit | 0.171113 | 0.179478 | 0.9534× | -4.89 |
| broadcast | interpreter | 0.188925 | 0.190927 | 0.9895× | -1.06 |
| recursion | jit | 0.041963 | 0.043913 | 0.9556× | -4.65 |
| recursion | interpreter | 0.168045 | 0.160722 | 1.0456× | 4.36 |
| pen | jit | 0.088199 | 0.089052 | 0.9904× | -0.97 |
| pen | interpreter | 0.267096 | 0.270103 | 0.9889× | -1.13 |
| decimal-division | jit | 1.027308 | 1.021313 | 1.0059× | 0.58 |
| decimal-division | interpreter | 1.240461 | 1.264980 | 0.9806× | -1.98 |
| kn-fill-heavy | jit | 0.121543 | 0.121476 | 1.0006× | 0.06 |
| kn-fill-heavy | interpreter | 0.157741 | 0.163166 | 0.9667× | -3.44 |

## 完整编码 SDK 结果：24 行

| workload | tier | before ms/帧 | after ms/帧 | 倍率 | 减时 % |
| --- | --- | ---: | ---: | ---: | ---: |
| numeric | jit | 0.906941 | 0.901739 | 1.0058× | 0.57 |
| numeric | interpreter | 1.122549 | 1.124260 | 0.9985× | -0.15 |
| list | jit | 0.271342 | 0.266461 | 1.0183× | 1.80 |
| list | interpreter | 0.316980 | 0.313166 | 1.0122× | 1.20 |
| string | jit | 0.208545 | 0.197529 | 1.0558× | 5.28 |
| string | interpreter | 0.214187 | 0.221634 | 0.9664× | -3.48 |
| clones | jit | 0.342862 | 0.359897 | 0.9527× | -4.97 |
| clones | interpreter | 0.341515 | 0.344979 | 0.9900× | -1.01 |
| broadcast | jit | 0.174113 | 0.168278 | 1.0347× | 3.35 |
| broadcast | interpreter | 0.182551 | 0.179040 | 1.0196× | 1.92 |
| recursion | jit | 0.042745 | 0.040919 | 1.0446× | 4.27 |
| recursion | interpreter | 0.167800 | 0.167477 | 1.0019× | 0.19 |
| pen | jit | 0.119784 | 0.122026 | 0.9816× | -1.87 |
| pen | interpreter | 0.314818 | 0.314599 | 1.0007× | 0.07 |
| decimal-division | jit | 1.047485 | 1.059107 | 0.9890× | -1.11 |
| decimal-division | interpreter | 1.313621 | 1.334599 | 0.9843× | -1.60 |
| kn-fill-heavy | jit | 0.277159 | 0.270791 | 1.0235× | 2.30 |
| kn-fill-heavy | interpreter | 0.319717 | 0.309577 | 1.0328× | 3.17 |
| actor-private | jit | 0.163958 | 0.157265 | 1.0426× | 4.08 |
| actor-private | interpreter | 0.405966 | 0.386445 | 1.0505× | 4.81 |
| kn-lines-heavy | jit | 1.212537 | 1.140943 | 1.0627× | 5.90 |
| kn-lines-heavy | interpreter | 1.583306 | 1.577815 | 1.0035× | 0.35 |
| kn-header-heavy | jit | 0.020563 | 0.021386 | 0.9615× | -4.00 |
| kn-header-heavy | interpreter | 0.022153 | 0.021646 | 1.0234× | 2.29 |

## 第三轮目标 SDK 结果：10 行

| workload | tier | before ms/帧 | after ms/帧 | 倍率 | 减时 % |
| --- | --- | ---: | ---: | ---: | ---: |
| k4-text-index | jit | 4.103172 | 0.702485 | 5.8409× | 82.88 |
| k4-text-index | interpreter | 4.080642 | 0.677076 | 6.0269× | 83.41 |
| k4-scalar-length | jit | 0.494210 | 0.225732 | 2.1894× | 54.32 |
| k4-scalar-length | interpreter | 0.657451 | 0.385877 | 1.7038× | 41.31 |
| kn-list-copy | jit | 1.394468 | 0.571992 | 2.4379× | 58.98 |
| kn-list-copy | interpreter | 1.310032 | 0.597632 | 2.1920× | 54.38 |
| kn-list-text | jit | 7.866168 | 3.973767 | 1.9795× | 49.48 |
| kn-list-text | interpreter | 7.723787 | 3.886709 | 1.9872× | 49.68 |
| k4-visibility-targets | jit | 0.195765 | 0.199045 | 0.9835× | -1.68 |
| k4-visibility-targets | interpreter | 0.210400 | 0.190794 | 1.1028× | 9.32 |

Unicode 搜索每批执行 128 次 first/last/missing 三联查询，haystack 为 4618 个 UTF-16
单元；scalar-length 每批 4000 对可变 Number/Bool；list-copy 每批 64 次复制 2048 个
Number；list-text 每批 128 次转换含 1024 个数值、Unicode 文本与 null 的列表。
Visibility 为 32 个任务作用于 300 个目标，并检查 opacity 进度、dirty actor 输出和指令下界。
这些固定负载覆盖目标路径，不能替代对象/循环引用或完整 GUI 的通用正确性测试。

## 冷 native JIT：2 行

| workload | tier | before ms/帧 | after ms/帧 | 倍率 | 减时 % |
| --- | --- | ---: | ---: | ---: | ---: |
| k4-many-hot-regions | jit | 1.171330 | 1.154677 | 1.0144× | 1.42 |
| k4-many-hot-regions | interpreter | 1.972533 | 1.990142 | 0.9912× | -0.89 |

此表为 64 帧平均值；evidence 同时保留 64 帧总时长。JIT 组总时长中位数为
74.9651→73.8993 ms，1.0144×；解释器为 126.2421→127.3691 ms，0.9912×。
不能据此将约 1.42% 的组中位数减少全部归因于 scratch，也不将其视为已证显著收益。
独立、非配对的 40 帧 promotion 诊断在两版本均记录 64 regions、1,879,604 native_ops，
completed=40、error/difference 为空；诊断耗时完全排除。该旁证证明实际进入了 native
编译/执行，不将带 profile 的时间混进本表。

## 多模态样本与独立 CPU 诊断

完整五对数据存在不能由单个中位数表达的模式变化，以下举例均未删除或替换：

- VM string/JIT 的同一 before 二进制首轮约 0.2075 ms/帧，随后四轮约 2.70–2.96；
  解释器 before 也有首轮约 1.7849、其余约 0.203–0.224 的分离。
- SDK clones/JIT 的 after 前两轮约 4.9057、5.6049 ms/帧，后三轮约 0.3401、0.3405、0.3599。
- Visibility/JIT 的 after 前两轮约 2.6954、2.7235 ms/帧，后三轮约 0.1819、0.1990、0.1968。
- SDK kn-fill-heavy/JIT 的 before 第二轮约 4.1902 ms/帧，其余约 0.260–0.291。

因此 string、clones、visibility 等行只报告原始分布及描述统计，不能只凭中位数称其稳定，
也不能未经证据将慢模式称为 OS 噪声。另行运行的八个 child CPU 诊断复现了模式切换：
完全相同的 before SDK 二进制与输入，整个 child 总 CPU 从 4203.125 降至 281.250 ms，
约 14.944×；两者 CPU/wall 约 77.0% 与 73.6%，八个样本总体约 72–77%。
慢模式消耗更多 CPU 服务时间，纯粹挂起不足以解释差异；这仍不证明执行了更多指令，
也未确定频率、CPU 放置、竞争、插桩或其他具体原因。

该诊断采用 PowerShell 隐藏进程和文件重定向，区别于正式 Node spawnSync 管道；CPU
包含导入、预热、测量、输出及其他子线程，不能精确分配到 measured phase。八个样本的
工作量、最终投影及 SDK wire 与各自正式参考相符，但其时间没有混入或替换任何正式样本。

随后完成独立的固定 CPU 对照，仍只使用原 VM string ABBA、SDK string ABBA，共八个
child，参数、二进制和输入均与正式归档相同。GetSystemCpuSetInformation 的异构记录
选择 Group 0 / logical CPU 2 / CoreIndex 2 / EfficiencyClass 1（API 最高类），并以
logical CPU 3 的同 CoreIndex 确认 SMT；没有使用 logical CPU 2 的 fallback。
仅在创建任何 benchmark child 前将专用 helper 设为 mask `0x4`，子进程自创建起继承
该亲和性，启动后立即读取的八个 child mask 全为 `0x4`、priority 全为 Normal。
没有改变 Codex 进程、child 优先级、QoS 或系统电源设置。

| 固定 logical CPU 2 的独立诊断 | child 总 CPU ms | measured 均值 ms/帧 | CPU/wall |
| --- | ---: | ---: | ---: |
| VM before 1 | 3031.250 | 3.9107 | 45.3% |
| VM after 2 | 3296.875 | 4.5172 | 44.3% |
| VM after 3 | 2906.250 | 3.1430 | 41.1% |
| VM before 4 | 265.625 | 0.3259 | 53.8% |
| SDK before 1 | 328.125 | 0.4880 | 56.6% |
| SDK after 2 | 203.125 | 0.2199 | 46.1% |
| SDK after 3 | 281.250 | 0.2676 | 40.8% |
| SDK before 4 | 265.625 | 0.3474 | 55.1% |

同一 before VM 二进制、输入和固定逻辑核心，总 CPU 仍相差 **11.412×**，user CPU
相差 **12.643×**。因此 P/E 核迁移本身也不足以解释慢态。此批 CPU/wall 约 41–57%，
不能与默认亲和性批次的 72–77% 混为同一分布；固定单个逻辑 CPU 还可能改变竞争和
helper 重定向线程的运行条件。全部八个 child 退出 0，二进制/输入哈希精确匹配，工作量、
完整最终投影和 SDK wire 均与各自正式参考一致。

最终分类为 **observed-unresolved（已观察到、原因未定位）**。同一旧二进制也出现慢态，
既不能仅称为挂起，也不能仅归因于 P/E 核迁移；具体 JIT、allocator、频率、QoS、地址
布局、竞争或插桩原因均未定位。更多 CPU 服务时间不证明更多机器指令，也不提供稳定的
通用倍率。固定 CPU 诊断同样没有替换、剔除或混合任何正式样本。

四个主要目标的 JIT 正式负载各五对倍率均大于 1，组中位数提升较大；结论限定于这些
受测 synthetic 和相应计时范围。其余完整正负分布与未解释模式继续保留，不据此声称所有
作品获益、播放器总体 FPS 提升或已排除系统/运行时风险。本批已验证代码和数据至此封存，
不引入第 4 轮隔离候选或尚未验证算法的提升数字。

## 真实作品语料：52 成功 + 1 固定错误

语料使用 53 个固定输入，每次 12 帧、seed=1、每帧 instruction budget=100000，5 对
AB/BA。52 个成功作品在全部十次运行均完成 12 帧且无错误；`214725822` 始终完成 0 帧，
保留固定 `lists_get_value_bad_index` 错误。主时间口径排除这个已知错误，保留其状态与哈希。
不提交第三方作品内容，evidence 只含 ID、计数、哈希、样本时长及结果文件索引。

| 成功 52 项，逐轮总耗时的中位数 | before ms | after ms | 倍率 | 减时 % | 按作品中位数快/慢/相等 |
| --- | ---: | ---: | ---: | ---: | --- |
| native JIT | 285.427 | 275.435 | 1.0363× | 3.50 | 27 / 16 / 9 |
| interpreter | 285.299 | 276.316 | 1.0325× | 3.15 | 32 / 17 / 3 |

这是 `median(每轮 52 项耗时之和)`。作为不同口径，逐文件中位数之和分别为 JIT
284470→274282 µs、解释器 279642→271730 µs；不能拿它们替换主表。before 第二轮总时间
较高也原样保留。部分单作品时间仅 1–4 µs，16/17 个变慢项是严格数值比较计数，不是
显著退化数量，也不隐藏这些负项。

语料计时只包 `Engine::advance`，编码、快照和校验在外。**版本内部**逐帧检查 normalized
wire/debug snapshot/JIT snapshot/budget-yield/error parity；corpus 规范化会移除 execute_us
和 budget_yield，再单独比较 budget_yield。双错误路径还比较错误文本与两种 snapshot。
**跨版本**只核对 completed 帧数与固定错误 oracle；冻结 driver 没有跨构建 state digest，
不能声称 53 个作品新旧全状态相等。另有 seed=42、budget=997 的 after-only 正确性检查，
仍为 52 成功 + 同一固定错误，其所有时间排除在性能聚合之外。

## 局部机制证据

以下均为独立局部探针，不能换算成整帧或 FPS，也没有混入正式数据。

| 局部探针 | 已记录结果 | 范围 |
| --- | --- | --- |
| scalar text length | Number(12345.125)、Bool、Undefined、Object、Costume、Midi 分配调用各 1→0；Null 0→0 | 列出的标量输入，非整个引擎 |
| 1024 Number List 文本 | alloc calls 1027→4，累计请求字节 31603→7193 | 输出相同；不是峰值内存 |
| 1024 Text List 文本 | alloc calls 1027→6，累计请求字节 46111→31745 | 输出相同 |
| 1024 Null List 文本 | alloc calls 3→2，累计请求字节 25631→1055 | 输出相同 |
| KN copy，1024 / 65536 项 | 分配调用均 4→3；累计字节 49656→25080 / 3146232→1573368 | 纯 Number copy；对象/循环图由生产回归覆盖 |
| 稳定 physics signature | 10000→0 次 String 分配，15552 组比较/保存位模式检查 | 不包含 Rapier 世界 |
| JIT IR scratch，128 小函数 | alloc 1536→266，realloc 2816→22，累计字节 1026560→20212；IR 相同、checksum=8576 | 只计 IR building、Context.clear、Frontend.finalize；不含后端或 executable memory |

Soft solver 的局部探索为 5 对 AB/BA，输入复制和状态比较在计时外，当时有其他并行工作。
1024 粒子格点 12 步为 43.7198→18.7578 ms（2.331×）；64 运动粒子 120 步为
2.8236→1.9174 ms（1.473×）；**1024 粒子完全重叠** 12 步为
31.4995→32.2852 ms（0.9757×，耗时增加 2.4943%）。负收益保留：重叠场景无 sqrt 可省。
独立四子步计数中格点 sqrt 从 2095104→2560，完全重叠仍为 2095104，运动粒子从
8064→336；计数版本自身的耗时没有参加比较。

这些证据说明省分配/省 sqrt 的具体范围。它们没有单独测出完整 JIT scratch 编译链的前后
时长，也不能由 Error-location 的 inline/cold 属性直接推出正式目标码或独立加速比。

## 验证结果与失败重验

验证在干净副本执行，源码身份与 release 快照关联；本报告编写只读取结果，没有重新执行
测试、构建或计时。

| 最终检查 | 结果 |
| --- | --- |
| Rust 全目标，独立串行批次、`--test-threads=4` | 177 targets；1340 passed、0 failed、3 ignored；退出 0 |
| Node 全集，`--test-concurrency=4` | 2691 tests；2601 passed、0 failed、90 skipped；退出 0 |
| cargo fmt --check | 退出 0 |
| native Clippy all-targets，warnings denied | 退出 0 |
| WASM Clippy，wasm32-unknown-unknown，warnings denied | 退出 0 |
| npm typecheck | 最终重验退出 0 |
| extension mock-clock 定向 / mock 恢复检查 | 16/16 与 17/17 通过 |
| 正式结果汇总器 | 真实文件系统、完整 raw/input/bin 验证退出 0；54 行全部保留 |

首次 Node 全集有 3 个 HateNeko Python 子进程 timeout；降低并发后的重验又暴露一项旧
extension 测试要求 10 ms 真实墙钟内成功的问题。仅 `tests/extensions.test.mjs` 改为 mock
performance.now/setTimeout，并对真实 clearTimeout 做 spy 后再推进 deadline；另验全局
mock 恢复，最终 Node 全集干净通过。首次 Rust 全集有 9 项 TCP/socket timeout，保留
失败日志；独立、限制测试线程的完整重验 177 targets 全通过，不用定向通过替代全集。
这些失败和重验记录都在 evidence 的验证索引中，不将最初失败抹去，也不据此解释正式
性能多模态的原因。

scalar/List 差分、TextIndex UTF-16 oracle、visibility 时间与 Vec 复用、physics signature
位模式、soft solver 逐 substep/callback 对照、error 首次来源与 JIT scratch 生命周期边界
均有相应生产测试。完整 suite 的通过不扩大为全部输入的数学证明；Studio 投影单测也不等于
完整 GUI 渲染验证。soft、value 和 list-copy 提取式局部探针的外壳与依赖范围单独保留。

## 证据与复现边界

[evidence JSON](player-performance-round3-evidence.json) 保存 54 行所有五次样本、逐对比值、
Type 7 范围、语料每文件时长索引、负项计数、固定错误和附加正确性检查状态，以及 source /
runner / binary / input / raw 文件哈希。正式结果来自本地 `dist/player-perf3` 下的
paired-final、sdk-final、round3-steady、round3-cold 与 corpus-final；第三方作品本体不入库。
基于这些已归档结果的汇总不需要重新运行工作负载。

A/A driver smoke、long-warm pen 功能检查、promotion profile、八 child CPU 诊断以及局部
solver/IR 探针都不替换正式配对样本。本轮冷/暖、VM/SDK、语料与局部机制各自保留口径，
没有生成跨范围累计倍率或播放器总体帧率结论。
