# KN 与 K4 本机共享云后端

默认不传云参数时，播放器之间相互独立，且不连接编程猫服务。KN 从作品保存值开始。K4 云标量从 `0` 开始、云列表从 `[]` 开始。显式启用后端后，缺失的键沿用各自默认值。
K4 积木的类型检查、UTF-16 长度限制和索引处理仍在 `src/engine/cloud.rs`，不会因选择后端改变。
官方离线证据的既有范围见 [kitten4-cloud.md](kitten4-cloud.md) 和 [第二组探针](kitten4-partial-cloud-2.md)。本机共享协议不是官方在线协议。

## 两个播放器共享

先创建用于存储的目录，然后在两个终端运行（端口必须不同）：

```powershell
cargo run --bin web -- game.bcm --port 4173 --cloud-file dist/room.json --cloud-namespace demo --cloud-user alice
cargo run --bin web -- game.bcm --port 4174 --cloud-file dist/room.json --cloud-namespace demo --cloud-user bob
```

两个实例必须使用**同一绝对文件路径**（例中从同一目录启动）、同一 namespace 和同一作品的云变量 ID。
也可以把 `game.bcm` 换成 [KN 签到簿示例](kitten-n-cloud.md) 编译出的 `demo.bcmkn`。
公共标量、KN 编码列表及 K4 原生公有列表跨用户共享。私有标量和 KN 本地列表按 `cloud-user` 隔离。KN 优先按类型与 `cvId` 匹配，缺少绑定时使用作品内 ID。K4 优先使用 `cvid`，没有时使用作品内 ID。重新绑定、修改名称或另存新作品可能产生不同存储键。
`cloud-user` 只是本机测试名称，不是账号、token 或登录身份。不同作品请用不同 namespace。

原生窗口使用相同 Rust VM / CloudSession：

```powershell
cargo run --features desktop --bin web -- game.bcm --desktop --cloud-file dist/room.json --cloud-namespace demo --cloud-user alice
# 导出的独立 exe 也接受 --cloud-file / --cloud-namespace / --cloud-user
```

`nekoc run`、`k4-trace` 接受相同云参数。`--cloud-memory` 只在同一个 web host 内共享，独立进程请用 `--cloud-file`。
后端选择仅由宿主命令行控制；页面、作品内容不能指定本地路径。排行榜只保留离线状态，不制造排名数据。
**已知舞台缺口：**官方匿名离线有“未登录用户 + loading”排行榜 DOM 壳，本地尚无该壳；云列表仍走通用 DOM 面板而非官方 PIXI 皮肤，不能声称像素一致。具体取证见 [官方离线证据](k4cloud-offline.md)。

## 同步、并发和故障

- `CloudBackend::load_many/store_many` 批量读取、写入，默认逐个调用 `load/store` 以兼容已有后端。`lock_frame` 可提供持有至帧提交的独占视图。未实现该接口的后端只提供帧快照和最后写入覆盖语义。内置内存后端在同一进程内也按帧串行更新。
- 文件后端用 `room.json.lock` 的操作系统独占锁。从每帧刷新到提交持锁，因此两个实例同时执行增减或列表追加不会从同一个旧值互相覆盖；另一个实例在下一次 `advance` 看到提交结果。
- 锁覆盖的是一次播放器 `advance`（可含宿主显式选择的多个 tick），不是逐积木广播或网络实时同步。暂停实例要在继续推进帧后才能刷新。
- 更新列表时原地替换内容，保留本地已经取得的列表引用。数据文件用同目录临时文件刷新替换。**运行时不要删除/替换 `.lock` 文件，也不要通过软/硬链接等不同路径别名访问同一数据文件。**
- 数据文件仍使用版本 1 的 JSON。无效 JSON、版本、值类型、目录和权限错误显式失败，不用空状态覆盖损坏文件。文件锁可由进程退出自动释放。
- 成功帧才写回。先检查整批变动，再把本帧的所有键写入同一临时文件，刷新后一次替换。单次替换只覆盖同一个 `advance` 中的变动。跨帧操作、断电后的持久性和第三方后端的提交行为没有相同保证。文件锁没有超时，另一个进程的慢帧会阻塞本进程。仅适用于本机磁盘。
- JSON `null` 沿用既有本机协议表示 NaN；列表 undefined 与非有限数经 JSON 后不能完整区分，不把本机持久化称为官方在线值保真。孤立 UTF-16 surrogate 仍是 VM 已知限制，未验证。

回归：`cargo test --test cloud_shared` 会先启动两个已运行的读取 VM，再并发启动两个独立测试进程，各做 20 次公共/私有增减与列表追加，检查公共计数 40、列表 40 项、私有计数各 20，并验证读取实例无需重新 attach 即可刷新。
