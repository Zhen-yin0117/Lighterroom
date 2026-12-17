# 开发与实测指南（M1–M2）

## 环境

- Rust（stable，`rustup` 安装）
- Node.js 20+
- macOS 上需要 Xcode Command Line Tools

```bash
cd apps/desktop
npm install
npm run tauri dev        # 启动伴侣端（Vite + Tauri）
```

## 自动检查

```bash
cd apps/desktop/src-tauri && cargo test     # 单元测试 + 双通道端到端测试（假插件）
cd apps/desktop/src-tauri && cargo clippy --all-targets
cd apps/desktop && npm run build             # TypeScript 类型检查 + 前端打包
cd apps/desktop && npm run check:lua         # 插件 Lua 5.1 语法与全局变量检查
```

`tests/bridge_e2e.rs` 用一个模拟 LrC 插件的假插件跑完整协议：TCP 指令通道收发 NDJSON、HTTP 回传 ack、token / Origin / Host 拦截、socket 不通时走心跳捎带、无 ack 时用同一 id 重发一次后超时。

## 在 Lightroom Classic 里实测（M1 验收）

> 建议先用一个**测试目录（catalog）**和一个测试照片文件夹，不要直接在主目录上试。

1. `npm run tauri dev` 启动伴侣端，打开 **设置与诊断**，点 **安装插件**。插件会被复制到
   `~/Library/Application Support/Adobe/Lightroom/Modules/LighterRoom.lrplugin`。
2. 重启 Lightroom Classic。打开 **文件 › 增效工具管理器**，确认 LighterRoom 已启用。
3. 回到伴侣端，状态应变为 **已就绪**，点 **测试连接** 应显示往返毫秒数。
   在 LrC 里 **图库 › 增效工具附加功能 › LighterRoom 状态…** 也能看到指令通道和心跳状态。
4. **验收 1**：把一个从未导入过的照片文件夹拖进伴侣端的拖放区。预期：
   - 不出现导入对话框；
   - 左侧"文件夹"面板选中的是这个真实文件夹（不是"上一次导入"）；
   - 新照片被选中，并自动进入 **修改照片** 模块；
   - 伴侣端列表显示"新入库 N 张 · 已锁定文件夹视图"。
5. **验收 2**：往同一个文件夹里再拷几张新图，再拖一次。预期：只入库新增的几张，视图仍锁定在完整文件夹，不会跳到"上一次导入"。
6. **休眠测试**：让 Mac 睡眠 1 分钟以上再唤醒，再拖一次文件夹，应当仍然成功（插件会检测到休眠并重建指令通道）。

插件日志：`~/Documents/LrClassicLogs/LighterRoom.log`。

## 与 SPEC 的偏差（M1）

- JSON 解析器是 `plugin/LighterRoom.lrplugin/JSON.lua`（自写，MIT），不是 `lib/json.lua`：LrC 的 `require` 只能加载插件根目录下的模块。
- 拖入单张照片时，使用它所在的文件夹。
- 文件夹扫描只看第一层（与 LrC 不勾选"显示子文件夹中的照片"时一致），子文件夹不会被导入。

## 监听会话（M2）

- 会话列表保存在 `~/.lighterroom/sessions.json`，伴侣端启动时恢复已开启的会话。
- 每个会话一个任务，处理流程：notify 事件（不递归）→ 每 200 ms 轮询一次待处理文件 → 文件大小和修改时间 800 ms 内都没变、且文件夹 800 ms 内没有新事件，才发出 `sync_folder`（`import_only`，并附带 `only_if_active_source_is`）。如果事件一直不停（例如联机拍摄），已稳定的文件最多等 3 秒也会发出。
- 0 字节的文件、已被删除的文件、临时文件和隐藏文件不会发出。
- 开启会话（或伴侣端重启）时先扫描整个文件夹补齐一次，扫描到的文件同样要通过稳定检测；已在目录中的照片由插件跳过。
- LrC 离线时，已稳定的文件先排队，连接上后再发。插件没有确认的批次会重新排队。
- 文件夹不存在时（例如移动硬盘拔掉），会话显示"不可用"，每 5 秒重试一次。

### M2 验收（LrC 15.2.1 实测）

1. 监听 `Shoot-A`，并让 LrC 停在该文件夹的"修改照片"模块。
2. 往 `Shoot-A` 拷入一张新图：1.26 s 后插件开始入库。LrC 的照片数从 5 张变成 6 张，模块和选中的照片都没变。

自动化覆盖：`cargo test --test watch_e2e` 用真实文件系统、真实 bridge 加一个假插件，检查以下几点：
- 新文件 2 秒内送达；
- 模式是 `import_only`，且不切模块；
- `.part` 文件被忽略；
- 暂停期间不发任何东西；
- 恢复后会补齐；
- 会话会被保存。

稳定检测和防抖的时间边界由 `watcher::stability` 的单元测试覆盖。

## 极速初筛（M3）

- 预览提取：`src-tauri/src/raw_preview/`，纯 Rust，内存映射读取，取容器里最大的可用内嵌 JPEG（只接受 baseline / progressive），方向取自 RAW 容器。
  - 支持：TIFF 系（ARW、CR2、NEF、DNG、PEF、ORF、RW2 等）、RAF、CR3，以及 JPEG / PNG / WebP 原图。
  - 内嵌图长边不到 1600 px 时，画面角上显示「低清预览」。
  - 文件损坏或没有可用预览时显示占位卡，不会崩溃。
- 缓存：按显示尺寸渲染好的 JPEG 放在 768 MB 的 LRU 里，同一张图同时只渲染一次。预读当前图前 4 张、后 2 张；离当前图超过 6 张的预读请求返回 409 并丢弃。
- 协议：`lrpreview://localhost/<会话>/<序号>/<thumb|full|fit-N>`，元数据在 `x-lr-meta` 响应头里。
- 标记存在 `~/.lighterroom/cull/<哈希>.json`，重开同一文件夹会恢复。
- 送入 LrC 用现有的 `import_with_metadata`：星级和旗标总是精确写入（会覆盖 LrC 里已有的值）；色标只在设置里填了名称时才写。

快捷键：←/→ 翻页，Home/End，0–5 星级，6–9 色标，P 留用，X 排除，U 清除旗标，Space/Z 100% 放大，Enter 送入，I 信息层（含按键到画面耗时），F 全屏，Esc 退出。

开发工具：

```bash
cargo run --release --example preview_probe -- <文件...>      # 打印每个文件的预览候选和渲染耗时
cargo run --release --example make_raw_fixtures -- <目录> 100  # 生成 100 个合成 ARW 测速样本
```

### M3 实测（2026-12-18，LrC 15.2.1，测试目录）

- 100 个合成 6000×4000 ARW：连续翻页 30 张，按键到画面平均 1.8 ms，全部缓存命中（目标 30 ms）。
- 真实 RAF（4416×2944 内嵌图）：适屏渲染约 53 ms（未命中缓存时），预读会把它挡在按键之前。
- 12 张 JPEG 打上不同的星级、留用/排除旗标和两个色标后，以「全部（含排除旗标）」送入；直接查测试目录数据库，12 张的星级、旗标、色标全部与初筛一致。

### 与 SPEC 的偏差（M3）

- HEIC 暂不支持，显示占位卡（计划走 macOS ImageIO）。
- 尚未实现可选的 XMP 边车写入。
- 缓存存的是显示尺寸的 JPEG，而不是 RGBA 位图，内存占用小得多，解码由 WebView 完成。
- 真实相机 RAW 只验证过 RAF，其余格式靠合成样本测试。

## 导出管道（M4）

- 插件：`ExportFilter.lua` 注册为导出后期处理动作「LighterRoom 导出管道」。对话框里选管道、勾选「全部成片完成后把母版移到废纸篓」；每张渲染完就把母版路径和 EXIF 摘要发给 App（`/v1/export/begin|trigger|end`）。插件本身从不删文件；App 离线时弹窗提示，母版原样保留。
- App：每张母版按管道里的各路输出并行处理（照片间 2 线程，输出间 核数−1 线程）。每路：按画幅裁切 → 缩放到长边上限（不放大）→ 铭牌边框 → 白边或模糊背景补到画幅 → 编码。
- 体积上限：在质量 40–q 之间二分，取严格小于上限的最高质量；质量 40 仍超限则缩小 15% 重试。
- 铭牌：`templates/frames/*.svg`，resvg 渲染，字体用系统字体。格式见 `templates/frames/README.md`；用户模板导入到 `~/.lighterroom/frames`。
- 安全：输出先写 `.<名>.partial`，fsync 后改名；任务日志 `~/.lighterroom/jobs/<会话>.json`。母版只有在收到 export_end、所有输出成功、且大小和修改时间未变时才移到废纸篓，否则标记为「因失败保留」。会话 10 分钟无动静按超时处理并保留母版。App 启动时清理残留 partial、重排未完成输出。
- 管道配置在 `~/.lighterroom/pipelines.json`，在「导出管道」页编辑，右侧实时预览（内置示例图或自选照片）。

开发工具：

```bash
cargo run --release --example make_export_fixtures -- <目录>   # 生成 3 张带 EXIF 的 6000×4000 JPEG
cargo run --release --example frame_probe -- <照片>             # 按默认管道渲染并打印各路尺寸和耗时
```

### M4 实测（2026-12-18，LrC 15.2.1，测试目录）

- 3 张 6000×4000 JPEG（三个品牌的 EXIF），管道「原图 + 铭牌」，铭牌输出上限设为 0.8 MB。
- 一次导出生成 3 张原图 + 3 张铭牌图（2560×1980）；铭牌图 696–699 KB，质量 89，全部严格低于 800 000 字节；单路 0.2–1 s。
- 铭牌文字清晰，机型、镜头、焦距、光圈、快门、ISO、签名与 EXIF 一致。
- 3 个母版在全部输出完成后移入废纸篓（修改时间校验通过）；「最近导出」显示完成状态并可打开文件夹。
- 实测发现并修复：插件读元数据要用 `LrTasks.pcall`（普通 `pcall` 不能跨 yield，导致铭牌为空）；照片数 0 在 Lua 里为真，导致回退失效。
- 母版路径与 `destinationPath` 一致（RFC 中的【实测】项）。

### 与 SPEC 的偏差（M4）

- 铭牌用系统字体，没有内置字体（避免额外下载）。
- 完成通知不能点击跳转；在「最近导出」里点「打开文件夹」。
- 社媒输出默认不保留 EXIF（可按路勾选）。
- LrC 15.2.1 下插件有时不在启动时初始化，而在第一次用到时才启动；导出不受影响。

## 开源发布打磨（M5）

- 界面语言：「设置与诊断」里可选「跟随系统 / 中文 / English」。网页端存在 localStorage，Rust 端存在 `~/.lighterroom/ui.json`，托盘菜单和通知跟着变；切换后所有窗口重新载入，停在原来的标签页。LrC 插件里的文字跟随 Lightroom Classic 自己的语言（`TranslatedStrings_zh_cn.txt`）。色标名称不跟界面语言走，因为必须和 LrC 里的色标集一致。
- 日志：App 日志写到 `~/.lighterroom/desktop.log`（超过 2 MB 换到 `.log.1`），Rust panic 连同 backtrace 一起记录。
- 诊断包：「导出诊断包…」生成 ZIP，含 `summary.json`（App / 插件 / LrC 版本、连接状态、系统版本）、App 日志、插件日志、LrC 插件日志、`runtime.json`（去掉令牌）、监听会话、管道配置和最近 10 次导出记录。打包时把家目录换成 `~`、用户名换成 `<user>`、照片文件名换成 `photo-N`（同一文件名在包内对应同一个编号）。
- CI：`.github/workflows/ci.yml`，每次推送在 macOS 上跑 clippy 和全部测试，在 Windows 上跑 clippy 和编译。
- 发布：`.github/workflows/release.yml`。先把版本号同步改好（`Info.lua`、`InitBridge.lua`、`Cargo.toml`、`tauri.conf.json`、`package.json`，测试会检查前三者一致），再推送 `v<版本>` 标签。工作流生成 macOS 通用 `.dmg` 和 Windows `.msi` / `.exe`，放进一个草稿 Release，确认后手动发布。

```bash
git tag v0.3.0
git push origin v0.3.0
```

### M5 实测（2026-12-18）

- 切换 English / 中文 / 跟随系统：界面立即换语言，重启 App 后保持；`ui.json` 同步更新。
- 导出诊断包：11 个文件，约 30 KB。检查解压内容：不含本机用户名、照片文件名和令牌；日志里的路径显示为 `~/Pictures/…/photo-1.jpg`。
- App 检测到插件 0.2.0 → 0.3.0，点「更新插件」后已安装 0.3.0。

### 与 SPEC 的偏差（M5）

- 仓库首页 README 改为面向用户的中文功能介绍，英文版是 `README_EN.md`（SPEC 写的是 `README.md` / `README_CN.md`）；SPEC 本身移到 `docs/SPEC.md`。
- 托盘菜单的语言切换在重建菜单时生效，没有单独实测托盘菜单的显示。
- Windows 版只在 CI 上编译，没有在真机上跑过；安装包没有代码签名。

## 0.3.1 修复：导入反馈、只导入拖入的照片、连接

- **插件唤醒**：LrC 15.2.1 启动时不一定运行 `LrInitPlugin`（即使设置了 `LrForceInitPlugin`），插件要等第一次被用到（比如导出）才启动，左下角就一直显示未连接。现在 `Info.lua` 注册了 `URLHandler`，桌面端发现 LrC 已运行 15 秒以上但插件没有心跳时，会打开 `lightroom://dev.lighterroom.companion/wake`（macOS 用 `open -g`，Windows 用 `start`），每 20 秒最多一次、每个 LrC 进程最多 5 次（`src/wake.rs`）。插件已在运行时唤醒请求会被忽略。只对 0.3.1 及以后的插件发送。
- **拖入照片**：以前每拖入一张照片就同步一次它所在的整个文件夹，所以拖入 3 张会显示导入 100 多张，而且重复多次。现在 `sync_paths` → `sync::plan_dropped`：拖入的文件夹整体导入，拖入的照片只导入这几张，同一文件夹的照片合成一个任务。
- **进度和取消**：插件每 5 张照片一个写事务，事务之间向 `/v1/progress` 报告进度（最多每 400 毫秒一次），并在 LrC 活动栏显示可取消的进度条。进度会刷新等待确认的计时，长时间导入不会被误判为超时重发。同步日志里的「取消导入」发送 `cancel` 指令：还在排队的指令直接移除；正在运行的指令在当前 5 张之后停下，回执状态为 `cancelled`，已导入的照片保留在目录中（不会锁定文件夹视图、不切换模块）。

### 0.3.1 实测（2026-12-18，LrC 15.2.1，测试目录）

- 重启 LrC 后插件自动上线（日志里可见唤醒请求）。
- 从访达拖入 3 张照片：同步日志显示「3 张图片」，新入库 3 张。
- 拖入 150 张：进度从 0/150 逐步增加；点「取消导入」后 1 秒内停止，显示「已取消 · 取消前已导入 10 张」。
