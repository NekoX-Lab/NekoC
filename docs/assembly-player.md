# 手写汇编执行后端

`Assembly` 是原生 Engine 的一个可选执行后端。目前在 **x86-64 Windows 和 Linux** 使用手写汇编执行部分标量 bytecode。它与现有解释器、Cranelift JIT 共用编译后的 `Program`、值存储和调度器。

这项实现没有把整个播放器改成汇编。项目解析、编译、复杂值、任务调度、画笔和其他宿主操作仍由 Rust 实现；浏览器 WebGL 渲染、音频和设备接口仍使用原来的实现。ARM64、macOS 和 WebAssembly 不提供这个汇编后端，显式选择时会返回错误。

## 启动

本地 Web Studio 和它创建的普通播放器会话可以通过宿主启动参数选择后端：

```powershell
cargo run --release --bin web -- samples/native-studio.bcmkn --executor assembly
cargo run --release --bin nekoc -- run samples/native-studio.bcmkn --ticks 120 --executor assembly
```

对照执行可以使用相同项目、相同启动参数，分别将 `assembly` 换成 `interpreter` 或 `jit`。省略 `--executor` 保留原来的后端选择行为。

选择会随宿主会话传给 WebSocket 私有播放器、普通播放器和 HTTP 播放路径，云后端配置仍可同时使用。它不是项目 JSON 或帧协议字段，浏览器页面不能通过请求覆盖宿主选择。启用了 `desktop` feature 的本地窗口也接收同一个宿主选择。

确定性 `repro` 握手沿用既有规则：跳过宿主 setup，使用虚拟时钟、固定随机种子和解释器。因此 `--executor assembly` 不改变 `repro` 会话的执行后端。

## 实际执行范围

汇编直接支持以下标量指令：

| bytecode | 直接执行的条件 |
| --- | --- |
| `Set` / `SetLocal` | 数值表达式可降低，目标是未装箱的数值槽 |
| `Change` / `ChangeLocal` | 同上，保留原指令的增减系数 |
| `SetValue` | 输入能证明是 Number，目标为可直接写入的全局或局部数值槽 |
| `Branch` / `Jump` | 条件可降低，目标 PC 合法 |

可降低表达式包括数值常量、可安全读取的全局/局部数值、普通数值加减乘除、IEEE 比较、布尔运算，以及取负、逻辑非、绝对值、平方根。具体可接受的表达式形状以 `src/engine/assembly/lower.rs` 为准；支持某个算子不代表所有 typed 输入都能直接运行。

typed equality、K4 的 Decimal 算术、文本转换、列表、对象、私有变量、过程/reporter 调用、克隆、广播、等待、画笔、媒体、扩展等操作保留原解释路径。无法完整降低的语句不会先执行一部分 RHS 再交回解释器。这样有副作用的 reporter 仍按原顺序求值一次，失败 RHS 保留原来的写入和错误边界。

每次汇编调用只处理经过检查的一段指令，最多检查连续 64 条，遇到分支结束该段；不能在汇编中调用会分配或重入的 Rust 操作。返回调度器后再执行宿主操作并重新获取数组地址、槽位类型和任务状态。fuel、实际 PC、逐帧让出和输出限制继续由相同 Engine 约定控制。

## Rust API 与路径统计

在运行开始前显式选择后端；选择失败会返回错误，不会静默换成别的执行器：

```rust
use nekoc::engine::{Engine, ExecutionBackend, Program};

let project = nekoc::bcmkn_compiler::default_template();
let mut engine = Engine::new(Program::compile(&project)?);
engine.set_execution_backend(ExecutionBackend::Assembly)?;
engine.enable_assembly_profile();
assert_eq!(engine.execution_backend(), ExecutionBackend::Assembly);
engine.start();
// 执行 advance(...) 后读取 engine.assembly_profile()。
# Ok::<(), anyhow::Error>(())
```

替换公开的 `engine.program` 后，应调用 `engine.start()` 再推进执行；不要在运行中的任务继续执行时直接更换 `Program`。汇编后端会在每次 `start()` 时按当前 `Program` 重建执行计划和临时栈，同时保留已累计的路径统计及分类统计开关。

播放器 SDK 可以在启动 setup 中选择：

```rust
use nekoc::engine::ExecutionBackend;
use nekoc::player::{Handshake, Player};

let project = nekoc::bcmkn_compiler::default_template();
let player = Player::load_with(Handshake::new(project), |engine| {
    engine.set_execution_backend(ExecutionBackend::Assembly)
})?;
assert_eq!(player.engine().execution_backend(), ExecutionBackend::Assembly);
# Ok::<(), anyhow::Error>(())
```

`assembly_profile()` 区分真实汇编执行和宿主路径：

| 字段 | 含义 |
| --- | --- |
| `available` | 当前目标是否提供这个汇编后端 |
| `entries` | 实际进入汇编函数的次数 |
| `direct_ops` | 汇编 handler 实际消耗的源 bytecode 指令数 |
| `expression_ops` | 汇编实际执行的内部表达式操作数，不与源指令相加 |
| `opcodes` | 六类直接指令各自的实际执行次数 |
| `slow_ops` | 调度器交给原 Rust 路径执行的源指令数 |
| `fallbacks` | 调用 `enable_assembly_profile()` 后采集的回退原因和 opcode |

直接路径计数默认保留，按原因分类需要显式启用。`direct_ops + slow_ops` 的口径是调度器源指令；同步 reporter 内部仍可能执行更多 Rust 指令。因此 `entries > 0` 只证明进入过汇编，不能单独证明有效覆盖；这组计数也不是整个播放器的机器指令比例。

## 验证与性能

`tests/assembly_differential.rs` 使用相同项目、随机种子、虚拟时钟和输入，对解释器/汇编进行逐帧比较。比较包括完整帧数据、绘图字节、typed Cell 与共享引用拓扑、任务 PC/参数/调用栈、错误以及 fuel/让出边界。用例遍历每帧指令预算 `1 / 2 / 17 / 997` 并重启；直接路径用例检查每类 opcode 的非零执行计数，其他用例覆盖 boxed 值、列表、调用、克隆、广播、输入、非有限值及失败 RHS。

```powershell
cargo test --test assembly_differential
cargo test --test assembly_cli
cargo test --bin web
```

测试通过证明这些本地差分场景与原解释器一致，不升级为所有 KN/K4 积木的官方兼容性证明。既有不完整语义和设备降级仍见 [KN 覆盖清单](kn-block-coverage.md) 与 [K4 覆盖清单](kitten4-block-coverage.md)。

完整原生浏览器 E2E 可以通过 `NEKOC_PLAYER_EXECUTOR` 把后端选择传给测试启动的 Web 宿主。未设置该变量时仍使用原来的启动参数。Windows PowerShell 示例：

```powershell
cargo build --release --bin web
$env:NEKOC_WEB_BIN = (Resolve-Path target/release/web.exe).Path
$env:NEKOC_PLAYER_E2E = '1'
$env:NEKOC_PLAYER_EXECUTOR = 'assembly'
node --test tests/player-e2e.test.mjs
Remove-Item Env:NEKOC_PLAYER_EXECUTOR
Remove-Item Env:NEKOC_PLAYER_E2E
Remove-Item Env:NEKOC_WEB_BIN
```

测试需要 `loadPlaywright()` 可找到 Playwright 和测试使用的浏览器；默认浏览器 channel 为 `msedge`，可用 `NEKOC_BROWSER_CHANNEL` 选择已安装的其他 channel。相同命令将 executor 换成 `interpreter` 或 `jit` 可运行对照。浏览器 E2E 验证真实 HTTP/WebSocket、WebGL 渲染与交互流程；它不替代直接 opcode 计数和确定性逐帧差分。

手写汇编本身不保证比 Cranelift 或 Rust 解释器更快。作品可能主要消耗在字符串、列表、reporter、绘图或浏览器渲染上；短指令段和宿主往返也有成本。性能比较应使用 release 构建，在相同输入和预算下，关闭可选回退分类统计，交替运行多个样本，并分别报告 VM 执行和完整播放器耗时。CI 不用墙钟速度断言；没有测量数据时不声明提速。

本地三后端基准使用同一个二进制，轮换解释器、JIT、汇编的顺序：

```powershell
cargo run --release --example assembly_bench -- --frames 120 --warmup 30 --repeats 5 --out assembly-bench.json
cargo run --release --example assembly_bench -- samples/pen_polyhedron.bcmkn --frames 120 --warmup 30 --repeats 5
```

不传路径时使用代码内原创的数值赋值、增量和分支循环；可传入自有 `.bcmkn` 或 `.bcm`。`--instructions` 设置每帧相同的指令预算，`--seed` 设置相同随机种子，所有后端都使用虚拟时钟和 `1/60` 秒步长。没有模拟浏览器输入、设备完成事件或网络响应；依赖这些能力的作品不适合单凭本基准判断。

导入、编译、后端初始化、`start()` 和 warmup 都不计时。warmup 不重置作品：测量继续推进预热后的同一状态；预热阶段触发的 JIT 编译也被排除，测量阶段新触发的编译仍计入。每次仅包围 `advance()` 计时，帧缓冲回收、最终快照和 SHA-256 计算都在计时外。可选的汇编回退原因分类保持关闭，汇编实际直接/慢路径计数仍保留，并从结果中扣除 warmup 阶段的计数。

工具比较所有轮次的最终 `debug_snapshot()`、精确 `jit_debug_snapshot()` 与累计指令/调度/输出数量；有差异或运行错误就失败，不输出新的基准报告。全部相同时输出各轮耗时、每个后端的耗时中位数、状态校验和、平台和构建模式。它只验证最终状态及累计工作量，不代替前述逐帧差分或浏览器像素验证；默认夹具还要求测量阶段确实执行了汇编指令。`active_frames` 很低时，报告可能主要测量作品结束后的空闲帧，应调整输入或测量长度。

### 本地测量记录

2026-11-29，Windows x86-64 / Intel Core i7-14650HX / rustc 1.93.1，使用默认
release 配置，关闭可选回退分类；停止本任务的编译和测试后执行五轮交替次序测量。
下表是整个测量区间 `advance()` 累计耗时的中位数（毫秒），只比较同一行：

| 工作负载 | 测量帧数 / 预热帧数 | 解释器 | JIT | 汇编 |
| --- | ---: | ---: | ---: | ---: |
| 原创数值 / 分支循环，无预热 | 120 / 0 | 264.14 | 29.64 | 137.71 |
| 原创数值 / 分支循环，有预热 | 300 / 60 | 650.12 | 70.83 | 335.81 |
| `samples/pen_polyhedron.bcmkn` | 120 / 30 | 60.69 | 29.30 | 60.66 |

每帧源指令预算为 100,000。两次数值测量各执行 12,000,000 / 30,000,000 条源
指令，其中约 80.1% 由汇编直接执行；画笔测量执行 1,431,489 条，其中约 23.4%
直接执行。全部轮次通过最终精确状态和累计工作量比较。

在这台机器上，数值探针的汇编路径约为解释器的 1.9 倍速度，画笔作品基本持平；
现有 JIT 在这三项中仍更快。因此这些记录不支持更换默认 JIT 或宣称整个播放器
全面提速。“无预热”也不包含作品编译和后端初始化时间。原始逐轮数据、输入哈希、
基准二进制和运行时源码 SHA-256 见 [assembly-performance.json](assembly-performance.json)。
