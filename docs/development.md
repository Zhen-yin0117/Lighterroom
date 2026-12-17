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
