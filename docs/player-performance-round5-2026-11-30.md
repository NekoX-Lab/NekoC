# 播放器性能优化第五轮：历史 checkpoint（2026-11-30）

本报告比较归档第四轮 release 与冻结第五轮 release。它记录历史 component，不代表最终第七轮、clean commit、已合入 main 或 PR 验收。PR122 的后续整合会保留第四轮 checkpoint，再加入最终候选并以最终 head 的完整 CI 判断；本报告不提前接受中间退化。

本批76行完整保留：44正、32负。MR质数2147483647的真实Player重复查询组为 1.9074×（jit-enabled）和 1.8695×（interpreter）；clone512 JIT观察到 1.0514×。同时SDK pen JIT耗时增加6.366%、text-index interpreter增加11.256%，语料主口径两tier均约慢3%。这些结果不能归纳为所有作品FPS提升，也不跨组相乘。

## 实现与版本身份

- 每个Cranelift Function复用完整ABI相同的SigRef：比较CallConv、完整有序AbiParam类型/purpose/extension及返回形状；callee/args/results与effectful guard失效顺序保持，不建立跨Function缓存。
- 53-bit Montgomery Miller–Rabin：浮点入口、2^24分界、小因子预筛、九个有序witness保持；预筛后每整数建一次context，幂和平方留在Montgomery域。本轮生产代码没有引入手写ASM。
- live clone base：38字段明确列出，仅跳过随后丢弃的source id、临时shallow variables和fill_path；其余35字段、逐变量deep_clone、重置、发布和cap行为保留原顺序。

冻结R5 source manifest为153项，SHA256 `d1a30394b4d2b39db30b514218f72de337fb033ac184d59378ab020b700191db`，after identity记录source_unchanged=true，validation/staging的这153项raw哈希已核。它不是全tracked仓库身份。Before记录中的“not yet a committed revision”是原归档的历史字面值；实际归档release哈希始终是比较身份。

R4提交ae740c44a878bee63cd8c84354439dd863e4e2e3另有152项冻结集合的来源证明：14项raw一致、138项仅CRLF→LF后一致；未冻结的wasm Cargo.toml单列。该证明辅助commit provenance，不替代程序/rlib，也不把152项扩成R5的153项。原summary内commit-equivalence=null字段保持不改。

| 归档artifact | before SHA256 | after SHA256 |
|---|---|---|
| bench-player-sdk.exe | `5bb45953396f0e7c4072a129eaa8162875cc47267ef740c8e69458e752a53eea` | `904ddba3335d6969e46c2ab545d7a89e03556696ab2547ab0f853427fe145e41` |
| jit-corpus.exe | `c79f1bfee34ff425442c1ff2eecb32aa279101094d823a2defe6c5afbceef3ce` | `df62068900d9dc64d1a3505140067d23f40db8b02834ddbd1dd763ec0ed67086` |
| libnekoc-90405bd60b970ec4.rlib | `9b3fafa22971e7f3ade803821bdb6bf88f2b3e43db91207890795c655049e2d8` | `7a349c2a1e1904dceccac8bb6edccb756e9e3beeb2d8eef7357bfbb64e85dba8` |
| perf-bench.exe | `995b8035c302ebfdb1a3834212c5b159b6992bff7f64e7d3b3ef15666d130f1f` | `476074b17be10b843e580999b006f9011d89eeea07c531b31436d5539fc44516` |

构建记录明确release三个程序perf-bench/bench-player-sdk/jit-corpus、jobs=2及target_dir。原release的exact compiler/完整环境未在已观察归档中单独绑定，保留历史provenance缺口；不拿后来独立driver的版本或R3/R4记录回填。

## 验证与首次失败

| 检查 | 已完成结果 |
|---|---|
| Rust第二次完整all-target | 177 targets，1385 passed，0 failed，4 ignored |
| Node完整 | 2695 tests，2604 passed，0 failed，91 skipped |
| fmt / native all-target Clippy / WASM Clippy / typecheck | 各自exit0 |
| release三程序 / sourceIdentity | 各自exit0，身份范围如上 |

首次完整Rust确实exit101，仅web_kitten4的kitten4_cli_import_edit_run_export_and_validation_boundaries在本地127.0.0.1连接阶段Os10060。随后源码和test harness不变，原已编译web target重验10/10；它没有代替full。新的第二次完整Rust独立完成exit0，原101及原日志、定向重验身份和新完整日志全保留。没有从这次unchanged重验反推超时的具体根因，也没有将额外定向数相加到完整计数。

completed-gates原文件保留了旧AWAITING/101/partial说明及cpu_quiet_asserted=false字面值；八个当前gate字段已绑定真实exit0。实际formal run manifest另记录root agent在worker ACK和无并行编译/测试后显式传入CPUquiet标志，不是用户批准，也不证明无关OS活动不存在。

> 计数校准：上表177 targets / 1385 passed是含cloud_shared两个child harness footer的aggregate；按每个Cargo Running target段只取末尾footer，外层为175 targets / 1383 passed / 0 failed / 4 ignored / 0 filtered。完整重验仍为真实exit0；原冻结MD、evidence JSON和旧counts原件保留。

## 统计与测量口径

58行帧组均为600 warmup＋600 measured frames、5 pairs；各run先求600帧总ms，再除600。表中before/after为各自5次run的ms/frame中位数，倍率=median(before)/median(after)。逐对倍率数组和Type7 min/Q1/median/Q3/max保留在evidence；Type7用h=(n−1)p线性插值。组中位数之比与逐对倍率中位数不是同一统计量。耗时变化=(after/before−1)×100%，正号为退化。

18行numeric每行3个ABBA block，每build六个fresh-process样本；六值median取排序第3/4项的均值。block contrast比较本block两次before与两次after的总和（等价均值比），不伪造5pairs或五数Type7。queries/run仅指measured，不含warmup；不同case不能共用一个帧参数。实际0计时保留，分母为0的ratio/null保持原样，不补0或删样本。

VM只计headless advance，排除编码/网络/GPU；SDK/target/clone计Player::frame，含其编码范围，虚拟时钟/seed1和诊断位置按原runner。Numeric是摊销Player毫秒/query，不是private函数延迟；jit-enabled只是模式标签，未独立采集promotion证明。单次cold query与重复帧吞吐分开解释。

| 分组 | 行数 | 正项 | 负项 |
|---|---:|---:|---:|
| vm-steady | 18 | 9 | 9 |
| sdk-steady | 24 | 13 | 11 |
| round3-steady | 10 | 3 | 7 |
| round4-clone | 6 | 5 | 1 |
| numeric | 18 | 14 | 4 |

## vm-steady：全部18行

| workload | tier | before ms/frame | after ms/frame | 倍率 | 耗时变化 |
|---|---|---:|---:|---:|---:|
| numeric | jit | 0.914318 | 0.893760 | 1.0230× | -2.249% |
| numeric | interpreter | 1.156166 | 1.161306 | 0.9956× | +0.445% |
| list | jit | 0.278417 | 0.279512 | 0.9961× | +0.393% |
| list | interpreter | 0.327016 | 0.330503 | 0.9894× | +1.066% |
| string | jit | 0.202238 | 0.201803 | 1.0022× | -0.215% |
| string | interpreter | 0.230843 | 0.215951 | 1.0690× | -6.451% |
| clones | jit | 0.280013 | 0.275205 | 1.0175× | -1.717% |
| clones | interpreter | 0.283050 | 0.270062 | 1.0481× | -4.589% |
| broadcast | jit | 0.175804 | 0.180509 | 0.9739× | +2.676% |
| broadcast | interpreter | 0.191575 | 0.187714 | 1.0206× | -2.015% |
| recursion | jit | 0.042617 | 0.043149 | 0.9877× | +1.250% |
| recursion | interpreter | 0.172971 | 0.173237 | 0.9985× | +0.154% |
| pen | jit | 0.099488 | 0.096472 | 1.0313× | -3.031% |
| pen | interpreter | 3.555423 | 3.594807 | 0.9890× | +1.108% |
| decimal-division | jit | 1.009454 | 1.019299 | 0.9903× | +0.975% |
| decimal-division | interpreter | 1.267495 | 1.266931 | 1.0004× | -0.044% |
| kn-fill-heavy | jit | 0.124581 | 0.128798 | 0.9673× | +3.386% |
| kn-fill-heavy | interpreter | 0.161462 | 0.159204 | 1.0142× | -1.398% |

## sdk-steady：全部24行

| workload | tier | before ms/frame | after ms/frame | 倍率 | 耗时变化 |
|---|---|---:|---:|---:|---:|
| numeric | jit | 0.925798 | 0.927957 | 0.9977× | +0.233% |
| numeric | interpreter | 1.162396 | 1.176919 | 0.9877× | +1.249% |
| list | jit | 0.284487 | 0.284585 | 0.9997× | +0.035% |
| list | interpreter | 4.288277 | 4.360586 | 0.9834× | +1.686% |
| string | jit | 0.186570 | 0.186321 | 1.0013× | -0.133% |
| string | interpreter | 0.226166 | 0.216421 | 1.0450× | -4.309% |
| clones | jit | 0.359200 | 0.352583 | 1.0188× | -1.842% |
| clones | interpreter | 0.361493 | 0.354119 | 1.0208× | -2.040% |
| broadcast | jit | 0.183054 | 0.180267 | 1.0155× | -1.523% |
| broadcast | interpreter | 0.188698 | 0.189273 | 0.9970× | +0.305% |
| recursion | jit | 0.044997 | 0.045093 | 0.9979× | +0.212% |
| recursion | interpreter | 0.179144 | 0.174351 | 1.0275× | -2.675% |
| pen | jit | 0.130063 | 0.138343 | 0.9401× | +6.366% |
| pen | interpreter | 0.327508 | 0.328075 | 0.9983× | +0.173% |
| decimal-division | jit | 1.070448 | 1.072964 | 0.9977× | +0.235% |
| decimal-division | interpreter | 1.239908 | 1.235027 | 1.0040× | -0.394% |
| kn-fill-heavy | jit | 0.277741 | 0.278892 | 0.9959× | +0.414% |
| kn-fill-heavy | interpreter | 0.320874 | 0.319086 | 1.0056× | -0.557% |
| actor-private | jit | 0.169119 | 0.166506 | 1.0157× | -1.545% |
| actor-private | interpreter | 4.778468 | 3.018219 | 1.5832× | -36.837% |
| kn-lines-heavy | jit | 1.179256 | 1.167064 | 1.0104× | -1.034% |
| kn-lines-heavy | interpreter | 1.696102 | 1.703396 | 0.9957× | +0.430% |
| kn-header-heavy | jit | 0.023397 | 0.023280 | 1.0050× | -0.499% |
| kn-header-heavy | interpreter | 0.021550 | 0.021230 | 1.0151× | -1.486% |

## round3-steady：全部10行

| workload | tier | before ms/frame | after ms/frame | 倍率 | 耗时变化 |
|---|---|---:|---:|---:|---:|
| k4-text-index | jit | 0.759758 | 0.766436 | 0.9913× | +0.879% |
| k4-text-index | interpreter | 0.714748 | 0.795201 | 0.8988× | +11.256% |
| k4-scalar-length | jit | 0.234076 | 0.233882 | 1.0008× | -0.083% |
| k4-scalar-length | interpreter | 0.395456 | 0.395885 | 0.9989× | +0.109% |
| kn-list-copy | jit | 0.591989 | 0.576615 | 1.0267× | -2.597% |
| kn-list-copy | interpreter | 0.538992 | 0.548397 | 0.9829× | +1.745% |
| kn-list-text | jit | 3.973990 | 4.117897 | 0.9651× | +3.621% |
| kn-list-text | interpreter | 3.997130 | 4.061910 | 0.9841× | +1.621% |
| k4-visibility-targets | jit | 0.227847 | 0.210566 | 1.0821× | -7.584% |
| k4-visibility-targets | interpreter | 0.204890 | 0.221842 | 0.9236× | +8.274% |

## round4-clone：全部6行

| workload | tier | before ms/frame | after ms/frame | 倍率 | 耗时变化 |
|---|---|---:|---:|---:|---:|
| k4-clone-single-origin | jit | 0.222287 | 0.212041 | 1.0483× | -4.609% |
| k4-clone-single-origin | interpreter | 0.240119 | 0.244794 | 0.9809× | +1.947% |
| k4-clone-many-origins | jit | 0.235902 | 0.230206 | 1.0247× | -2.415% |
| k4-clone-many-origins | interpreter | 0.250115 | 0.244984 | 1.0209× | -2.051% |
| k4-clone-512-eviction | jit | 0.355674 | 0.338290 | 1.0514× | -4.888% |
| k4-clone-512-eviction | interpreter | 0.326597 | 0.311507 | 1.0484× | -4.620% |

## Numeric：各case的真实计划

| case | measured frames | warmup | queries/frame | measured queries/run | total含warmup |
|---|---:|---:|---:|---:|---:|
| prime-small-97 | 120 | 30 | 4096 | 491520 | 614400 |
| prime-factor3-large | 120 | 30 | 4096 | 491520 | 614400 |
| prime-trial-mid-524287 | 30 | 20 | 128 | 3840 | 6400 |
| prime-mr-mid-2147483647 | 30 | 20 | 32 | 960 | 1600 |
| prime-pseudoprime-341550071728321 | 1 | 0 | 1 | 1 | 1 |
| prime-max-9007199254740881 | 1 | 0 | 1 | 1 | 1 |
| kn-number-to-number-global | 120 | 30 | 4096 | 491520 | 614400 |
| kn-number-to-number-item | 120 | 30 | 4096 | 491520 | 614400 |
| kn-null-to-number-item | 120 | 30 | 4096 | 491520 | 614400 |

MR2147483647每进程为30 measured/20 warmup×32，960 measured/1600 total queries；六样本总ms中位数为1.99210→1.04440（jit-enabled）及2.00615→1.07310（interpreter）。三个block倍率均大于1；仍仅适用于此动态输入synthetic范围。复用plan的old_cost是历史fixture描述，不当作本次R4指令/余数次数。

| case | tier | before总ms | after总ms | 倍率 | 耗时变化 |
|---|---|---:|---:|---:|---:|
| prime-small-97 | jit-enabled | 8.059550 | 7.728500 | 1.0428× | -4.108% |
| prime-small-97 | interpreter | 29.506700 | 29.386050 | 1.0041× | -0.409% |
| prime-factor3-large | jit-enabled | 7.159700 | 6.929250 | 1.0333× | -3.219% |
| prime-factor3-large | interpreter | 27.831050 | 28.073800 | 0.9914× | +0.872% |
| prime-trial-mid-524287 | jit-enabled | 1.857400 | 1.958750 | 0.9483× | +5.457% |
| prime-trial-mid-524287 | interpreter | 2.107000 | 2.091050 | 1.0076× | -0.757% |
| prime-mr-mid-2147483647 | jit-enabled | 1.992100 | 1.044400 | 1.9074× | -47.573% |
| prime-mr-mid-2147483647 | interpreter | 2.006150 | 1.073100 | 1.8695× | -46.509% |
| prime-pseudoprime-341550071728321 | jit-enabled | 0.095100 | 0.080750 | 1.1777× | -15.089% |
| prime-pseudoprime-341550071728321 | interpreter | 0.090850 | 0.086900 | 1.0455× | -4.348% |
| prime-max-9007199254740881 | jit-enabled | 0.096150 | 0.085300 | 1.1272× | -11.284% |
| prime-max-9007199254740881 | interpreter | 0.090600 | 0.090550 | 1.0006× | -0.055% |
| kn-number-to-number-global | jit-enabled | 19.308200 | 18.253600 | 1.0578× | -5.462% |
| kn-number-to-number-global | interpreter | 27.799850 | 29.307800 | 0.9485× | +5.424% |
| kn-number-to-number-item | jit-enabled | 22.792950 | 22.415450 | 1.0168× | -1.656% |
| kn-number-to-number-item | interpreter | 33.692100 | 33.761000 | 0.9980× | +0.204% |
| kn-null-to-number-item | jit-enabled | 22.681450 | 22.165050 | 1.0233× | -2.277% |
| kn-null-to-number-item | interpreter | 33.890850 | 33.472250 | 1.0125× | -1.235% |

## 快慢模式与负项限制

actor-private interpreter的组中位数倍率1.583208×，逐对倍率中位数仅1.009015×，范围0.976787–1.589323。before五run总ms为[2967.4231,2867.0806,2878.1548,220.6122,211.5017]，after为[2898.2663,2935.2169,1810.9312,218.6412,214.9890]；第三顺位跨快慢状态明显影响主倍率。本轮没有对应actor-private读取热路径的改动证据，不能据此作稳定收益或因果headline。JIT行另有after1207.9716ms，其余约99–100ms，全部保留。

clone512 JIT的1.051390×也保留了逐对最高12.327681×的慢样本差异；interpreter该组五对均>1。SDK pen JIT、text-index interpreter、visibility interpreter、numeric trial与conversion负控等退化均见完整表和raw索引。不将这些现象直接称OS噪声、挂起、具体JIT/allocator原因或稳定通用倍率；没有显著性结论。

## 53份固定语料

同53输入：52成功作品进入主计时，1个固定错误214725822（lists_get_value_bad_index、completed0）保留并排除耗时主口径。每run12frames、seed1、budget100000、5pairs；主统计是每轮先加总52作品execute_us，再取五轮中位数。

| tier | 主before→after µs | 主倍率 | 主耗时变化 | 辅助sum(perfile medians) µs |
|---|---:|---:|---:|---:|
| jit | 283018→291616 | 0.9705× | +3.038% | 284544→287888 |
| interpreter | 285266→292855 | 0.9741× | +2.660% | 286296→284904 |

辅助口径的interpreter方向略快，与主口径略慢不同；两者都保留，不能选择有利口径替代。JIT五对round总倍率范围0.469119–10.321854，interpreter0.569190–11.314732，原始长尾未删。单作品median分类为JIT26快/15慢/11等、interpreter28快/21慢/3等，这104个work/tier分类不并入76行。

版本内校验覆盖normalized wire/debug/JIT snapshots/budget/error parity；跨build只比较completed frames和固定错误，没有state digest，不声称53件跨build全状态相等。after-only seed42/budget997是独立correctness，不纳入计时。只保存作品ID、输入hash、样本耗时索引，不嵌第三方作品/全state/runtime bundle。

| 作品ID | JIT median µs before→after | JIT倍率 | interpreter median µs before→after | interpreter倍率 |
|---|---:|---:|---:|---:|
| 142525200 | 95→88 | 1.0795× | 419→353 | 1.1870× |
| 142923276 | 92→107 | 0.8598× | 209→183 | 1.1421× |
| 143928845 | 68→68 | 1.0000× | 128→195 | 0.6564× |
| 144171544 | 560→502 | 1.1155× | 930→855 | 1.0877× |
| 145621806 | 144→129 | 1.1163× | 293→229 | 1.2795× |
| 149268571 | 523→503 | 1.0398× | 864→908 | 0.9515× |
| 151095023 | 5→6 | 0.8333× | 30→36 | 0.8333× |
| 152275825 | 79→81 | 0.9753× | 183→208 | 0.8798× |
| 154918217 | 92→94 | 0.9787× | 171→200 | 0.8550× |
| 167379094 | 95→98 | 0.9694× | 204→166 | 1.2289× |
| 172151013 | 587→441 | 1.3311× | 782→747 | 1.0469× |
| 172532205 | 1→1 | 1.0000× | 14→16 | 0.8750× |
| 186831447 | 154→188 | 0.8191× | 267→328 | 0.8140× |
| 206339021 | 28→28 | 1.0000× | 64→75 | 0.8533× |
| 219930972 | 81→52 | 1.5577× | 122→110 | 1.1091× |
| 223751157 | 203→186 | 1.0914× | 443→329 | 1.3465× |
| 231725661 | 139→138 | 1.0072× | 340→262 | 1.2977× |
| 232144239 | 17→19 | 0.8947× | 62→64 | 0.9688× |
| 235277933 | 237→256 | 0.9258× | 412→443 | 0.9300× |
| 263085262 | 30→29 | 1.0345× | 62→60 | 1.0333× |
| 267573240 | 37548→38692 | 0.9704× | 35995→36400 | 0.9889× |
| 278906793 | 16→15 | 1.0667× | 57→69 | 0.8261× |
| 284554184 | 49→39 | 1.2564× | 124→100 | 1.2400× |
| 288389831 | 271→278 | 0.9748× | 333→373 | 0.8928× |
| 303779283 | 210→205 | 1.0244× | 436→344 | 1.2674× |
| 305999424 | 153800→156531 | 0.9826× | 167914→166937 | 1.0059× |
| 307503868 | 70→65 | 1.0769× | 138→116 | 1.1897× |
| 310426729 | 48→46 | 1.0435× | 125→104 | 1.2019× |
| 314937840 | 1168→1148 | 1.0174× | 1594→1669 | 0.9551× |
| 318245206 | 238→231 | 1.0303× | 315→311 | 1.0129× |
| 318958419 | 2→3 | 0.6667× | 21→19 | 1.1053× |
| 319595457 | 7→7 | 1.0000× | 33→30 | 1.1000× |
| 322524617 | 54→50 | 1.0800× | 106→92 | 1.1522× |
| 322554106 | 3→3 | 1.0000× | 21→17 | 1.2353× |
| 324380532 | 53130→53081 | 1.0009× | 46885→46016 | 1.0189× |
| 326380741 | 221→208 | 1.0625× | 417→389 | 1.0720× |
| 327790965 | 166→168 | 0.9881× | 275→268 | 1.0261× |
| 329639937 | 86→71 | 1.2113× | 178→137 | 1.2993× |
| 331465353 | 14→14 | 1.0000× | 38→42 | 0.9048× |
| 332140513 | 6623→6393 | 1.0360× | 5734→5868 | 0.9772× |
| 332389949 | 1→1 | 1.0000× | 17→16 | 1.0625× |
| 332484473 | 3→6 | 0.5000× | 25→32 | 0.7813× |
| 332550028 | 3→2 | 1.5000× | 19→21 | 0.9048× |
| 332740251 | 1→1 | 1.0000× | 17→17 | 1.0000× |
| 333226890 | 3→2 | 1.5000× | 19→19 | 1.0000× |
| 333231321 | 25→24 | 1.0417× | 87→67 | 1.2985× |
| 334677645 | 31→25 | 1.2400× | 59→65 | 0.9077× |
| 334694074 | 15→15 | 1.0000× | 36→38 | 0.9474× |
| 335013226 | 1→1 | 1.0000× | 16→16 | 1.0000× |
| 335017543 | 81→81 | 1.0000× | 418→406 | 1.0296× |
| 335327306 | 26918→26971 | 0.9980× | 18256→18560 | 0.9836× |
| 335950812 | 508→497 | 1.0221× | 589→579 | 1.0173× |
| 214725822 | 固定错误；排除主计时 | — | 固定错误；排除主计时 | — |

## 冷JIT补充：48 fresh-process样本

四case×三ABBA block×四进程=48，每进程12个Engine frames、warmup0，每build每case六样本。fresh-process不等于冷磁盘缓存。未启用额外--profile或捕帧，但公开import_perf的基础compileHot span仍真实采集；这不是无仪器成本的运行。主76行没有混入这48份补充数据。

jit_compile_hot包含分析、IR构建、codegen、finalize和region admission，不能写成独立codegen、signature-only或allocator时间。run envelope、frame sum、Program compile及parent spawn/capture/wait envelope互有重叠，不能相加或相减当分离阶段；parent范围也不是child CPU。没有分配数量/字节或retired instructions数据。

| case | 实际scope | before median ms | after median ms | 倍率 | 耗时变化 |
|---|---|---:|---:|---:|---:|
| round-one | compile_hot_inclusive_ms | 1.147100 | 1.121200 | 1.0231× | -2.258% |
| round-one | run_envelope_ms | 111.578400 | 109.067700 | 1.0230× | -2.250% |
| round-one | frame_sum_ms | 111.544300 | 109.020650 | 1.0231× | -2.262% |
| round-one | program_compile_ms | 2.005050 | 2.027800 | 0.9888× | +1.135% |
| round-one | parent_spawn_capture_envelope_ms | 178.849200 | 175.276950 | 1.0204× | -1.997% |
| round-many | compile_hot_inclusive_ms | 10.340500 | 10.368050 | 0.9973× | +0.266% |
| round-many | run_envelope_ms | 1836.442550 | 1833.437750 | 1.0016× | -0.164% |
| round-many | frame_sum_ms | 1836.402900 | 1833.392700 | 1.0016× | -0.164% |
| round-many | program_compile_ms | 20.225400 | 20.644750 | 0.9797× | +2.073% |
| round-many | parent_spawn_capture_envelope_ms | 1996.298100 | 1988.598800 | 1.0039× | -0.386% |
| mixed-many | compile_hot_inclusive_ms | 11.224700 | 10.900900 | 1.0297× | -2.885% |
| mixed-many | run_envelope_ms | 2309.197800 | 2289.447650 | 1.0086× | -0.855% |
| mixed-many | frame_sum_ms | 2309.156600 | 2289.407400 | 1.0086× | -0.855% |
| mixed-many | program_compile_ms | 26.134700 | 27.375300 | 0.9547× | +4.747% |
| mixed-many | parent_spawn_capture_envelope_ms | 2497.644350 | 2477.538550 | 1.0081× | -0.805% |
| add-control | compile_hot_inclusive_ms | 10.575450 | 10.082550 | 1.0489× | -4.661% |
| add-control | run_envelope_ms | 364.481800 | 361.399850 | 1.0085× | -0.846% |
| add-control | frame_sum_ms | 364.434050 | 361.354200 | 1.0085× | -0.845% |
| add-control | program_compile_ms | 13.908900 | 12.497550 | 1.1129× | -10.147% |
| add-control | parent_spawn_capture_envelope_ms | 493.154650 | 486.904400 | 1.0128× | -1.267% |

compileHot的round-many中位耗时反而增加约0.266%；round-one/mixed仅约降低2–3%，不能称稳定冷编译提速。add-control第三block的五scope全部after更慢（约1.69–1.79倍）：该block第一个before自身末帧已经从约27–35ms跳到292.1679ms，随后两after和最后before持续慢态，形成跨版本非定常混杂。其pooled median看似改善不能忽略这个反例；所有48raw、六样本数组与三block对照完整保留。ProgramCompile的one/many/mixed中位数也有负项，见上表。

四case都通过原语义门卫；20个pooled stage有4个负项，60个block-stage对照有18个负项。独立复核3058 references/1104 unique文件哈希全部匹配，1636项主算术及1722项盲审差异均0，完整索引随evidence保留。release treatment仍含第五轮另外两项代码，不能把inclusive时长单独归因于SigRef复用。16份先前functional qualification不提供时长收益或补作48份timed进程的profile证明，本批48份实际补充与它分开。

## 证据索引与范围

- 主summary：[dist/player-perf5/evidence-summary/final/evidence-summary.json](E:/nekoc/dist/player-perf5/evidence-summary/final/evidence-summary.json)，SHA256 `1ac6484292ecb9d9dc0a41d5a8d35e3cde4e6f639caed283a405945d311b90a5`。
- 冷analysis：[dist/player-perf5/jit-compile-probes/cold-final/analysis-cold.json](E:/nekoc/dist/player-perf5/jit-compile-probes/cold-final/analysis-cold.json)，SHA256 `89336d52277a94f0562033168351e0abd9496d5791998d64b5980c49933f139e`。
- 冷独立复核：[dist/player-perf5/jit-compile-probes/cold-final/independent-review.json](E:/nekoc/dist/player-perf5/jit-compile-probes/cold-final/independent-review.json)，SHA256 `9cadc26303d250b29eb5c4d01cd2bf36294d51e4f74820cd2f5fafee3e19e2e8`。
- R4来源补充：[dist/player-perf5/source-equivalence/result.json](E:/nekoc/dist/player-perf5/source-equivalence/result.json)，SHA256 `90c48c0aa05536c7f01172c94f4a279af751a5bf1d8d0e30e1488c43a7dda78a`。
- 配套evidence JSON保留原主summary完整统计对象、全部76行before/after样本、pair/ABBA数组、Type7范围、53语料索引、全部负项目录、冷20scope/三block/48顺序及所有来源哈希。原summary/manifests/gates/raw未修改。
- 本轮只做归档纯数据汇总，不重新运行compiler、测试、driver、probe或计时。不包含第五轮以后的softAVX/spill/disposal等最终候选收益；最终第七轮需独立结果和最终head CI。
