# LighterRoom — 开源工程总控规范（SPEC）

## 1. 项目定位与核心目标
**LighterRoom** 是一款开源（MIT License）、跨平台（macOS 优先，兼顾 Windows）、零外部依赖的 **Adobe Lightroom Classic（LrC）体验增强伴侣套件**（Unofficial Companion for Adobe Lightroom Classic）。

核心解决 LrC 作为“数据库优先”软件的五大高频痛点：
1. **静默入库 & 直达修图**：拖拽/右键文件夹跳过繁琐的导入确认弹窗，原地静默入库并直达 `Develop`（修改照片）模块。
2. **锁定全量文件夹视图**：向已修过的旧文件夹补充新图后，自动去重入库并强制将视图锁定回该真实硬盘文件夹，彻底告别“上一次导入（Previous Import）”导致的视图割裂。
3. **文件夹双向实时监听（Session 模式）**：将工作目录设为实时监听会话，硬盘新增或外部工具导出新图后，后台防抖自动静默入库且不打断当前文件夹视图。
4. **入库前极速初筛（Zero-Latency Culling）**：直接提取 RAW 内嵌 JPEG 预览图，实现毫秒级键盘翻页、100% 放大验焦、打星与留用/排除旗标，筛选完一键定向入库并同步旗标。
5. **社媒多规格与 EXIF 铭牌一键导出管道**：LrC 完成调色/蒙版/降噪渲染后，通过导出后处理钩子无缝交由伴侣端并行产出多规格成片（原图归档 + 社媒裁切/留白 + SVG EXIF 铭牌边框 + 防平台二压体积控制）。

---

## 2. 交互形态与视觉设计原则（共存手感）

### 2.1 双形态共存（Menu Bar / System Tray + 完整工作台）
- **常驻轻量入口（菜单栏 / 系统托盘）**：
  - 平时可最小化常驻顶部菜单栏（macOS）或系统托盘（Windows），不占桌面空间。
  - 提供**悬浮拖放目标 / 菜单栏快捷面板**：直接把照片文件夹拖入即可一键执行“静默入库 + 锁定文件夹 + 切入修改照片模块”，并实时显示 LrC 连接状态与当前活跃监听目录。
- **完整暗房工作台主窗口**：
  - 点击托盘图标或全局快捷键呼出完整窗口，包含四个清晰工作区：
    1. **Sessions（监听与导入工作区）**：管理实时监听文件夹列表、开关监听、一键同步、查看同步日志。
    2. **Cull（极速初筛工作区）**：全屏/沉浸式胶片带看图器、键盘流操作、100% 局部验焦、一键“仅将留用/标星照片送入 LrC”。
    3. **Export Pipelines（社媒导出管道编辑器）**：可视化配置多路输出规则、实时预览 SVG 边框与 EXIF 铭牌排版效果。
    4. **Settings & Diagnostics（设置与诊断）**：插件一键挂载/状态检测、语言切换、一键导出脱敏诊断包。

### 2.2 视觉与交互规范
- **中性灰暗房美学（Color-Accurate UI）**：界面必须采用无色偏的中性深灰阶（类似专业调色/暗房工具，例如 `#121214` / `#1A1A1E` / `#242429`），绝不使用高饱和渐变或花哨霓虹色干扰摄影师对照片色彩的判断；交互高亮克制使用低饱和琥珀/冷白。
- **键盘优先（Keyboard-First）**：初筛区完整复刻摄影师肌肉记忆（方向键切图、`1-5` 打星、`P` 留用、`X` 排除、`U` 清除、`Space`/`Z` 切换 100% 放大、`Enter` 送入 LrC）。
- **首日内置中英双语（i18n）**：前端界面、菜单栏与 LrC 插件菜单全部支持 `en-US` 与 `zh-CN` 无缝切换（默认跟随系统语言）。

---

## 3. 技术栈与 Monorepo 架构（零外部依赖）

严禁要求终端用户安装 Python、Homebrew、ExifTool 或 ImageMagick，所有核心能力必须原生编译打包进客户端（目标安装包体积 15~25 MB）。

### 3.1 技术选型
- **桌面伴侣端**：**Tauri v2**（Rust 后端 + React + TypeScript + Tailwind CSS 前端）。
- **LrC 插件端**：Lightroom Classic 官方 **Lua 5.1 SDK**（打包时随客户端内置分发）。
- **Rust 核心依赖方向**：
  - 文件系统监听：`notify` + `notify-debouncer-full`
  - 本地 HTTP 服务：`axum`（或 `tiny_http`）监听 `127.0.0.1` 动态端口
  - 图像高速缩放与色彩保留：`fast_image_resize` + `image` + `img-parts`（读写 ICC Profile / EXIF）
  - 边框与 EXIF 铭牌渲染：`resvg` + `tiny-skia`（内置开源字体，基于 SVG 模板动态渲染）
  - EXIF 解析：`kamadak-exif` 或 `nom-exif`（需覆盖主流 RAW 格式）
  - RAW 内嵌预览提取：纯 Rust 容器头解析器（见第 5 节）

### 3.2 目录结构
```text
LighterRoom/
├── apps/
│   └── desktop/                      # Tauri v2 伴侣端
│       ├── src/                      # React/TS 前端（Sessions / Cull / Export / Settings / i18n）
│       └── src-tauri/                # Rust 核心引擎
│           └── src/
│               ├── ipc/              # 本地 HTTP 服务 + 发往 LrSocket 客户端 + runtime.json 管理
│               ├── watcher/          # 文件夹监听、防抖、过滤临时/隐藏文件
│               ├── raw_preview/      # RAW 内嵌 JPEG 预览极速提取 + LRU 预加载缓存
│               ├── pipeline/         # 社媒多规格缩放、SVG 铭牌渲染、二分法防二压
│               └── plugin_manager/   # 检测 Adobe Modules 目录、一键挂载与版本更新
├── plugin/
│   └── LighterRoom.lrplugin/         # LrC Lua 5.1 插件包（构建时打包进 Tauri resources）
│       ├── Info.lua                  # 插件清单、Toolkit ID、初始化/关闭钩子、导出滤镜注册
│       ├── InitBridge.lua            # 后台守护：LrSocket 单向接收 + LrHttp 心跳与回传
│       ├── ShutdownBridge.lua        # 优雅退出与资源释放
│       ├── CatalogActions.lua        # 查重、静默入库、锁文件夹视图、写星级/旗标、切模块
│       ├── ExportFilter.lua          # LrExportFilterProvider：截取 LrC 渲染成片交由伴侣端处理
│       └── lib/json.lua              # 内置轻量纯 Lua JSON 解析器（MIT，如 rxi/json.lua）
├── templates/
│   └── frames/                       # 内置默认 SVG 铭牌/边框模板（经典白边、暗房深边、拍立得等）
├── docs/                             # 英文主文档、中文文档、安装解除隔离指南、架构说明
├── .github/workflows/
│   └── release.yml                   # GitHub Actions：推 Tag 自动编译 macOS (.dmg) + Windows (.msi/.exe)
├── LICENSE                           # MIT License
└── README.md / README_CN.md
```

---

## 4. 双向通信协议（IPC）与 LrC SDK 硬约束

### 4.1 双通道分离架构（避开 LrSocket 双向锁死深坑）
Lightroom 的 `LrSocket` 在双向读写和系统休眠唤醒后极易僵死，且 Lua 5.1 无原生 JSON 库，必须采用**双通道分离**：
1. **伴侣端 -> LrC 插件（指令通道）**：
   - 插件在异步任务中使用 `LrSocket.bind`（`mode = "receive"`，监听 `127.0.0.1`），接收换行分隔的 JSON（NDJSON）指令。
   - **必须实现健壮重连循环**：`onClosed` / `onError` 触发后自动释放并重新 `bind`，并保持 `LrFunctionContext` 存活直至插件关闭，防止休眠唤醒后失联或内存泄漏。
2. **LrC 插件 -> 伴侣端（回传与导出通道）**：
   - 插件使用 LrC 最稳定的内置模块 **`LrHttp.post`** 向伴侣端本地 Rust HTTP 服务发送 JSON 请求，用于：定时心跳上报（含当前 LrC 版本与目录名）、回传导入结果/错误、触发导出后处理管道。
3. **动态端口与安全握手**：
   - 伴侣端启动时生成随机 `auth_token` 与可用本地端口，写入 `~/.lighterroom/runtime.json`（含 `desktop_http_port`, `plugin_socket_port`, `auth_token`, `pid`）。
   - 所有双向请求必须校验 `auth_token`，拒绝非本机或无令牌请求。

### 4.2 Lightroom Classic Lua SDK 严格红线（禁止编造 API）
编写 `.lrplugin` 时必须 100% 遵守以下真实 SDK 规范：
1. **严禁直接读写 `.lrcat` SQLite 数据库文件**，所有目录变更必须通过官方 Lua SDK 完成。
2. LrC 运行在 **Lua 5.1** 环境；所有目录写操作、Socket 监听与 HTTP 请求都必须在 `LrTasks.startAsyncTask` 中执行。
3. 写目录必须包裹在 `catalog:withWriteAccessDo("LighterRoom: ...", function() ... end, { timeout = 15 })` 中，若发生目录写锁冲突须实现指数退避重试。
4. **静默入库与去重**：先用 `catalog:findPhotoByPath(path)` 查重（注意路径规范化）；仅对未入库照片调用 `catalog:addPhoto(path)`。
5. **锁死文件夹视图的事务时序（极关键）**：如果目标文件夹之前从未在目录中出现，**必须先完成 `catalog:addPhoto` 所在的 `withWriteAccessDo` 事务提交**，再调用 `catalog:getFolderByPath(folderPath)` 获取 `LrFolder` 对象，随后调用 `catalog:setActiveSources({ folder })`（必要时短暂重试确认文件夹节点已注册），确保彻底绕开“上一次导入”视图。
6. **直达修图模块**：按指令可选调用 `LrApplicationView.switchToModule('develop')`，并通过 `catalog:setSelectedPhotos(activePhoto, otherPhotos)` 选中目标照片。
7. **元数据同步**：在写事务中直接通过 `photo:setRawMetadata('rating', n)`、`photo:setRawMetadata('pickStatus', 1 | 0 | -1)`、`photo:setRawMetadata('label', colorName)` 写入（绝不依赖外部 XMP 传递 Pick/Reject 旗标，因为 LrC 不从 XMP 读取旗标）。
8. **导出后处理管道**：通过 `LrExportFilterProvider` 的 `postProcessRenderedPhotos(functionContext, filterContext)` 遍历 `filterContext:renditions()`，调用 `sourceRendition:waitForRender()` 拿到 LrC 渲染完成的成片路径与照片元数据后，通过 `LrHttp.post` 交给伴侣端并行生成最终多规格文件。

---

## 5. 核心功能模块详细规范

### 模块 A & B：静默入库、文件夹全量视图锁定 & 双向实时监听
- 支持三种触发：拖放文件夹至悬浮窗/托盘、在工作台添加文件夹、开启“实时监听会话（Watch Session）”。
- 文件监听过滤规则：仅响应支持的图像扩展名，忽略 `.tmp` / `.part` / `.DS_Store` / 隐藏文件，并对正在写入中的大文件做尺寸稳定检测（防读半截文件），防抖窗口 800ms~1500ms 后批量触发静默同步。
- 若照片已存在目录中且仅需刷新视图，支持跳过入库直接锁定回该文件夹全量视图。

### 模块 C：入库前极速初筛（Zero-Latency Culling）
- **支持格式**：常见图像（`JPG`, `PNG`, `WEBP`, `HEIC`）及主流无反/中画幅 RAW（`ARW`, `CR3`, `CR2`, `NEF`, `RAF`, `DNG`, `3FR`, `ORF`, `RW2`）。
- **纯 Rust 预览提取策略**：
  - 直接解析文件容器头提取最大分辨率的内嵌 JPEG 预览图（TIFF/IFD 结构的 `ARW`/`NEF`/`DNG`/`3FR`/`ORF`/`RW2`、Fuji `RAF` 偏移头、Canon ISO BMFF `CR3` 的 `PRVW`/`THMB` 块），同时读取 EXIF 方向（Orientation）自动旋正。
  - 若遇到极少数无内嵌预览的特殊文件，提供优雅降级提示，不崩溃。
- **流畅度指标**：后台多线程预读当前索引前后各 4 张图片至内存 LRU 缓存，键盘连续切换延迟目标低于 30ms；支持 100% 局部缩放检视合焦。
- **筛选状态持久化**：初筛打星/旗标先实时保存在本地轻量状态（及可选写入标准 `.xmp`），点击“送入 LrC”时打包通过 IPC 由 Lua 插件精准写入目录。

### 模块 D：社媒多规格与 EXIF 铭牌一键导出管道
- 用户在伴侣端可创建多个“管道预设（Pipeline Preset）”，在 LrC 导出对话框勾选 LighterRoom 滤镜并选择预设即可一键触发。
- 单条管道支持并行定义多路输出任务（Outputs）：
  1. **原图归档路**：保留原分辨率、EXIF 与 ICC Profile。
  2. **社媒画幅适配路**：内置常用预设（小红书 `3:4`、Instagram `4:5`、抖音/Reels `9:16`、`1:1`、长边限定如 `2048px`/`1920px`），支持两种适配策略：**自动居中裁切** 或 **智能留白/毛玻璃背景填充**。
  3. **SVG 边框与 EXIF 铭牌路**：使用 `resvg` + `tiny-skia` 渲染自定义 SVG 模板，自动提取并格式化 EXIF 字段（`Make`, `Model`, `LensModel`, `FocalLength`, `FNumber`, `ExposureTime`, `ISOSpeedRatings`），支持用户自定义放置个人署名或隐藏部分参数，并允许社区导入外部 `.svg` 模板。
  4. **防平台二压体积控制**：支持为每路输出设置体积上限（如 `<= 5MB` / `<= 10MB`），通过二分法搜索最高画质 JPEG 质量值，统一转换/保留 `sRGB` ICC Profile。
- 全部渲染完成后，弹出系统原生通知并提供一键在 Finder / Explorer 中打开输出文件夹。

### 模块 E：开箱即用安装与开源运维基建
- **插件自动挂载与更新**：启动时检测：
  - macOS：`~/Library/Application Support/Adobe/Lightroom/Modules/LighterRoom.lrplugin`
  - Windows：`%APPDATA%\Adobe\Lightroom\Modules\LighterRoom.lrplugin`
  - 自动比对内置插件与已安装插件版本号，支持“一键安装/更新插件”及清晰引导（区分：LrC 未运行 / 插件未加载 / 版本过期 / 已就绪）。
- **一键导出诊断包**：生成脱敏 ZIP（隐藏本机用户名与具体照片文件名，保留 OS 版本、LrC 版本、IPC 心跳日志、Lua 插件日志、Rust 错误栈），方便用户在 GitHub 提 Issue。
- **开源发布流水线**：编写 `.github/workflows/release.yml`（基于 `tauri-apps/tauri-action`），支持 `v*` Tag 自动构建 macOS Universal（或 Apple Silicon + Intel）`.dmg` 与 Windows `.msi`/`.exe`，并在 `README.md` / `README_CN.md` 中包含清晰的 macOS 未签名解除隔离指引（`xattr -cr`）与开源免责声明。

---

## 6. 执行流程与分里程碑交付要求

**严禁一次性盲目输出所有代码。** 请严格按照以下阶段推进，每个阶段完成并验证后再进入下一阶段：

### Step 0：架构 RFC 与协议定稿（本轮输出）
先只输出一份精炼、可直接指导编码的 RFC 文档，包含：
1. 伴侣端与 `.lrplugin` 之间所有 IPC 消息的**精确 JSON Schema**（含 `heartbeat`, `sync_folder`, `import_with_metadata`, `export_pipeline_trigger`, `ack/error`）；
2. `raw_preview` 模块针对各家 RAW 格式的具体字节解析策略与边界降级方案；
3. `ExportFilter.lua` 与伴侣端管道联动时的临时文件清理机制（防止硬盘残留临时母版）；
4. 列出不超过 3 个你在实现前发现的潜在风险或待确认细节。

### 后续开发里程碑（待我确认 Step 0 后逐个推进）
- **M1（核心闭环）**：搭建 Monorepo 与 Tauri v2 骨架 + 完整 `LighterRoom.lrplugin` + 双通道 IPC + 自动挂载检测。**验收标准**：把一个文件夹拖进悬浮窗/菜单栏，LrC 静默入库、锁定完整文件夹视图、自动切入 `Develop` 模块，且向该文件夹追加新图后再次触发不会跳进“上一次导入”。
- **M2（双向监听会话）**：实现 Sessions 面板、`notify` 防抖监听与文件稳定检测。**验收标准**：开启监听后向硬盘文件夹拷入新图，2 秒内 LrC 自动静默入库且当前视图保持在完整文件夹不跳走。
- **M3（极速初筛工作区）**：实现纯 Rust RAW 内嵌预览提取、LRU 预加载、暗房键盘流看图器与定向入库同步旗标。**验收标准**：百张高像素 RAW 文件夹毫秒级翻页无卡顿，打星与 `P/X` 旗标送入 LrC 后 100% 准确显示。
- **M4（社媒多规格与 EXIF 铭牌导出管道）**：实现 `ExportFilter.lua`、多路并行缩放/裁切/留白、`resvg` SVG 铭牌模板（附 3 套高审美默认模板）与二分法体积控制。**验收标准**：在 LrC 导出一次，自动并行生成原图 + 带锐利 EXIF 铭牌的社媒图且体积严格低于上限。
- **M5（开源发布打磨）**：补全中英双语 i18n、脱敏诊断包导出、GitHub Actions 双端自动打包工作流及中英双语 README。
