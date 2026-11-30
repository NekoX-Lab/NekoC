# 播放器性能优化第四轮：2026-11-30

本轮相对 `8d8df4ddcb870da7cafd28a7304865632816835c` 改动六组代码。正式 Player
负载中，KN Number global、Number item、Null item 的 jit-enabled 组中位数倍率分别为
**4.1990×、3.5596×、2.4677×**；31-bit prime 为 **15.6185×**。近上限53位质数的单次
冷查询为102.92070→0.08665 ms，但它不是稳态吞吐、私有函数延迟或播放器总体 FPS。

全部76行中有 **30个组中位数负项**，均保留。便宜的 factor-3 负控在 jit-enabled 模式
耗时增加 **17.266%**，且三个ABBA block都变慢；常规负载也有3–8%的负向结果。
真实语料的JIT主口径耗时减少1.442%，解释器增加2.007%，不能称所有作品或全部路径加速。
完整样本、分布、负项和哈希见[证据 JSON](player-performance-round4-evidence.json)。

## 版本与构建身份

测量 before 是第三轮冻结版8d8df4dd，after 用本批152份冻结源文件、归档rlib与三个
release程序的哈希识别，不引用未知的本提交SHA。整合分支从main `b37bb78` 创建；该
main 相对8d的变化不改变本次Rust运行时基线。不能将整合动作称为又进行了一轮基准测量。

| 身份 | 记录 |
| --- | --- |
| before rlib SHA-256 | `4771efe5db6f5655f090ab377927d3300b9b7d9c9b9153e307eec6ab2a107e5b` |
| after rlib SHA-256 | `9b3fafa22971e7f3ade803821bdb6bf88f2b3e43db91207890795c655049e2d8` |
| frozen source manifest SHA-256 | `5cb28da48e406bc0958a33197e180cea2d8cf60724f034bc02a2424f2f966135` |
| 程序 | perf-bench、bench-player-sdk、jit-corpus；本轮构建三个程序 |
| 宿主 | Windows x64，Intel Core i7-14650HX，Node v24.12.0 |
| release配置 | opt-level=3、fat LTO、单codegen unit |
| 整合源身份 | integration-source-identity记录152文件通过，另列6份换行形式复制 |

完整可执行文件、源码、runner、input和raw索引保存在evidence；sourceIdentity与release
日志用于关联源码和构建。文件哈希本身不是构建派生证明，也不宣称整个新main仓库与8d相同。

## 已实现的六组改动

| 改动 | 本批实现 | 关键边界 |
| --- | --- | --- |
| JIT模块映射回收 | 最终Jit析构时先清regions，再以Option.take消费真实默认provider的JITModule并free_memory | 不在单个region、restart或terminal helper内回收；入口私有、同步、无suspended native continuation；OS unmap失败仍可能panic |
| Unary静态参数 | 30个无payload变体穷尽映射到静态引用，替代fallback生成点的Box::leak | helper和直接lowering运算不变；删除生成点分配不等于已测出稳态执行收益 |
| deep_clone小memo4 | List/Object的原key用4项内联表，第5项搬入原BTreeMap；标量根直接clone，图worker隔离 | DFS/alias/循环与Midi外包装语义不变，返回前drop memo；容量4未证明最优，溢出成本和退化保留 |
| KN Number/Null转换门卫 | 仅number target且输入为Number/Null时直接复用value.number()，省掉被丢弃的字符串 | Number位模式、Null→+0、输入单次求值不变；Bool/Text/List/Object等保留原路线与错误 |
| 按origin清理clone链 | delete_clone只查所属origin链，保留原retain位置 | 链key、slot复用、任务/绘图/场景清理顺序不变；单origin没有扫描减少，且可能多付lookup成本 |
| 大整数MR9 | 原f64 guard与小值试除保留；大于2^24的奇整数走9-base Miller–Rabin与u128乘模 | witness为2/3/5/7/11/13/17/19/23；接受域仍至2^53−1；共享Unary helper，不是重写prime JIT |

小memo失败临时图的释放次序不承诺与旧BTreeMap逐次相同；本批没有扩大原算法的深递归
支持范围。JIT析构的安全前提若被未来入口导出、同Engine teardown helper或native
continuation打破，必须重新审查。Montgomery与ASM独立内核属于后续候选，未计入本轮
实现或提升数字。

## 正式方法与状态验证

帧式负载共58行：VM18、SDK24、第三轮target10、clone6；统一600帧warmup、600帧
measured、五个fresh-process AB/BA pairs。VM仅计Engine::advance；SDK计完整编码后的
Player::frame。输入应用、帧内native编译/执行和编码在SDK区间内，导入、Program::compile、
start、解码、工作量观察和hash在外。表中ms/帧是每轮总时长的组中位数÷600，不是帧p50。

Numeric另有18行：三个ABBA block，每build六个fresh样本。六值median明确为排序第3、4项
的算术平均；倍率是两组median之比。保留三个block的“两次before之和÷两次after之和”，
只有三个block contrasts，不包装成五对Type7。case使用各自固定frames/warmup/repeats；
两个大数cold case每进程1 query、1帧、0 warmup，和重复查询分组列示。

帧式五对保留逐对倍率及Type7 min/Q1/median/Q3/max：`h=(n−1)p`插值。Numeric保留全部
六次总时长、三个block和范围。减时百分比为`(1−afterMedian/beforeMedian)*100`，负值是
变慢。所有数据不挑轮、不去异常、不跨工作量相乘，没有显著性或总体FPS结论。

正式开始前八gate真实退出0，root agent依据所有worker ACK及无并行编译/测试的状态，
显式传入`--cpu-quiet-confirmed`标志；这不代表人工审核或用户批准，也不表示宿主之后
一直安静。原manifest将执行者写作“human”属于历史措辞误标：冻结原文保留，实际执行者
为root agent，JSON顶层另列来源勘误。每组前后、终点核对source/bin/gate哈希；最终status
绑定manifest。
汇总器实际重读全部raw并核对phase、工作量、状态与哈希，端到端退出0。

普通VM/SDK/第三轮target在同workload/tier内比较所有build与round。Clone和numeric的
实际runner还在tier循环外保持expected，跨两tier比较完整最终JSON和规范化wire；wire
仅移除execute_us并包含drawing bytes。JSON/wire不替代NaN payload或所有内部状态的
位级证明。`jit-enabled`始终是mode名，未收集这些numeric case的实际promotion证明。

## 完整VM结果：18行

| workload | tier | before ms/帧 | after ms/帧 | 倍率 | 减时 % |
| --- | --- | ---: | ---: | ---: | ---: |
| numeric | jit | 0.883952 | 0.919977 | 0.9608× | -4.08 |
| numeric | interpreter | 1.091228 | 1.117715 | 0.9763× | -2.43 |
| list | jit | 0.254332 | 0.255194 | 0.9966× | -0.34 |
| list | interpreter | 0.299116 | 0.299248 | 0.9996× | -0.04 |
| string | jit | 0.181724 | 0.183667 | 0.9894× | -1.07 |
| string | interpreter | 0.211741 | 0.212851 | 0.9948× | -0.52 |
| clones | jit | 0.256305 | 0.262963 | 0.9747× | -2.60 |
| clones | interpreter | 0.275443 | 0.261149 | 1.0547× | 5.19 |
| broadcast | jit | 0.176662 | 0.171310 | 1.0312× | 3.03 |
| broadcast | interpreter | 0.180972 | 0.182897 | 0.9895× | -1.06 |
| recursion | jit | 0.044018 | 0.042157 | 1.0441× | 4.23 |
| recursion | interpreter | 0.164175 | 0.163084 | 1.0067× | 0.66 |
| pen | jit | 0.094686 | 0.095464 | 0.9918× | -0.82 |
| pen | interpreter | 0.278001 | 0.279108 | 0.9960× | -0.40 |
| decimal-division | jit | 1.010693 | 1.008536 | 1.0021× | 0.21 |
| decimal-division | interpreter | 1.242266 | 1.286087 | 0.9659× | -3.53 |
| kn-fill-heavy | jit | 0.124523 | 0.122157 | 1.0194× | 1.90 |
| kn-fill-heavy | interpreter | 0.158678 | 0.155828 | 1.0183× | 1.80 |

## 完整编码SDK结果：24行

| workload | tier | before ms/帧 | after ms/帧 | 倍率 | 减时 % |
| --- | --- | ---: | ---: | ---: | ---: |
| numeric | jit | 0.886079 | 0.893403 | 0.9918× | -0.83 |
| numeric | interpreter | 1.058586 | 1.059851 | 0.9988× | -0.12 |
| list | jit | 0.255233 | 0.264112 | 0.9664× | -3.48 |
| list | interpreter | 0.308869 | 0.306043 | 1.0092× | 0.91 |
| string | jit | 0.183969 | 0.182008 | 1.0108× | 1.07 |
| string | interpreter | 0.220271 | 0.216599 | 1.0170× | 1.67 |
| clones | jit | 0.353177 | 0.348566 | 1.0132× | 1.31 |
| clones | interpreter | 0.359175 | 0.347676 | 1.0331× | 3.20 |
| broadcast | jit | 0.175190 | 0.172348 | 1.0165× | 1.62 |
| broadcast | interpreter | 0.180913 | 0.186636 | 0.9693× | -3.16 |
| recursion | jit | 0.042625 | 0.044585 | 0.9560× | -4.60 |
| recursion | interpreter | 0.174937 | 0.169940 | 1.0294× | 2.86 |
| pen | jit | 0.121654 | 0.127022 | 0.9577× | -4.41 |
| pen | interpreter | 0.310969 | 0.310538 | 1.0014× | 0.14 |
| decimal-division | jit | 1.020403 | 1.026281 | 0.9943× | -0.58 |
| decimal-division | interpreter | 1.193582 | 1.189864 | 1.0031× | 0.31 |
| kn-fill-heavy | jit | 0.268820 | 0.264721 | 1.0155× | 1.52 |
| kn-fill-heavy | interpreter | 0.313234 | 0.309777 | 1.0112× | 1.10 |
| actor-private | jit | 0.155653 | 0.164138 | 0.9483× | -5.45 |
| actor-private | interpreter | 0.371190 | 0.387652 | 0.9575× | -4.44 |
| kn-lines-heavy | jit | 1.182116 | 1.132866 | 1.0435× | 4.17 |
| kn-lines-heavy | interpreter | 1.652111 | 1.602598 | 1.0309× | 3.00 |
| kn-header-heavy | jit | 0.022448 | 0.023796 | 0.9434× | -6.00 |
| kn-header-heavy | interpreter | 0.021532 | 0.020320 | 1.0597× | 5.63 |

## 第三轮target回归：10行

| workload | tier | before ms/帧 | after ms/帧 | 倍率 | 减时 % |
| --- | --- | ---: | ---: | ---: | ---: |
| k4-text-index | jit | 0.711426 | 0.744865 | 0.9551× | -4.70 |
| k4-text-index | interpreter | 0.721548 | 0.717892 | 1.0051× | 0.51 |
| k4-scalar-length | jit | 0.234332 | 0.237155 | 0.9881× | -1.20 |
| k4-scalar-length | interpreter | 0.402979 | 0.396717 | 1.0158× | 1.55 |
| kn-list-copy | jit | 0.649075 | 0.575133 | 1.1286× | 11.39 |
| kn-list-copy | interpreter | 0.503042 | 0.494794 | 1.0167× | 1.64 |
| kn-list-text | jit | 3.772893 | 3.791377 | 0.9951× | -0.49 |
| kn-list-text | interpreter | 3.850643 | 3.868260 | 0.9954× | -0.46 |
| k4-visibility-targets | jit | 0.196085 | 0.189520 | 1.0346× | 3.35 |
| k4-visibility-targets | interpreter | 0.199786 | 0.215147 | 0.9286× | -7.69 |

## Clone生命周期：6行

| workload | tier | before ms/帧 | after ms/帧 | 倍率 | 减时 % |
| --- | --- | ---: | ---: | ---: | ---: |
| k4-clone-single-origin | jit | 0.217030 | 0.215783 | 1.0058× | 0.57 |
| k4-clone-single-origin | interpreter | 0.243378 | 0.243890 | 0.9979× | -0.21 |
| k4-clone-many-origins | jit | 0.247673 | 0.228271 | 1.0850× | 7.83 |
| k4-clone-many-origins | interpreter | 0.256678 | 0.241620 | 1.0623× | 5.87 |
| k4-clone-512-eviction | jit | 0.328094 | 0.324923 | 1.0098× | 0.97 |
| k4-clone-512-eviction | interpreter | 0.319261 | 0.314589 | 1.0148× | 1.46 |

三个clone case每个measured帧执行128次创建与实际deferred disposal或cap eviction，
并核对独立工作量/最终状态oracle；warmup至少4帧的条件由本次600帧满足。
多origin JIT为1.0850×，单origin JIT约1.0058×，单origin解释器0.9979×负项保留。
这与单origin无扫描减少的结构控制相符，但不将整个Player比值归为一个helper的独立倍率。

## Numeric重复查询：14行

| workload | mode | queries/run | before 总ms | after 总ms | 倍率 | 减时 % |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| prime-small-97 | jit-enabled | 491520 | 7.76445 | 7.68535 | 1.0103× | 1.02 |
| prime-small-97 | interpreter | 491520 | 28.66130 | 29.19640 | 0.9817× | -1.87 |
| prime-factor3-large | jit-enabled | 491520 | 5.96055 | 6.98970 | 0.8528× | -17.27 |
| prime-factor3-large | interpreter | 491520 | 27.75670 | 26.84890 | 1.0338× | 3.27 |
| prime-trial-mid-524287 | jit-enabled | 3840 | 1.80890 | 1.82175 | 0.9929× | -0.71 |
| prime-trial-mid-524287 | interpreter | 3840 | 2.03250 | 1.99250 | 1.0201× | 1.97 |
| prime-mr-mid-2147483647 | jit-enabled | 960 | 29.14965 | 1.86635 | 15.6185× | 93.60 |
| prime-mr-mid-2147483647 | interpreter | 960 | 29.02470 | 1.99750 | 14.5305× | 93.12 |
| kn-number-to-number-global | jit-enabled | 491520 | 73.87220 | 17.59300 | 4.1990× | 76.18 |
| kn-number-to-number-global | interpreter | 491520 | 84.23535 | 28.64120 | 2.9411× | 66.00 |
| kn-number-to-number-item | jit-enabled | 491520 | 80.85750 | 22.71535 | 3.5596× | 71.91 |
| kn-number-to-number-item | interpreter | 491520 | 90.80650 | 32.14565 | 2.8248× | 64.60 |
| kn-null-to-number-item | jit-enabled | 491520 | 55.13235 | 22.34145 | 2.4677× | 59.48 |
| kn-null-to-number-item | interpreter | 491520 | 64.93060 | 32.89960 | 1.9736× | 49.33 |

small97、factor3与三个conversion case是30warmup/120measured、4096 queries/frame，
measured共491520 queries；trial-mid和31-bit prime是20/30，分别128与32 queries/frame，
共3840与960 queries。单scalar Null会被KN全局读归零，所以Null case直接从list_item
进入Convert；Number-item使用相同lookup形状。它们没有测量List本身的转换。

**factor3的jit-enabled负控：5.96055→6.98970 ms，耗时增加17.266%**；三个block倍率
约0.8705、0.8616、0.8655，均小于1。另有small97解释器和trial-mid jit-enabled负项。
廉价早退出用例的成本没有被大数收益掩盖。Per-query字段只是摊销Player耗时，包含循环、
计数、帧构造和编码，不是私有is_prime/convert延迟。

## Numeric单次冷查询：4行

| workload | mode | queries/run | before 总ms | after 总ms | 倍率 | 减时 % |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| prime-pseudoprime-341550071728321 | jit-enabled | 1 | 11.57990 | 0.08100 | 142.9617× | 99.30 |
| prime-pseudoprime-341550071728321 | interpreter | 1 | 11.70250 | 0.07915 | 147.8522× | 99.32 |
| prime-max-9007199254740881 | jit-enabled | 1 | 102.92070 | 0.08665 | 1187.7750× | 99.92 |
| prime-max-9007199254740881 | interpreter | 1 | 102.66080 | 0.08875 | 1156.7414× | 99.91 |

每个样本只有一次查询。近上限质数jit-enabled的1187.775×与解释器1156.741×反映该固定
冷输入在完整Player路径中的旧试除与新算法差异，不是native激活、稳态通用倍率或所有
作品FPS。没有为了达到hot threshold给旧版近上限质数case强加数百帧预热。

## 真实作品语料：52成功+1固定错误

同53个固定输入，12帧、seed=1、每帧budget=100000，五对AB/BA。52项全部完成12帧；
`214725822`保留既有list-index错误、完成0帧，排除主时间但不删除失败样本。额外
seed=42/budget=997只运行after做正确性检查，其时间排除性能聚合。

| 主口径：每轮先sum成功52项，再取五轮median | before µs | after µs | 倍率 | 减时 % | 每作品快/慢/等 |
| --- | ---: | ---: | ---: | ---: | --- |
| JIT | 280490 | 276445 | 1.014632× | 1.442 | 28 / 14 / 10 |
| interpreter | 278585 | 284175 | 0.980329× | −2.007 | 28 / 24 / 0 |

辅助口径sum(perfile medians)另为JIT276760→276770 µs（微负），解释器273814→282585 µs。
两种聚合权重不同，不能挑有利口径宣称语料整体获益。Before第5轮和after第2轮明显较慢，
全部保留；JIT逐对总时长比范围0.1743–8.2018，中位数0.9932；解释器为0.1726–9.0295。
这些分布不能仅凭组中位数的小幅差异称为稳定因果收益，也不未经新证据定因于OS噪声、
频率、QoS、allocator或JIT。部分单作品仅整数微秒量级，严格快慢计数不是显著性数量。

语料版本内部检查normalized wire/debug snapshot/JIT snapshot/budget-yield/error parity；
corpus规范化会移除execute_us和budget_yield，再单独比较budget_yield。跨build只有
completed与pinned-error校验，没有state digest，不能声称53个作品新旧全状态相等。
此处计时仍是Engine::advance，编码、快照和比较在外，不能与SDK的毫秒或numeric查询相加。

## Public Cell::deep_clone局部证据

这里直接链接冻结before/after release rlib并调用真实公开方法，不是抽取模型、Engine、
Player或私有KN list_copy。计数由独立插桩程序完成，每库18个fixture；本次1–4个容器
身份的图各省一次alloc和456累计请求字节，5/8容器回退的alloc与请求字节保持；Number/Null仍
为0→0。请求/释放字节不是峰值或最终驻留内存。

另有12个fresh进程、三个ABBA block，每build六样本、18case的真实时间数据；每run为
64个batch总ns÷4096次clone，排除两次warmup batch。计时包含真实clone、black_box与
预留Vec存储，排除构图、校验、输出Drop、循环清理与打印；不与计数程序时间混用。
18个case全数组在evidence，以下保留全部三个组中位数退化：

| 局部case | before ns/clone | after ns/clone | 倍率 | 耗时增加 % |
| --- | ---: | ---: | ---: | ---: |
| chain-5-identities | 392.859 | 451.270 | 0.8706× | 14.868 |
| fanout-5-identities | 278.308 | 405.884 | 0.6857× | 45.840 |
| cycle-5-identities | 392.834 | 396.423 | 0.9909× | 0.914 |

此外54个block比较有14负项，108个相邻AB/BA对比有32负项；后者是诊断分组，不是新增
独立样本。部分时间明显非平稳：number的三block倍率约0.7603/8.9453/0.6712，而六样本
组中位数比为5.9188×；flat-32约1.1097/13.1204/1.1734，组中位数比9.9034×。
这些较大比值不能描述成稳定的helper收益，更不能推算Player/FPS。计数节省、图语义与
时间分布分别解释，溢出后成本也完整保留。

## JIT内存退役：两类互补证据

独立直接native-entry OS测试已单独运行：16轮临时owner真实执行三个region，交替disable
与Engine Drop后检查已知入口地址MEM_FREE，同时survivor仍映射且可执行；1 passed、
0 failed。它在全量suite中保持ignored，单独通过不改写全量1369/4ignored口径。

公开Player映射v1原预设被实际数据拒绝：真实类型是MEM_MAPPED而非MEM_PRIVATE，观测到
4个稳定OS线程而非恰好1。原false/inconclusive结果、四个exit20样本与六个false标志全部
保留，不将其事后表格改成成功证明。

v2先冻结来源/协议，再用同一已编译程序运行四个fresh child（before/after×解释器control/
native），各四个owner×64帧。原Rust程序仍保留legacy-v1的claim=false/exit20；v2的支持
结论来自独立冻结collector的validated校验，不把原进程退出码改写成0。
每native owner实际64 regions、3722804 native_ops，
新增64个来源支持的MAPPED allocation、总262144字节；两解释器control无新增可执行字节。
所有work/最终状态匹配。after的每个候选allocation全extent在dropped census为MEM_FREE；
before则为相同MAPPED属性retained/reused观察。

这是受控owner生命周期下的**互补区间观察**，不精确归属全部JIT code/data地址，不证明
RSS归零或速度提升。连续VirtualQuery不是原子快照，不能排除不可见瞬态ABA；不跨进程
比较数值地址，也不把retained/reused直接当成排除复用的证明。v1与v2及直接入口测试各自
保留范围，memmap2来源与unsafe析构不变量记录在证据索引中。

## 第三轮soft改动的补充公共Player测量

这是第三轮a3b0b38→8d8df4d完整批次的补充，库为9316009b…→4771efe5…，不是第四轮
8d→本批数据，也不是单独sqrt gate归因。3 case×2 mode×5 pair，60个fresh child、30个
oracle；每run8帧warmup+120帧测量，所有128条记录完整，计时字段均有效。

| 第三轮补充case | mode | before ms/帧 | after ms/帧 | 倍率 | 耗时变化 % | 负pair |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| grid | jit-enabled | 3.220245 | 1.456866 | 2.2104× | -54.759 | 0/5 |
| grid | interpreter | 3.194678 | 1.471962 | 2.1704× | -53.925 | 0/5 |
| moving | jit-enabled | 0.041133 | 0.033912 | 1.2130× | -17.557 | 0/5 |
| moving | interpreter | 0.041455 | 0.034009 | 1.2189× | -17.961 | 0/5 |
| collapsed | jit-enabled | 2.429383 | 2.436138 | 0.9972× | 0.278 | 4/5 |
| collapsed | interpreter | 2.440220 | 2.431732 | 1.0035× | -0.348 | 2/5 |

Collapsed接近持平，不作确定收益承诺；jit-enabled有4/5负pair，解释器有2/5，共6负pair。
其中jit-enabled第2对31.958722→9.061956 ms/帧、3.5267×的慢样本完整保留，不能据它
宣称collapsed常态加速。72个耗时分位负项、6个paired-ratio分位小于1和793个逐帧负项
均保留于evidence；逐帧索引匹配不是数千次独立因果实验。

比较覆盖每tier内所有帧的公开soft/debug投影、点/速度/mesh bits、topology与规范wire；
drawing tail为空，不扩大到全部私有physics位或跨tier完整帧oracle。测量段VM脚本
inactive，但持续发布真实soft mesh；jit-enabled不代表hot JIT执行。诊断/输出虽在timer
外，仍可影响后帧cache。此批未记录独立CPU/OS/Node宿主字段，不补造；功能validate-only
的null计时与后续实际timing数据分别保留。

## 验证与修复记录

| 本批冻结代码的正式门槛 | 结果 |
| --- | --- |
| Rust全目标 | 177 targets；1369 passed、0 failed、4 ignored |
| Node全集 | 2695 tests；2604 passed、0 failed、91 skipped |
| fmt/native Clippy/WASM Clippy/typecheck | 全部退出0 |
| release三个程序与sourceIdentity | 退出0；152源文件身份匹配 |
| 正式runner与summary真实FS重验 | 六组完整；summary退出0 |
| 整合到新main的源身份/native Clippy/npm ci | 152文件身份匹配；native Clippy与npm ci退出0 |
| 整合ts_share_objects定向检查 | 7 passed、0 failed；含新main新增的对象长生命周期fixture；退出0 |
| 整合coverage独立检查 | 8 passed、0 failed；退出0 |
| 整合typecheck | 已完成条件命令链确认退出0；保留空日志 |

冻结快照的完整suite数字不扩称为新main上又执行了一遍全集；额外7/7与8/8单列，
不简单加到1369/2604。整合typecheck的空日志本身不证明退出码，其成功结合“只有
typecheck退出0才继续”的已完成条件命令链确认；没有伪造独立status文件。

首次Node全集因coverage文档当前分类不匹配退出1，按AGENTS重新生成后完整重验通过，
原日志保留。Clone fixture的精确JSON零符号oracle与过期注释也在冻结前修正，属于探针/
测试范围，不冒称生产修复。Unary fixture的expression_starts元数据遗漏、deep_clone测试
源快照记录过晚与Ref临时延寿均由静态复核发现后修正，不描述成未发生的实跑故障。

Public probe首次链接缺windows native库搜索路径，补native -L，未修Rust源；过时编译
取消记录保留。首次mapping进程因“空但存在”的NEKOC_JIT被拒绝，只改collector移除环境
变量方式后使用同exe重做。v1假设失败不抹去，v2是另行冻结的协议，不是放宽旧flag冒充pass。
这些旁证的原交接报告曾写“time未执行”，那是当时快照；后续真实12进程time数据另存身份，
不覆盖历史freeze记录。没有为本报告重新编译、测试或计时。

## 证据与风险范围

[Evidence JSON](player-performance-round4-evidence.json)保存完整76行样本、58帧行的Type7、
numeric三个block/六样本、语料每文件计数与时长索引、152份源码及source/bin/input/raw
哈希、public Cell全18case、memory两协议和soft补充数据的独立身份。只含metadata、时长、
摘要和哈希，不含第三方作品、官方runtime bundle、53作品全state或生产源码文本。

所有正负结果和非平稳样本保留，没有显著性阈值进CI，没有跨负载/轮次累计倍率。
大数和转换的固定目标收益、常规路径回退、解释器语料增加、小memo溢出退化与映射回收
分别报告；不以一个有利数据集替代其他范围，也不作所有作品FPS或未来候选已验证的结论。
