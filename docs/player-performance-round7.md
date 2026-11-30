# 播放器性能优化最终第七轮

本报告比较 main8d 归档运行时与最终 R7 r2。76行中49正、27负：重复MR质数查询约30×、KN Number转换约3–4×，但52份成功语料的主口径耗时增加2.83%（JIT）和7.36%（解释器）。收益限受测路径，不能称所有作品或播放器总体FPS提升。完整样本、全部负项和独立补充见[证据JSON](player-performance-round7-evidence.json)。

## 基线、最终实现与构建

主baseline是8d归档（rlib `4771efe5…107e5b`），不是更早a3，也不是R6。b37仅有声明的Rust/native源等价证明，不代表b37重建、TS/docs或整个仓库等价。after以156文件的冻结overlay和归档程序哈希识别：source digest `e10f59416e7ef54bf8517b0cb53dbdb57db99742d6efb0eadd06c84901bead3c`；rlib `e5feb38d72e37807123a13159f83762c980d67a13efbe2a5b4743327c39821f4`。

源码发布提交 `cae6d671826090e0ce9fb564e7fd6839b42d3c6f` 已由ROOT完成156项Git blob LF规范化证明（missing/extra0）；原归档来自overlay，并未从该commit重建。报告提交后的最终HEAD源码/CI需另验；原summary的treatment commit字段保持null。

- JIT：最终owner回收真实module映射；Unary无payload参数静态化；每Function复用完整ABI相同的SigRef。显式Floor的非NaN输入走Cranelift floor，NaN原值走旧helper；Ceil/Round保持原路线，最低ISA注册原FloorF64 libcall。
- 数值：KN仅Number/Null→number省去丢弃的字符串，仍调用原number语义；大整数保留入口/预筛/九witness与2^24分界，使用Montgomery域运算及既有factor3早退，无新增手写ASM。
- Clone/回收：按origin清理，实例构造跳过随后丢弃的id/shallow变量表/fill_path；zero-pen入口disposal合批保留原失败prefix、cap和普通删除顺序。
- 图复制最终恢复原BTreeMap，保留scalar入口/冷graph worker/返回前drop memo；inline4及其spill增量已撤下，不把历史checkpoint收益算作最终实现。
- Soft：scalar-first AVX只跳过四lane均已证far、无写入的批次；有限且逐点相等、N≥32时每次重查后跳过无效separation。Text append_to增加两个借用槽、仍按原LIFO溢出Vec，不提前flatten或写cache。

本次实际工具链：Cargo/rustc1.93.1，rustc commit `01f6ddf7588f42ae2d7eb0a2f21d44e8e96674cf`，LLVM21.1.8，Windows x64；`--locked --release --lib`及三程序，jobs1、opt3/fatLTO/1CGU。原build捕获了编译器与继承flags检查，不将其回填到第五轮缺失的历史环境记录。

## 正式MAIN结果与全部负项

58帧行均600warmup＋600measured、五个fresh-process pairs；表述的ms/frame来自每run总时长÷600的五值median，不是帧p50。Numeric另为三ABBA、每build六样本，第3/4项均值作median；各case自己的frames/warmup/queries保留。倍率=before/after，耗时正变化代表退化；原数组、Type7及真实零/null均在JSON，不串乘、不声称统计显著。

| 重复查询（jit-enabled／interpreter） | 组中位数倍率 |
|---|---:|
| prime-mr-mid-2147483647 | 30.124× / 29.156× |
| kn-number-to-number-global | 4.136× / 3.101× |
| kn-number-to-number-item | 3.863× / 2.977× |
| kn-null-to-number-item | 2.595× / 2.108× |

MR2147为每进程30measured×32＝960 queries，warmup20；不是120measured帧。两大数cold case另为1帧/0warmup/1query：max-prime的JIT模式104.12560→0.08715ms（1194.786×），解释器105.32575→0.08510ms（1237.670×）；不能当稳态吞吐、私有函数延迟或native晋级证据。

以下是全部27个MAIN组中位数负项；其余49项及所有逐pair负样本完整保留在JSON。SDK为public Player::frame含编码，VM仅Engine advance，不能跨timer绝对值比较。

| 分组 | workload | tier | 耗时增加 |
|---|---|---|---:|
| vm-steady | numeric | interpreter | +1.453% |
| vm-steady | list | interpreter | +0.413% |
| vm-steady | recursion | jit | +0.027% |
| vm-steady | recursion | interpreter | +0.916% |
| vm-steady | decimal-division | jit | +0.165% |
| vm-steady | decimal-division | interpreter | +1.232% |
| vm-steady | kn-fill-heavy | jit | +3.938% |
| sdk-steady | numeric | jit | +1.021% |
| sdk-steady | numeric | interpreter | +0.922% |
| sdk-steady | list | jit | +1.201% |
| sdk-steady | list | interpreter | +1.175% |
| sdk-steady | broadcast | jit | +2.552% |
| sdk-steady | broadcast | interpreter | +0.131% |
| sdk-steady | recursion | jit | +0.993% |
| sdk-steady | recursion | interpreter | +0.257% |
| sdk-steady | pen | jit | +3.726% |
| sdk-steady | decimal-division | jit | +2.433% |
| sdk-steady | kn-fill-heavy | jit | +1.434% |
| sdk-steady | kn-fill-heavy | interpreter | +1.189% |
| sdk-steady | actor-private | jit | +1.687% |
| sdk-steady | actor-private | interpreter | +1.616% |
| round3-steady | k4-text-index | jit | +4.773% |
| round3-steady | kn-list-copy | interpreter | +0.020% |
| round3-steady | kn-list-text | jit | +0.566% |
| round4-clone | k4-clone-512-eviction | interpreter | +0.260% |
| numeric | prime-small-97 | jit-enabled | +7.232% |
| numeric | prime-factor3-large | jit-enabled | +3.096% |

快慢样本未剔除，例如visibility/J某pair倍率12.921×、many-origins/I某pair仅0.1004×；不据此定因。版本内校验保留normalized wire/debug/JIT/budget/error；语料跨build只比较completed frames和固定错误，没有state digest，不能声称53件全状态相等。

## 固定53份语料

52成功＋固定错误214725822（completed0，lists_get_value_bad_index）全部保留；错误不入主计时。主口径为每轮先求52件execute_us总和、再取五轮median。辅助sum(perfile medians)方向相反，不能择优替换：

| tier | 主median(round sum) µs | 主耗时变化 | 辅助sum(file medians) µs |
|---|---:|---:|---:|
| jit | 288808→296989 | +2.833% | 283856→277522 |
| interpreter | 286686→307793 | +7.362% | 287187→274106 |

JIT单作品28快/16慢/8等，解释器25快/24慢/3等；两tier主paired倍率范围0.4626–2.4601、0.5605–1.9615。after-only seed42/budget997独立正确性不入计时。未提交第三方作品、runtime bundle或53件完整state。

## 独立补充：不同baseline和测量域

- **Soft MAIN8d→final7**：60fresh/30pair，8warmup＋120timed，只有Player::frame在timer内。grid倍率1.218/1.155，collapsed7.348/7.581；moving interpreter反而慢4.668%且五对均负。完整保留1负组、7负pair、847负匹配帧及82负耗时分位指标和长尾。collapsed是有限重合退化control；postwarmup VM inactive，JIT-enabled仅配置，不是AVX/sqrt单项因果或GPU/FPS证明。帧外完整public快照/hash/write仍可能扰动后帧cache。
- **Text R6→R7**：12fresh、234行、六样本/build/三ABBA；全部136负median、404负block、743负adjacent诊断保留，14项仅预登记display。足够容量空prefix下one/two-pending direct append约少70.95%/64.19%耗时；third-pending慢1.03%，flat慢21.59%（4.297→5.225ns），left2048慢9.27%。Cell.text另域，one/two约少49.35%/42.28%，不能混API或称整体Player收益。计数build无增加、468项下降/936项零差，但requested/realloc/freed不是live/peak内存。
- **Floor public R6-after→R7-after**：16行、每行五pairs/600＋600；floor-heavy VM/JIT1.968×、SDK/JIT2.050×，整体10负median/38负pair，ceil/round/abs及interpreter负控全保留，包括5098.3773ms离群。SDK含input/VM/frame/encode/recycling，解码/hash在外；两library还含Text/physics变化，不作Floor单因果。Public oracle仅预登记expected Number0站点接受±0，其余严格；独立Gen bits测试另证，profile诊断不冒充所有timed逐帧晋级证明。
- **最低ISA隔离Gen observer**：48fresh、四组，每侧六样本。minimum floor慢8.295%且三block全负，host abs慢3.353%；host floor1.847×，minimum abs1.029×。循环含C ABI/index/black_box/checksum，编译、严格bits和1024warmup在外；不是最终release/Player私有helper独占延迟，也不能跨ISA绝对值排名。全部2负median/5负block/11负adjacent保留。

四类完整summary/负项/样本及实际hash索引在配套JSON；没有把它们与主76行重复计数。R8 carry/NEG5/ASM等未应用候选不进本次PR或数字。

## 验证、失败历史与接受范围

八项actual gate均0：fmt、native all-target Clippy、WASM Clippy、full Rust、full Node、typecheck、release、sourceIdentity。Rust outer **175 targets/1413pass/0fail/4ignore**；另2个nested child pass，所有footer合计177/1415，不能混称outer。Node **2695total/2604pass/0fail/91skip**。source audit实际核156路径/bytes/SHA/Ordinal digest和stage/integration逐字节，双观察均通过；它不是全仓或原子OS快照。

旧R7在BTreeMap回滚前被ROOT主动停止，不是产品失败或完整通过。r2先观察depth断言失败；release后unchanged compiled exact重验在07:00:29Z通过1/1，首轮no-fail-fast随后07:07:19Z最终101；另起unchanged full retry2于07:29:18Z通过。原日志和相同exe SHA保留，不把资源竞争假设写成已证flake，也不以target pass代full。第五轮原101/web10/full0及其footer计数勘误单列历史，不替当前gate；冻结[第四轮](player-performance-round4-2026-11-30.md)/[第五轮](player-performance-round5-2026-11-30.md)不改。

ROOT正式测量前根据worker ACK显式确认CPUquiet，不是人工批准，也不保证无关OS活动不存在。当前证据支持受测路径与边界内的提升；27个MAIN负项、语料主口径退化和补充负控均限制“通用加速”结论。最终源码publication与后续HEAD CI仍分别验证。
