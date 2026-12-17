# 开发与实测指南（M1）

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
