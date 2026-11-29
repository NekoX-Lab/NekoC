# r2-knblocks 完成报告

## 第二次复审修订：5b42b12 之后（修复与复验完成）

- 接受新 P2-1：kids 与 KN 正有限时长 glide 共用帧尾运动队列，按实际命令
  登记顺序更新，owner 用稳定 task id，不再让 glide 留在脚本阶段。
- 接受新 P2-2：运动生命周期独立于脚本即时 done 状态；停止目标的当帧仍更新，
  下次 update 入口移除，不触发终点 snap、不跨多帧继续。全停、restart、
  显式角色销毁、场景/clone-cap 立即删除也清理对应队列，防止 slot 复用污染。
- 新增组合启动顺序、不同终点校正/真实笔迹、延迟登记、停止各范围、
  多帧取消不 snap 和角色销毁回归；原画笔/极值/phase 回归保留。
- 已重跑固定官方 mix/stop/CLI 采样及原 phase/extremes 探针，局部证据
  不当作完整浏览器原生脚本认证；Scene 背景可达性仍未验证，不扩展。
- 最终完整检查、release 49 语料与原创夹具复验均已完成；提交信息见本节末尾。
  本轮日志前缀 `dist/r2-knblocks/round2-*`，绝不引用旧 revision 日志
  冒充本轮通过。回复继续更新在 `E:/nekoc-wt/reviews/r2-knblocks.reply.md`。

第二轮独立检查已完成：类型检查退出 0；覆盖相关 12 项通过；两个
editor-compat 均 `ok:true`。全量 JS 185 文件已经跑完，1887 passed、
5 项授权历史语料缺失失败、69 skipped，无其他失败。原始日志为
`dist/r2-knblocks/round2-{catalog,typecheck,editor-*,tools*}` 与每文件
`round2-tool-*.log`。工具测试使用本机实际 Node/既有 EXE，不替代本轮
新源码的远端 Rust/release 验收。补充官方两种顺序/不同终点探针通过，
观察 x 分别 0/50/100 与 0/75/50（0/125/250ms），局部方法证据边界不变。

第二轮最终定向 Rust：engine 74、kn_r2_blocks 23，全部通过（比上轮
新增 6 项），日志 `round2-targeted-final2.log`；最终 fmt、严格 clippy
退出 0。全量 Rust 已完成：149 目标、**1093 passed、0 failed、2 ignored**，
日志 `round2-all-tests.log`。后台链是在继续 build 时 SSH 连接关闭、
退出 255；随后单独重试已成功构建 release（5m 42s），并已完成新产物
运行复验，日志 `round2-build-final.log`。额外 mix/stop 原始最小 fixture
缺 native block id，首次 editor 加载失败没有记通过。保留原件，另生成
仅补结构元数据的副本，在 `/kids` 以 8/7 blocks 均 `ok:true`，日志
`round2-editor-native-mix-stop.json`，没有放宽编辑器校验。

本轮新 release SHA-256：
`13cffe74dbc51f6e7e7df1941e0850d67859c9f32d242dabdc70a5e069828b05`。
归档 `round2-results.tar.gz` 已成功回传，`summarize-round2.mjs` 自动断言
通过，汇总 `round2-summary.json`；5 个最终源码/测试文件的指纹均匹配
`round2-source-hashes.json`，没有复验后改运行逻辑。

- 49 作品各 600 帧仍 47/49，所有输入哈希一致、原成功 47 项无回退；
  仅保留原有 `303456318 self_enable_physics` 不支持、
  `336191749 return 缺 VALUE` 两项明确失败，不称全语料全通过。
- kids/services 各 600 帧，`after=1`、`active_threads=0`；services
  只给出 camera_unavailable、ai_offline、translation_unavailable，
  无伪造在线成功。
- glide 第 1/7/8/9 帧 x=0/20/23.3333333333/26.6666666667；
  stop 为 10/30/33.3333333333/33.3333333333，第 8/9 帧线程均为 0。
  元数据完整的副本与原件在同一新 release 第 9 帧坐标/线程数一致。
- 本轮非豁免检查全部通过；全量 JS 的 5 项授权环境失败与语料原有两项
  运行失败分开列明，不改断言、不伪造通过。未推送，不拉取或合并上游。

本轮已提交：`0237e471bb22baa9c2b3b1ec415c3563db3c6804`
（`fix(kn): 统一运动登记顺序与延迟取消阶段`）。作者及提交者均为
`fttawa <w17713310790@163.com>`，仅含 7 个任务源码/测试/文档文件。
本报告、外部回复、dist、官方 bundle 与第三方作品均未入库；跟踪文件
工作区干净，仅本报告保持未跟踪。分支 `oc/r2-knblocks` ahead 3、behind 23，
未拉取、合并或推送。逐条回复已写入
`E:/nekoc-wt/reviews/r2-knblocks.reply.md`。

以下为此前各轮历史记录，最终状态以本节为准。

## 2026-11-21 审查修订

审查基线为原提交 `ceb9613`。以下复验结果将单独记录，不拿原提交全量通过代替修订后验证；审查环境对旧递归广播测试的墙钟超时失败确实有效。

- 接受 P2 画笔问题：kids 即时、增量及结束校正共用 `line(actor, old)`；新增实际线段及 pen-up 填充轮廓回归。
- 接受 P2 调度问题：kids 在普通脚本阶段之后统一 tick，结束仅 on_end、不额外 on_tick，下一 update 才继续后继；修正旧交错模型的预期并新增并发 writer 的 0/125/250/251ms 回归。
- 接受毫秒 lifetime 极值建议：保留秒除法再乘 1000 的浮点次序，覆盖溢出 Infinity 和秒时长下溢。
- 接受递归广播测试建议：只为该确定性限额案例开启虚拟时钟，保留 task/instruction limit 断言，不放大 CI 超时。
- Scene background 分支暂不扩展：缺少真实工作区可达性/原生场景证据，不猜测新增语义；在逐条回复中明确说明。
- 官方阶段/极值探针已重跑，两个原创 editor 夹具均再次 `ok: true`。类型检查和 12 个覆盖/工具定向测试通过。
- 逐条回复：`E:/nekoc-wt/reviews/r2-knblocks.reply.md`；在原 worktree/原分支修订，不修改其他 worktree。

修订定向检查已通过：engine 74 项、kn_r2_blocks 17 项（比原提交新增 4 项），日志 `dist/r2-knblocks/revision-targeted-final2.log`。最终 fmt、严格 clippy 已退出 0；初次 clippy 的三处固定长度切片风格警告已按建议改为 `as_chunks::<9>()`，未抑制 lint。全量 Rust 因远端同步的 SSH 连接关闭重试，未开始的执行不记通过。

修订全量 Rust 最终退出 0：`bash E:/nekoc-wt/_cargo.sh test --all-targets --no-fail-fast`，149 个目标汇总 **1087 passed、0 failed、2 ignored**（原提交 1083 + 新增 4 项）。日志 `dist/r2-knblocks/revision-all-tests.log` 的一条 2 passed 摘要被 stdout/stderr 交错拆开，去除 Cargo 的 Running 行后核对合计，不漏算该目标。递归广播案例在本轮定向及全量执行中均通过，没有依赖加大墙钟预算。

修订 release 构建退出 0：`bash E:/nekoc-wt/_cargo.sh build --release --bin nekoc`，`Finished release profile [optimized] ... in 28m 37s`，日志 `revision-build.log`。运行时语料/夹具复验使用该远端新 Linux binary，绝不使用本机旧 EXE。

本轮 JS 工具测试使用实际 Windows Node 和现有本机 debug EXE，不能当作修订后运行时验收；运行时改动由远端最终源码的全量 Rust、release 语料与原创夹具冒烟另外验证。局部官方探针保留观察值，不声称未经执行的断言或完整浏览器端到端认证。

修订全量 JS 已结束：185/185 文件，`1961 tests; 1887 pass; 5 fail; 69 skipped`，非豁免失败 0。3 项缺 qwen-chat、2 项缺 projects 任务语料，均已逐项核对原始错误且属于授权环境问题；日志 `dist/r2-knblocks/revision-tools-results.json`、`revision-tools.log`、`revision-tool-*.log`。不引用原提交的旧汇总替代本轮结果。

修订 release 语料复验已完成：seed=1、每作品 600 帧，**47/49**，全部 49 个 SHA-256 与基线一致，原提交已成功的 47 个均无回退。剩余错误仍为 `303456318` 的 `self_enable_physics` 和 `336191749` 的返回块缺 `VALUE`，未伪装成功。日志 `dist/r2-knblocks/revision-after.json`；原任务下面的逐作品成功/失败表对本轮 release 仍成立。

修订 release 的原创 kids/services 夹具均为 `ticks=600, after=1, active_threads=0`；services 只报告 `camera_unavailable, ai_offline, translation_unavailable`，没有成功服务结果。日志 `revision-{kids,services}-smoke.json`。Linux release SHA-256：`2fa7aeda299e56ab51869f81562edcccb42b57d18bfc8dd99f92be71d29ef3b4`。汇总断言脚本与结果 `dist/r2-knblocks/summarize-revision.mjs`、`revision-summary.json`，已核对全量测试文件集合、授权失败集合、Rust 完整统计、语料哈希/无回退与夹具后继。

全部非豁免检查通过。修订提交：**`5b42b12d0856e6fc9d511664c189d34d713167e2`**，标题 `fix(kn): 修正少儿移动画笔记录与任务更新阶段`；作者与提交者均为 `fttawa <w17713310790@163.com>`，已通过 git log 核对。仅提交 6 个任务代码/测试/文档文件，无署名/会话链接，未提交本报告或 dist，未推送。

最终跟踪文件无差异，`git status --short --branch` 仅 `?? OC-REPORT.md`，分支 ahead 2、behind 4（上游引用期间已前进，本轮不拉取、合并或改动其他分支，以免改变已验证源码）。逐条回复已在 `E:/nekoc-wt/reviews/r2-knblocks.reply.md` 补齐修订提交号和完整结果。

以下原任务记录为 `ceb9613` 的历史结果，最终修订状态以上述章节及回复文件为准。

## 范围与状态

- 工作目录：`E:/nekoc-wt/r2-knblocks`；分支：`oc/r2-knblocks`。
- 基线：`d6de9815600bbc4fe1cef4e7c775257d0c704422`。
- 本报告不提交；未推送，不修改其他 worktree 或 `E:/nekoc`。
- 最终提交：`ceb9613238551370c35afe5f224aa3f2e67cf2a4`；检查结果与未完成的语义边界如下。

## 实现

1. 新增只读语料统计/运行工具 `tools/compat/kn-r2-corpus.mjs`，扫描全部 49 个 KN 作品，按不同作品数统计并排序。识别 28 种覆盖表内 partial/占位类型，以及表外的少儿移动与代码占位块。缺失 `toolType` 和 `TANYUE_KN` 仅在扫描视图归一化，运行仍使用原文件。
2. 新增 `src/engine/kn_kids.rs`，支持 `kids_move_right/left/up/down`：每步 25px、200px/s、正步数阻塞当前脚本；逐 tick 增量移动，结束只校正所选单轴。保持方向与另一轴，允许其他脚本继续；输入仅求值一次；负步数立即反向移动，零/非有限位移不污染坐标。非 Number 警告后仍做官方乘法转换，不把数值字符串直接丢弃。
3. CLI headless host 明确选择 AI offline anonymous 与 camera unavailable profile。库默认保持严格；摄像头 profile 与 AI profile 分开，不自动推断权限被拒。摄像头失败不生成流/画面/检测结果、不全局停机，保留 alpha，后继和独立脚本继续。
4. CLI JSON 增加 `kn_panel_notices`，去重输出失败/不可用提示；翻译失败返回空文本而非原文，不制造 AI 答案、译文或摄像头成功状态。
5. `bcm_translator_text_execution_block` 是代码转换“无匹配积木”占位符，不是联网翻译。仅明确 `disabled: true` 时跳过其输入和内部语句，保留后继；未禁用仍给出含 block id 的明确诊断。未知类型不做通用 no-op。
6. 新回归集中在 `tests/kn_r2_blocks.rs`；调整既有摄像头默认宿主测试；重新生成 `docs/kn-block-coverage.md`，保持保守分类。证据、频率及边界写入 `docs/kn-r2-blocks.md`。

## 官方证据与局限

- 固定主包：`https://creation.bcmcdn.com/neko/web/release/static/js/main.0f3db563.js`，SHA-256 `42841119872219828a193880c7261774643e05e14848be58e6679d78b9add827`。
- 少儿 chunk：`42.3dd2ca05.chunk.js`，SHA-256 `0be9bcf1696995dc1b7cc9f6d86c5abe9bbd0263641db17c5c24c388c0730885`。
- 少儿 helper 40 个局部案例：原始 helper 不改写，以原创 actor/task-manager 适配器调用；结果 `dist/r2-knblocks/kids-evidence.json`。这是位移/转换/阻塞证据，不是完整官方调度或像素差分。
- 服务探针：`dist/r2-knblocks-services/probe.mjs`、`probe-report.json`、`source-index.json`。隔离浏览器、API/WebSocket 被拦、offline、CDP camera denied、无假设备；没有替换域函数的结果。
- 两种 camera turn_on 均 resolved undefined，`turn_off → no_permission`；turn_off 恢复关闭。摄像头 STOP 不是作品 stop-all，原创原生脚本两条后继和独立 witness 均继续。
- 原生 chat-offline、translate-network-failure 后继及独立 witness 继续；翻译 reporter 对非空文本/数字返回 string 空串。禁用占位块跳过未知输入，后继继续；未禁用版 initialization 报 `compile_domain_functions` / errorCode 6，未强制运行。
- 服务探针 `pageErrors: []`，但有离线资源及 `canvas for stage not found` 等 consoleErrors；不作为完整编辑器/渲染兼容认证。
- 官方在线编辑器本次加载 `main.bfc86683.js`。原创 kids 夹具 11 blocks、services 夹具 12 blocks，均 `issues: [], pageErrors: [], ok: true`。kids 使用 `/kids` 模式；首次放普通 editor 因未注册少儿积木失败，改正确模式后通过，没有绕过检查。
- 真实 AI/翻译/登录/摄像设备成功后端未实现；全局特效仍需宿主确认，headless 可能持续等待。600 帧完成不代表每个脚本结束，也不代表全部积木被触发。
- 未验证少儿完整调度相位、暂停/重启的官方差分、画笔像素、全部并发顺序；本地回归不是官方逐帧全等。翻译 null/undefined 的原生异常调度和 VM 严格诊断仍有差异，明确不认证该非法输入路径。
- 没有移植 HateNeko；官方 bundle/摘录、第三方作品均不提交。

## 检查记录

所有 cargo 命令均通过 `bash E:/nekoc-wt/_cargo.sh`，本任务同一时间只运行一个 cargo。早期入口将 test/clippy 转发至远端构建机、build 本机运行；后期共享入口由调度环境改为 fmt 之外全部远端执行。本任务没有更改全局 wrapper，依照其当前行为运行。

- 定向 Rust：`7 + 8 + 13 = 28 passed; 0 failed`。最初一个断言只读取 anyhow 外层，修正为完整错误链后通过；clippy 随后发现该断言的 err-expect 写法，已改为显式 match。
- 类型检查：`npm run -s typecheck`，退出 0。
- 覆盖文档与语料工具定向 JS：`tests 10; pass 10; fail 0`，日志 `catalog-tests.log`。相邻生成文档 `docs/kn-partial2.md` 随摄像头限制文字更新两行；连同其重现测试复跑为 `tests 12; pass 12; fail 0`，日志 `catalog-tests-final.log`。
- `cargo fmt --check`：退出 0；严格 `cargo clippy --all-targets -- -D warnings`：退出 0，`Finished dev profile ... in 49.00s`。日志 `fmt.log`、`clippy.log`。
- 本机 debug 全部 binaries 构建成功：`Finished dev profile ... in 1m 10s`，日志 `build-debug.log`。
- 原创 kids/services 冒烟均 600 帧、`after: 1`、`active_threads: 0`；services 仅输出 `camera_unavailable, ai_offline, translation_unavailable`，没有成功服务结果。
- 全量 Rust：`bash E:/nekoc-wt/_cargo.sh test --all-targets --no-fail-fast`，退出 0。149 个目标汇总 `1083 passed; 0 failed; 2 ignored`，日志 `all-tests-final.log`。包括本轮 13 个回归全部通过，没有跳过非豁免测试。
- 全量 tools：185/185 个 `tests/*.test.mjs` 已逐文件执行完，`1961 tests; 1887 pass; 5 fail; 69 skipped`；非豁免失败为 0。5 项仅为下述用户允许的历史语料缺失。日志 `tools-sequential-results.json`、`tools-sequential.log` 及每文件 `tool-*.log`；命令对应 package.json 的 `test:tools` 全部文件，使用同一实际 Node executable，每文件保留退出码，不通过修改/删除测试或伪造项目消除环境错误。
- 默认本机 release 重试遇 rustc `STATUS_STACK_BUFFER_OVERRUN`，之后明确输出 `rustc-LLVM ERROR: out of memory`（fat LTO 链接期）。随后统一入口已切换远端；通过该入口的 release 构建成功：`Finished release profile [optimized] target(s) in 9m 00s`，日志 `build-after-low-memory.log`。调用方曾设置命令级 LTO/codegen 环境变量，但远端 wrapper 不保证转发，故不宣称实际构建配置或任何性能收益；未修改 Cargo.toml。
- 官方编辑器：两个夹具均 `ok: true`，最终日志 `dist/r2-knblocks/editor-kids.json`、`editor-services.json`。

环境说明：早期 PATH 中 `node --test` / `npm test:tools` 是自动远端转发 wrapper，内部会另起不经指定入口的 cargo，并可能与当前同步冲突。为遵守 cargo 入口和串行约束，JS 本机检查使用 `C:/Program Files/nodejs/node.exe` / npm，PATH 优先实际 Node。第一次远端 JS 同步出现缺模块，不归类为源码通过；后续以本机重跑结果为准。用户已允许缺 `projects/qwen-chat/base.bcmkn` 导致的历史 hateneko/hncompat2 及任务语料失败单独列为环境问题；其他失败必须修复。

已定向核对的环境失败（`tools-environment-evidence.log` 保留 TAP 原文）：前三项均为 `ENOENT ... projects\\qwen-chat\\base.bcmkn`；任务频率两项由于本地 projects 语料不存在，期望 projects `[16,40421,2,4]`、实际 `[0,0,0,0]`。第六项 `partial2 scope report` 是本次摄像头描述更新引起的相邻生成文档过期，已修复并通过，**不列入环境豁免**。全量 Node 多文件运行退出 1 但日志缺少最终摘要，故使用逐文件隔离、串行执行保留每文件退出码与 TAP 日志，不把截断日志当完整通过。

## 49 个作品的前后对照

基线由 `git archive HEAD` 固定到 `dist/r2-knblocks/baseline` 后独立构建，保存为 `dist/r2-knblocks/nekoc-before.exe`；不使用构建排队时已被修改的源码作为基线。完整报告 `before.json`、`after.json` 保留每个作品 SHA-256，前后需一致。固定 seed=1，每作品 600 帧。

基线结果：42/49 完成，7 个失败。当前 debug 与远端 release CLI 复验均为 47/49 完成，全部 49 个输入的 SHA-256 与基线相同，42 个原成功作品无回退。结果 `after-debug.json`、`after.json`。下面逐作品表对两种构建均成立。

远端 release 通过 `bash E:/nekoc-wt/_remote.sh` 运行，原始作品只传入远端忽略的 target 子目录，JSON 报告取回当前 dist。中间曾因 wrapper 行为变化误运行本地旧 release，检测到 7 个旧错误后立即判定无效并改名 `after-stale-local.json`；最终 `after.json` 已由远端新 binary 重跑替换，未采用该无效结果。

可追溯指纹（SHA-256）：基线 EXE `22e7fd27f5b587e426276ab2e89a747cede1562e2c648c53bc5f8537010b69f7`，当前 debug EXE `d833d3f83b09223912c6d3c5d24c35bcf9a614f21a9c7a369d3658230e3eafbd`；`before.json` 为 `82144e45fdd16566bb50a95fa59d9780aad18fc79bf0010f07bf650b9363ecc8`，`after-debug.json` 为 `8b2323764da5a27e56a9c4eeba0983ce9240a78193870ff8a821a43109acf051`。35 个成功作品在第 600 帧仍有 active threads，1 个有 budget yields，故“600 帧”仅为预算完成，不冒充脚本终止/所有交互验证。

尚余两项不是“降级成功”：`303456318` 越过禁用占位块后遇到 `self_enable_physics` 未支持；`336191749` 越过摄像头后遇到 `procedures_2_return_value` 缺失 `VALUE`。没有随意吞掉这两类错误，未把它们列成 600 帧成功。

| 作品 ID | 基线 | 当前 debug | 说明 |
| --- | --- | --- | --- |
| 253299675 | 600 帧 | 600 帧 | 无回退 |
| 280658785 | 600 帧 | 600 帧 | 无回退 |
| 297168191 | 失败 | 600 帧 | 摄像头缺宿主改为显式失败降级 |
| 299289278 | 600 帧 | 600 帧 | 无回退 |
| 303456318 | 失败 | 失败 | 占位块已修；后续 self_enable_physics 不支持 |
| 304551747 | 600 帧 | 600 帧 | 无回退 |
| 305215130 | 600 帧 | 600 帧 | 无回退 |
| 311893640 | 600 帧 | 600 帧 | 无回退 |
| 313570150 | 失败 | 600 帧 | 摄像头缺宿主改为显式失败降级 |
| 319183075 | 失败 | 600 帧 | 禁用代码占位块 |
| 321104864 | 失败 | 600 帧 | 少儿移动 |
| 325808044 | 600 帧 | 600 帧 | 无回退 |
| 327249757 | 600 帧 | 600 帧 | 无回退 |
| 327618890 | 600 帧 | 600 帧 | 无回退 |
| 328667488 | 600 帧 | 600 帧 | 无回退 |
| 328708918 | 600 帧 | 600 帧 | 无回退 |
| 329455966 | 600 帧 | 600 帧 | 无回退 |
| 332867134 | 600 帧 | 600 帧 | 无回退 |
| 333289842 | 600 帧 | 600 帧 | 无回退 |
| 333752520 | 600 帧 | 600 帧 | 无回退 |
| 334218462 | 600 帧 | 600 帧 | 无回退 |
| 334450153 | 600 帧 | 600 帧 | 无回退 |
| 334659079 | 600 帧 | 600 帧 | 无回退 |
| 334947481 | 600 帧 | 600 帧 | 无回退 |
| 334987054 | 600 帧 | 600 帧 | 无回退 |
| 335677546 | 600 帧 | 600 帧 | 无回退 |
| 335839404 | 600 帧 | 600 帧 | 无回退 |
| 335905785 | 600 帧 | 600 帧 | 无回退 |
| 336136746 | 600 帧 | 600 帧 | 无回退 |
| 336156254 | 600 帧 | 600 帧 | 无回退 |
| 336159197 | 600 帧 | 600 帧 | 无回退 |
| 336164064 | 600 帧 | 600 帧 | 无回退 |
| 336165391 | 600 帧 | 600 帧 | 无回退 |
| 336181397 | 失败 | 600 帧 | CLI 显式匿名离线 AI |
| 336191749 | 失败 | 失败 | 摄像头已修；后续 return 缺 VALUE |
| 336261009 | 600 帧 | 600 帧 | 无回退 |
| 336265964 | 600 帧 | 600 帧 | 无回退 |
| 336265995 | 600 帧 | 600 帧 | 无回退 |
| 336319534 | 600 帧 | 600 帧 | 无回退 |
| 336371881 | 600 帧 | 600 帧 | 无回退 |
| 336642022 | 600 帧 | 600 帧 | 无回退 |
| 336675887 | 600 帧 | 600 帧 | 无回退 |
| 336696743 | 600 帧 | 600 帧 | 无回退 |
| 336703152 | 600 帧 | 600 帧 | 无回退 |
| 336732738 | 600 帧 | 600 帧 | 无回退 |
| 336773449 | 600 帧 | 600 帧 | 无回退 |
| 336777028 | 600 帧 | 600 帧 | 无回退 |
| 336802174 | 600 帧 | 600 帧 | 无回退 |
| 336820170 | 600 帧 | 600 帧 | 无回退 |

## 提交

全部非豁免检查已完成，已提交：`ceb9613238551370c35afe5f224aa3f2e67cf2a4`，标题 `fix(kn): 补齐少儿移动与显式离线服务降级`。作者和提交者均为 `fttawa <w17713310790@163.com>`，已通过 git log 核对。最终 `git status --short --branch` 仅 `?? OC-REPORT.md`，分支 ahead 1；报告与 dist 均未进入提交，未推送。

## 调度者要求的变基与冲突处理（2026-11-21，检查中）

本节为最新状态，前文提交号与验证记录均是变基前历史，不作为本轮验证。

- 按要求 `git fetch origin` 后将 `oc/r2-knblocks` 变基到
  `origin/main` 的 `823e2c50f1f488298da1c11a1912f650404d5987`。
  此基线已含 #84 r3-camera、#85 r3-fuzz、#88 r2-tsobject、#91 r2-wasm；
  第二次 fetch 核对基线未变化，#87 r3-translator 尚未合入该远端引用。
- 三个提交按原顺序重放，原作者 `fttawa <w17713310790@163.com>` 保持不变：
  `ceb9613 → a58e85c99bebbf9bcdd39e5b8b54371598fca9d1`、
  `5b42b12 → 2f5b7ba40f086dbbdd56d9365f9928439aab192e`、
  `0237e47 → 1b0be36d2cfcca9cffe590e79b9f02fd3e2f4d83`。
  最后一个提交同时纳入格式整理、组合回归和更新后的摄像头说明；作者及
  author date 均保留，提交者仍为指定身份，未增加额外提交。
- `src/engine/kn_panel.rs`：保留上游 `CaptureCamera(CameraSwitch)` 及
  `OfflineCapture::set_camera`，包括失败后的关闭重置 alpha=0.6、
  重复关闭不重置等语义。不保留旧版额外 camera opt-in 字段/开关，避免
  将 #84 的默认可恢复路径重新变回致命错误。AI 仍保留显式匿名离线 opt-in，
  翻译仍返回真实离线失败值，不伪造摄像头、AI 或翻译成功。
- 摄像头 `CameraUnavailable`、kids `IgnoredKidsSteps` 与 AI/翻译通知
  使用同一 `PanelNotice` 枚举和 `push_kn_panel_notice` 去重队列，
  `kn_panel_notice` 继续将 capture 通知映射到该队列，CLI 输出相同通知集合。
- `tests/kn_panel_services.rs`：保留上游麦克风 pending/显式 unavailable
  测试，删除旧版“默认摄像头开启必须报错”前提；新增 JIT 开/关组合回归，
  检查摄像头、AI、翻译通知共存/去重、异步后继、关闭 alpha、restart。
  `tests/kn_r2_blocks.rs` 摄像头期望同步至 #84，其余运动/取消回归保留。
- `tests/engine.rs` 的冲突只涉及同一 virtual-clock 注释；保留上游
  确定性 task-limit 测试与全部 fuzz 资源防护，也保留本分支 glide 下一
  update 后继及角色延迟删除断言。`src/engine.rs` 自动合并后另逐段核对，
  未覆盖上游 malformed-input 防护。
- `docs/kn-partial2.md`、`tools/compat/kn-catalog-status.mjs` 保留 #84
  的摄像头描述及 kn-r3-camera 证据链接，同时保留本分支其余新增分类。
  每次重放提交遇到 `docs/kn-block-coverage.md` 冲突均使用生成器重建，
  不选择任一旧文档覆盖；新增测试后再次生成，确认静态检查通过。
- `docs/kn-r2-blocks.md` 同步当前摄像头语义，纠正旧版对失败后关闭 alpha
  的过窄结论，并说明统一通知机制。变基前的官方探针记录保留其证据边界。

本轮检查日志位于忽略目录 `dist/r2-knblocks/rebase-*`。fmt、类型检查与
覆盖/分类相关 12 项本机检查已通过；远端定向、严格 clippy、全量 Rust、
指定 build+全部 tools 链正在串行执行。首次定向命令误写不存在的
`fuzz_regressions` 目标，Cargo 在运行测试前退出 101；已改为真实
`fuzz_r3`，不将该次空跑记通过。未 push，未修改其他 worktree。

本轮已完成结果（不是引用变基前结果）：

- `rebase-targeted-final.log`：远端六组 **133 passed、0 failed**。
  engine 74、fuzz_r3 16、kn_panel_capture 7、kn_panel_services 9、
  kn_r2_blocks 23、kn_r3_camera 4，新增通知组合回归与所有冲突相关测试全过。
- `rebase-clippy.log`：`clippy --all-targets -- -D warnings` 退出 0。
- `rebase-all-tests.log`：全量 Rust **158 个目标、1139 passed、0 failed、
  2 ignored**，自动解析汇总 `rebase-summary.json`。
- `rebase-fmt.log`、`rebase-typecheck-local.log`：退出 0；
  `rebase-catalog-local.log`：12 passed、0 failed。
- `rebase-editor-{kids,services}.json`：均 `ok:true`。
- 指定远端 `cargo build -q --bins && npm run -s test:tools` 首次在同步时
  SSH 连接关闭（退出 2），未执行 tools，日志 `rebase-remote-tools.log`；
  已单独重试该完整命令，日志 `rebase-remote-tools-retry.log`，待最终结果。
  前面的全量 Rust 已完整退出 0，不与该同步故障混为失败或重复报通过。

### 上游 #87 合入后的第二次变基（本节覆盖前述中间基线）

检查期间共享的 origin/main 又前进到
`ed1a005cd0f1527cfe4791f95ca58dd579ab2766`（#87 r3-translator，另含
#93 perf、#94 player）。再次 fetch 后已将三个提交重放到该基线，作者仍不变：
`10b5c242c402d8dab37067f84940f4c9f82a56e8`、
`dade16bc7c07311d12d0524acefade0191ee1b81`、
`5b94200a922a679e0c4dca4b0c8242745c6b2f0b`（合入 #87 后同步占位块说明，
并在 enabled execution 诊断保留 block type，替代短暂的 `6037d6a`/`d40ceeb`）。

- `src/engine.rs` 新冲突保留 #87 对四种 disabled statement 占位块的
  专用跳过规则，以及 value/boolean reporter 的类型、动态输入求值和
  disabled_param 错误优先级；仅对 enabled execution 占位块保留本分支
  原有可操作诊断。不用旧版 execution-only 分支盖掉上游新语义。
- `src/engine/kn_panel.rs` 自动合并后逐段核对，完整保留 #87 的
  ConversionPlaceholder reporter 与 children/编译/求值逻辑，
  并继续统一 camera/AI/translation/kids 通知，不添加第二条通知通道。
- 覆盖文档三次冲突再次分别通过生成器重建，最终生成无 diff。
- 前述 133 定向及 1139 全量 Rust 成功对应 `823e2c5` 中间基线；
  最终 `ed1a005` 源码会额外包含 kn_r3_translator 定向组并重跑所有门禁，
  不冒用前一轮结果。等待中间 tools 链退出后才启动最终 cargo，保持串行。

最终基线的本机 fmt、类型检查、分类/覆盖 12 项已重新通过，日志均为
`rebase-final-*`。最终源码指纹 `rebase-final-source-hashes.json` 和完整
历史 bundle 已保存；后者用于远端历史依赖的真实 git show，不修改测试。

中间 tools 重试已执行完毕，退出 1：2211 tests、2126 pass、5 fail、
80 skipped。3 项为已授权的 qwen-chat 缺失；kn-partial-frequency 与
r3-render 两个文件因远端无 Git 历史在初始化失败。后两项不算已通过，
最终基线会传入完整历史，在真实 git show/ls-tree 环境重新执行全部 tools。
最终基线串行链已启动，日志 `rebase-final-{targeted,clippy,all-tests,
remote-tools}.log`；尚未完成不计通过。

### 最终基线 Rust 门禁（已完成）

- 最终基线为 `ed1a005cd0f1527cfe4791f95ca58dd579ab2766`，当前分支 tip
  `5b94200a922a679e0c4dca4b0c8242745c6b2f0b`。
- `rebase-final-targeted.log`：七组 **142 passed、0 failed**，包含
  engine 74、fuzz_r3 16、kn_panel_capture 7、kn_panel_services 9、
  kn_r2_blocks 23、kn_r3_camera 4、kn_r3_translator 9。
  两边所有冲突相关测试及新增混合通知回归全过。
- `rebase-final-clippy.log`：严格 clippy 退出 0。
- `rebase-final-all-tests.log`：**160 个目标、1157 passed、0 failed、
  2 ignored**；自动汇总 `rebase-final-summary.json`。
- `rebase-final-fmt.log`、`rebase-final-typecheck-local.log`：退出 0；
  `rebase-final-catalog-local.log`：12 passed、0 failed。
- `rebase-final-editor-{kids,services}.json`：均 `ok:true`。
- 用户指定的 `bash E:/nekoc-wt/_remote.sh "cargo build -q --bins && npm run -s test:tools"`
  已实际执行完毕，build 成功，tools 为 2241 tests、2152 pass、5 fail、
  84 skipped（`rebase-final-remote-tools.log`）。其中 3 项缺历史 qwen-chat，
  另 2 个文件依赖 git show，在默认远端非 Git 同步目录初始化失败；后两项
  不作豁免通过，正通过完整历史环境重新执行全部 tools。
- 完整历史由当前仓库 `git bundle create ... HEAD origin/main` 提供，
  验证 bundle 完整后传入远端 target，下设独立 bare repo 和索引，
  用 GIT_DIR/GIT_WORK_TREE/GIT_INDEX_FILE 指向同一份待测源码。
  不改测试、不伪造 git 输出、不改远端 wrapper。远端再次运行 typecheck
  和完整 `npm run -s test:tools`，日志 `rebase-final-tools-history.log`，待结果。

## PR #100：最新 main 后七项 CI 失败修复（2026-11-21）

本节为最新任务；前述 `ed1a005`、`4b311fd` 等旧基线及其通过数量
不能作为本次验证结果。按要求已先 fetch，再 rebase 到
`origin/main=d4a86dfe02c0484bef10024c37298cbd02cb6cb1`（含 #92 r3-kntext）。
三个旧提交重放后为 `e7fe7d9`、`09604b9`、`1aa4d66`，作者均保持
`fttawa <w17713310790@163.com>`；覆盖文档三次冲突分别使用
`node tools/compat/kn-catalog-status.mjs --snapshot docs/kn-block-coverage.md`
重建，不选旧侧覆盖。当前修复再生成覆盖表无内容变化。

### 原样复现与根因

`pr100-kntext-before.log` 精确复现用户列出的七项失败：16 passed、7 failed。
根因不是 kntext 数值/文本语义，而是上游 r3-scheduling 的等待生命周期
（`b39f5f18`、`3118c4f`）：更新末尾初始化等待；后续帧尾观察到期；
下一更新入口才解除 blocker 并执行后继。原组合测试仍假设到期当帧续行，
使 writer、glide 登记、stop、clone 删除均在错误采样帧被断言。
已核对 `Op::Wait`、`task_runnable`、帧入口/尾的 wait 状态及
`docs/kn-r3-scheduling.md` 官方原生逐帧证据。

### 修复范围与保留行为

- 只修改 `tests/kn_r2_blocks.rs` 和 `docs/kn-r2-blocks.md`，
  不修改运行时，不回退 main 的等待边界、毫秒累加、文本、translator、
  JIT、fuzz 防护或统一 panel 通知。
- 延迟 glide 显式增加等待到期后的零 dt 更新，以 x=35 登记起点，
  再 125ms 后精确断言 (51.25,15)，保留真实登记顺序而非解释器创建顺序。
- 停止和删除测试分为 100ms 到期帧与下一 25ms 请求帧；到期帧已到 x=30，
  非全停请求帧最后增量到 x=35，随后清理且不 snap；全停保留 x=30。
- writer 与画笔测试先断言到期帧的运动位置，再执行后继，
  保留精确坐标、逐段画笔、最终单轴校正与取消后多帧无移动断言。
  并发 writer 增加默认 JIT 配置，七项均检查 JIT 开/关。
- 文档明确旧局部适配器的调用顺序不覆盖上游较新的官方等待调度证据；
  无 epsilon、通用容错、放宽坐标或伪造服务成功值。

### 本轮检查（结果待链完成补齐）

- `bash E:/nekoc-wt/_cargo.sh test --test kn_r2_blocks`：
  **23 passed、0 failed**，`pr100-kntext-targeted.log`。
- 进一步加强 JIT 覆盖后，已启动相关 11 组、严格 clippy、全量 Rust、
  bins build 的串行链，所有 cargo 均经指定 `_cargo.sh`，没有并行 cargo。
- 本机 typecheck 通过；五个相关 Node 文件 **19 passed、0 failed**
  （分类/覆盖、r2 corpus、partial2、r3 scheduling、r3 text）。
- 最新日志使用 `dist/r2-knblocks/pr100-kntext-*` 前缀。
  全量 tools 将补齐真实 Git 历史后运行，使用远端局部 `.git` 指针及
  repo 配置，不导出 GIT_DIR/GIT_WORK_TREE/GIT_INDEX_FILE，避免前轮
  #96 checkout 子测试继承错误工作目录；既有语料缺失仍独立报告。

本轮没有生成或修改 `.bcmkn`，也没有修改 KN 运行时，因此不触发新增
editor-compat 门禁，不拿旧基线 editor-compat 冒充本轮运行时认证。
尚未提交本轮修改，未 push，报告与 dist 不入提交。

本轮进展补记：
- `pr100-kntext-related.log`：加强 JIT 覆盖后相关 **11 组、198 passed、
  0 failed**，包括 engine 74、fuzz 16、jit_differential 37、jit_r3 7、
  panel_capture 7、panel_services 9、r2_blocks 23、camera 4、sched 4、
  text 8、translator 9。
- `pr100-kntext-clippy.log`：严格 clippy 退出 0，fmt 通过。
- 首次全量 Rust 在 lib 的 aarch64 编译测试期间 SSH 断连退出 255，
  未完成，不能计通过。已确认当前 worktree 无残留 cargo/测试进程后，
  同样经 `_cargo.sh` 以 `-- --test-threads=2` 重跑全量并接续 bins build，
  日志 `pr100-kntext-all-tests-retry.log`，未修改测试或跳过该用例。
- 本机完整 tools 初次为 2344 tests、2259 pass、6 fail、79 skipped。
  其中 5 项为此前已授权的 qwen-chat/任务语料缺失；另 1 个文件
  `r2-player-export.test.mjs` 因本机缺 `fflate` 初始化失败。
  已按现有锁文件 `npm ci --ignore-scripts` 修复（无 lock/源码改动），
  该文件复验为 5 passed、0 failed、3 skipped；这不是功能修复。
- `r2-evidence-checkout.test.mjs` 本机两个 autocrlf 配置均通过，
  当前不再使用污染子进程的 Git 环境变量。完整 tools 最终结果待补齐。

第二次全量 Rust 在 15 个目标、229 项已通过后再次因 SSH 断连退出 255，
仍不计全量通过。已确认无本 worktree 残留 cargo 后启动持久化运行：
依旧由 `_cargo.sh test --all-targets --no-fail-fast -- --test-threads=2`
启动，忽略目录内的 SSH 包装只增加 HUP 防护、远端日志和退出码落盘，
不修改共享 `_cargo.sh`/`_remote.sh`，不跳测试、不运行第二个 cargo。
原始远端结果保存在本 worktree 对应 `target/pr100-kntext-durable-rust.*`。

安装锁文件依赖后的默认并发 Node 重跑没有完整结束摘要，不能据此
宣布全量通过；改以 `node --test --test-concurrency=4 tests/*.test.mjs`
执行同一完整测试集合，不删除或跳过失败用例。

### 合入 #105 后的最终基线（覆盖本节先前中间基线）

检查期间 `origin/main` 又合入与本任务画笔回归直接相关的 #105。
再次 fetch 并将分支变基到 `68cc8061c9cec28c199ff5dc5e1635e627887753`，
保留 `8b0b4ff`/`b610311` 的画笔 origin 合成与重复 pen-down listener 语义。
变基前将仅有的两文件修复保存为专用 stash，重放完成后 apply 恢复；
没有丢弃任何用户改动。三次覆盖文档冲突仍分别用生成器重建。
三提交现为 `488cd52`、`4a615dd`、`cd9639b`，作者均保持指定身份。

本轮修复仍仅两文件：测试等待取样与说明文档，无运行时/官方语料改动。
此前 198 项与严格 clippy 是 `d4a86df` 中间基线结果，不能冒充
包含 #105 的最终结果。最终重新跑 12 组（新增 `r3_knpen`）、clippy、
全量 Rust、bins build；均通过 `_cargo.sh`，旧进程退出后才启动新 cargo。
最终日志前缀改为 `dist/r2-knblocks/pr100-pen-*`。

节点工具检查使用当前 Git 完整历史 bundle + 精确两文件 patch，
在本 worktree 对应远端 `target/pr100-pen-node-checkout` 隔离 checkout
运行（不接触其他 worktree）。测试前核验 HEAD 及源码 LF 归一化 SHA-256，
不导出 Git 定位环境变量；共享只读语料与依赖，完整运行
`node --test --test-concurrency=4 tests/*.test.mjs`，不排除用例。
只使用 SCP 传输 tar 包，避免上一尝试中经同步 wrapper 的 stdin 被消费，
gzip 输入失败；该次测试根本未启动，不记为测试结果。

最终检查仍在执行，未提交本轮修复，未 push。完整结果与提交号待补齐。

### 调度恢复后的核验（2026-11-21）

已接收调度者的新要求：不再启动本机全量 Node；全量 Node 通过
`bash E:/nekoc-wt/_remote.sh` 执行，所有 cargo 仍经 `_cargo.sh` 串行运行。
恢复时工作树仅两个预期文件修改和未跟踪报告。fetch 后再次变基至
`88c45c01070d459fbcc2741c5fe7c99cfa069d02`（#110 r2-tsdiag），无冲突；
两文件补丁完整恢复，三个重放提交为 `2f29596`、`f56a767`、`8c61247`。

前轮结果修正与失效范围：
- 旧持久 Rust 最终退出 101，`k4forlowering` 有一项失败。该运行期间
  曾同步更新源码，不能作为任何固定最终基线的认证；本轮将该组加入定向复验。
- `pr100-pen-checks-transport-retry.log` 最终为 shell 语法错误退出 2，
  新基线 cargo 链未执行，不能根据空日志声明通过。恢复后新脚本均先 `bash -n`。
- 旧远端隔离 Node checkout 未提供测试硬编码的 `target/debug/nekoc`，
  出现大量 spawn 返回 null 的失败（最终 295 fail）；这不是通过结果。
  本轮先由 `_cargo.sh build --bins` 构建，再在 wrapper 同步后的根目录执行，
  补齐本 worktree 的完整 Git 历史，不导出 Git 定位环境变量。
- 已结束的旧本机逐文件运行：213 文件、2353 tests、2265 pass、5 fail、
  83 skipped；五项均落在已授权历史语料相关文件。此为旧基线记录，
  不代替本轮远端全量结果。调度恢复后不再运行本机全量。

本轮日志使用 `pr100-resume-*`，固定源码指纹记录于
`dist/r2-knblocks/pr100-resume-source.json`。定向增加 `k4forlowering`，
随后严格 clippy、bins build、全量 Rust 和远端全量 Node；无跳过新增失败。

本轮已确认结果：
- `pr100-resume-related.log`：13 组 **206 passed、0 failed**，包含
  `kn_r2_blocks` 23、engine 74、fuzz 16、jit_differential 37、jit_r3 7、
  k4forlowering 4、panel_capture 7、panel_services 9、camera 4、sched 4、
  text 8、translator 9、r3_knpen 4。七项原 CI 回归全部通过。
- `bash E:/nekoc-wt/_cargo.sh fmt --check` 退出 0；覆盖表重新生成后
  `git diff --exit-code -- docs/kn-block-coverage.md` 无内容差异。
- 运行后核验 HEAD 和五个关键源码 LF 归一化 SHA-256 与记录完全一致。
- 串行全量检查已启动：clippy → bins build → 全量 Rust → 远端 Node。
  远端各阶段原始日志与退出码写入 `target/pr100-resume-*.log/.exit`；
  本机只保存日志，不运行全量 Node。当前仍待全量结果，未提交、未 push。

### 重启后恢复与 #101 集成

恢复时无未完成 rebase，只有预期两文件补丁与本报告。先 fetch/rebase 到
`016ffa7251d448ac3d037b721d6638bcc057ca26`（#98 knmonitor），覆盖表
三次冲突全部通过生成器重建；随后从远端持久文件恢复了该基线的实际结果：
严格 clippy、bins build、定向检查全部退出 0；全量 Rust **170 个目标、
1218 passed、0 failed、2 ignored**，日志
`dist/r2-knblocks/pr100-reboot-all-tests-recovered.log`。
本机等待超时不代表远端失败，恢复时确已核验 `.exit=0`。

再次 fetch 发现 #101 knpartial，已变基至
`c1e908b06a6523c5fa52f00778076b9b6b224357`。唯一源码冲突是 module 声明，
同时保留 `kn_kids` 和 `kn_lists`；列表复制的共享引用/回引逻辑完整保留。
覆盖表三次冲突继续使用生成器重建。重放提交为 `ba4991e`、`c92e9c0`、
`0f9127f`，作者仍为指定身份。

恢复补丁时遇到共享 stash 栈被其他 worktree 插入的新条目，误按序号
应用了另一任务 stash。已保存误应用 diff，核对新增文件与该 stash
内容逐字节一致后，仅撤销本次误应用；原 stash 未删除、其他 worktree
未修改。随后按本任务固定 stash 哈希 `6d055ca6ee5ed4e0edc98c3ba1e719fa287a0cc0`
恢复，最终只留下预期两文件补丁。此后不再按可变序号定位 stash。

#101 基线重新启动 16 组定向（含 knpartial、knmonitor）、严格 clippy、
build、全量 Rust，以及经 `_remote.sh` 执行的远端完整 Node。
所有 cargo 仍经 `_cargo.sh` 串行执行。远端保存
`target/pr100-finish-*.log/.exit`，本机阶段日志为
`dist/r2-knblocks/pr100-reboot-*.log`，顶层日志 `pr100-finish-transport.log`。
固定源码 HEAD 与哈希存于 `pr100-reboot-source.json`，旧基线结果不冒充新基线。

按调度者最新“所有改动提交”要求，最终提交将包含本报告（覆盖旧消息中
报告不入提交的要求），但仍不提交 dist、官方 bundle 或第三方作品。
本次测试时序修复没有修改运行时或作品文件，未伪造服务成功结果。

### #101 固定基线检查已完成

固定基线 `c1e908b`、源码 HEAD `0f9127f`，原始日志
`dist/r2-knblocks/pr100-reboot-{related,clippy,build,all-tests,node}.log`：

- fmt 退出 0，16 组定向 **219 passed、0 failed**（含 r2_blocks 23）。
- 严格 clippy、bins build 退出 0。
- 全量 Rust **171 个目标、1224 passed、0 failed、2 ignored**。
- 远端 typecheck 退出 0；全量 Node **2498 tests、2405 pass、2 fail、
  91 skipped、0 cancelled**，完整运行已结束，退出 1。
  两个失败均在 `kn-partial-frequency.test.mjs`：
  `task corpus reproduces exact sample and regression partial frequencies`、
  `reports retain dormant caveats, full zero rows and deterministic generated artifacts`。
  远端 projects 任务语料统计为 0，而冻结基线要求 16 个作品、40421 节点。
  此为此前明确允许单列的任务语料缺失，不计测试通过、不修改断言或冻结统计。
  qwen-chat 三项本轮已通过，未作豁免。其余测试均无失败。
- 完整 Node 经 `_remote.sh` 执行，测试前验证完整历史、当前源码哈希
  及真实 bins 产物；不是旧隔离 checkout 缺 binary 的运行。

提交前 fetch 又发现 #111 import-health（`3ed4bde`）。先提交已验证的
时序修复与报告，再按要求 rebase 并验证新基线，不推送。

### #111 后的提交与复验

已提交时序修复、说明文档及本报告，随后变基至
`3ed4bdefa8dc22111956624dca0f3e285d63f9dc`（#111）。当前修复提交为
`0fb7f69fd2ab80e27a29df65b236d067a113ff4b`，前置三提交为
`34577c7`、`916a30c`、`b53e535`；作者/提交者均为指定身份。
仅覆盖表有冲突，三次都经生成器重建；无源码冲突或行为回退。

新基线 17 组定向 **240 passed、0 failed**，包括新增的 health 21 项，
原七项仍覆盖解释器与默认 JIT 配置（r2_blocks 23 项全过）。
两次连接在 clippy 启动前中断，恢复查询确认远端尚无 clippy pid/exit，
不计作测试失败或成功；改由指定 `_cargo.sh` 直接串行接续 clippy、
bins build、全量 Rust，日志前缀 `pr100-health-*-direct.log`。
全量 Node 仍仅在远端经 `_remote.sh` 执行。

#111 固定基线完整结果已恢复确认：严格 clippy、bins build、typecheck
均通过；全量 Rust **172 个目标、1246 passed、0 failed、2 ignored**。
远端 Node **2521 tests、2425 pass、2 fail、94 skipped、0 cancelled**；
失败仍仅为上述 `kn-partial-frequency` 两项任务语料缺失，未出现新增失败。
实际成功续跑通过带最终命令有限重试的 `_cargo.sh`/`_remote.sh` 包装执行，
完整日志为 `pr100-reboot-{clippy,build,all-tests,node}.log`，
顶层 `pr100-health-retry2-transport.log`，远端 `target/pr100-health-*`。

本次恢复无未完成 rebase，仅报告待提交。fetch 后 main 前进至
`d3a96e0`（包含 #108 async、#112 memory、#113 templates2）。
先保存已完成检查记录，再变基并验证新增变更；不推送。

### #108/#112/#113 后的最终基线复验

已将前轮完成结果另行提交，并变基至
`d3a96e0ef70088fcddff27338a75192ea912c1c8`。无未完成 rebase，
覆盖表冲突通过生成器重建，其他源码自动合并后保留双方逻辑。
当前修复提交 `44beacc`，前置实现 `c11f68e`、`12324b4`、`69aec0e`，
检查记录提交 `7ccce64`；作者和提交者均保持指定身份。

此基线包含 async helper/timer、clone payload 回收及新模板；
重新运行 18 组定向（含 `r4_templates2`）、严格 clippy、bins build、
全量 Rust 和远端全量 Node，日志独立保存为 `pr100-d3-final-*`。
所有 cargo 由 `_cargo.sh` 串行启动，全量 Node 由 `_remote.sh` 启动，
不运行本机全量 Node。固定源码及完整 Git 历史已记录，
不将此前 #111 基线结果冒充本轮结果；最终检查结果待补齐。

本轮第一次定向运行在 engine、fuzz、jit_differential 通过后，
启动 jit_r3 时出现 `could not execute process ... (never executed)` /
`No such file or directory`，不是断言失败，后续阶段未执行。
恢复查询确认对应 target 产物路径已不存在。为避免共享产物/同步干扰，
本 worktree 的 target 内建立 `pr100-d3-frozen` 完整历史快照，
采用独立 `--target-dir target/pr100-d3-frozen/target`。
仍由指定 `_cargo.sh` 启动每个 cargo，不并行运行本任务 cargo；
Node 在同一快照内使用实际构建的 bins，并仍经 `_remote.sh` 启动。
快照以当前完整历史 bundle 建立，执行前核验 2320 个跟踪文件的
LF 归一化 SHA-256（报告不参与源码哈希）。独立验证日志前缀
`pr100-d3-isolated-*`，未执行或中止的阶段不计通过。

## 2026-11-29：按要求合入最新 main（含 #102）

恢复时无未完成 rebase，只有上轮报告补记未提交；先以指定作者提交保存。
已执行 `git fetch origin main`，随后 rebase 至
`3e345c7`（#102 runtime source map，包含 #117 tsstring、#116 PWA 和 v0.5.0）。
六个提交全部重放，三次覆盖表冲突均由
`node tools/compat/kn-catalog-status.mjs --snapshot docs/kn-block-coverage.md`
重新生成；其他源码无文本冲突，双方功能均保留。

复核发现自动合并后的实质 API 冲突：`kn_kids` 帧尾错误仍调用已被
#102 移除的 `error_location::at_block`。已改接 `Engine::located_error`，
保留 typed diagnostic 的内层 reporter 身份、actor 和 TS 源位置。
增加 `kids_steps_reporter_failure_keeps_source_map_and_prevents_motion`，
覆盖 sourceMap 有/无、解释器/JIT，断言错误定位一次且失败后不移动、
不执行后继；覆盖表按生成器更新新增 list_length 测试引用。

本机 fmt、typecheck 已通过；相关纯前端五个 Node 文件 27 项通过。
async/string 文件有 CLI 语义回归依赖本机不存在的 `target/debug/nekoc.exe`，
出现 spawn status=null，不能记为通过，改在远端构建 bins 后复验。
首轮 Rust 指定入口因 SSH 握手连续失败，最终同步退出 2，未执行测试；
已通过 `_cargo.sh` 串行重试，最终结果待下文补齐。
未运行本机全量 Node，未 push。

最终远端验证状态：两次 `_cargo.sh` 均在 8 次 SSH 握手/同步重试后
退出 2（`Connection closed ... port 24961` / `_cargo-remote: sync failed`），
没有启动 Rust 测试或构建，不能宣称通过。当前 main 再 fetch 仍为
`3e345c775c2dae30cc9c8e3ed078ab41011c6c62`，分支已包含该提交。
fmt、typecheck 和 27 项纯前端定向检查通过；依赖 CLI 的 Node 测试
因本机缺可执行文件尚待远端复验，不将旧基线通过数量替代本轮结果。
rebase 已正常 `--continue` 完成，无冲突索引；所有本轮修复与记录保存提交，
未 push。远端可用后仍需补跑 Rust、CLI 相关 Node 与运行时 editor-compat 门禁。
