# RFC-0001：LighterRoom 架构与 IPC 协议定稿（Step 0）

- 状态：**Accepted**（2026-12-17 确认，R1–R3 均采纳建议方案；进入 M1）
- 对应 SPEC：docs/SPEC.md 第 4、5、6 节
- 范围：IPC 精确 Schema、通道生命周期与目录事务时序、`raw_preview` 字节级解析策略、导出管道临时文件清理、实现前风险

> 本 RFC 中所有 LrC SDK 调用均来自官方 Lua SDK。标注 **【实测】** 的条目是 SDK 文档没有写清行为的地方，M1/M4 必须在真机 LrC 上验证后再定稿，不能靠假设。

---

## 0. 总览

```text
┌──────────────────────── LighterRoom Desktop (Tauri v2 / Rust) ────────────────────────┐
│  ipc::http_server (axum, 127.0.0.1:随机端口)   ◄──── LrHttp.post ─────┐                 │
│  ipc::socket_client (TCP → 插件 LrSocket)      ───── NDJSON 指令 ──┐  │                 │
│  ipc::runtime  (~/.lighterroom/runtime.json, 0600)                  │  │                 │
└─────────────────────────────────────────────────────────────────────┼──┼────────────────┘
                                                                      ▼  │
┌──────────────────────── LighterRoom.lrplugin (Lua 5.1) ─────────────────────────────────┐
│  InitBridge.lua   : LrSocket.bind{mode="receive", port=0} + 重连状态机 + 心跳循环          │
│  CatalogActions.lua: 查重 → addPhoto 事务 → 提交后 getFolderByPath → setActiveSources      │
│  ExportFilter.lua : postProcessRenderedPhotos → waitForRender → LrHttp.post 触发管道      │
└──────────────────────────────────────────────────────────────────────────────────────────┘
```

两条通道各自只走一个方向：

| 通道 | 方向 | 传输 | 用途 |
|---|---|---|---|
| **指令通道 C** | Desktop → Plugin | TCP，插件端 `LrSocket` `mode="receive"`，每行一条 JSON（NDJSON，`\n` 结尾，UTF-8） | `sync_folder`、`import_with_metadata`、`ping` |
| **回传通道 R** | Plugin → Desktop | HTTP/1.1 `POST`，`LrHttp.post`，`Content-Type: application/json` | `heartbeat`、`ack`、`error`、`export_*` |

插件从不在 socket 上写数据，桌面端也从不主动向插件发 HTTP。所有"回复"都通过 R 通道异步回传，用 `reply_to` 和原指令的 `id` 关联。

---

## 1. 运行时握手：`runtime.json`

路径：macOS `~/.lighterroom/runtime.json`；Windows `%USERPROFILE%\.lighterroom\runtime.json`。插件里用 `os.getenv("HOME")` 或 `os.getenv("USERPROFILE")` 拼出这个路径（由 `MAC_ENV` / `WIN_ENV` 决定用哪个）。

```json
{
  "schema": 1,
  "desktop_version": "0.1.0",
  "pid": 41237,
  "started_at": "2026-12-17T14:03:11Z",
  "desktop_http_port": 51873,
  "auth_token": "x1F…（32 字节随机数，base64url，无填充，43 字符）",
  "plugin_socket_port": 51902
}
```

**相对 SPEC 4.1.3 的一处调整（见风险 R3）**：插件端 socket 端口由**插件自己绑定 `port = 0`、由系统分配**，再通过 `heartbeat.socket_port` 告诉桌面端。桌面端收到后把端口写回 `plugin_socket_port`，这个字段只用于诊断。这样可以避免桌面端预选的端口在插件 bind 之前被别的进程占走（TOCTOU）。

规则：
1. 桌面端每次启动都重新生成 `auth_token` 和 HTTP 端口，写文件时先写 `runtime.json.tmp` 再原子 `rename`；macOS 上权限设为 `0600`。
2. 插件在两种情况下重新读取 `runtime.json`：启动时；心跳收到"连接被拒绝"或 `401` 时（说明桌面端重启过）。
3. 桌面端退出时删除该文件。插件读到的 `pid` 已不存在时，视为桌面端离线。

### 1.1 鉴权与本机限制
- **R 通道**：请求头 `X-LighterRoom-Token: <auth_token>`，用常量时间比较。另外：
  - 只监听 `127.0.0.1`；
  - `Host` 头必须是 `127.0.0.1:<port>` 或 `localhost:<port>`（防 DNS rebinding）；
  - **带 `Origin` 头的请求一律拒绝**（`403`），防止浏览器页面跨站请求本地服务（LrHttp 不会发送 `Origin`）。
- **C 通道**：`LrSocket` 本身只接受本机连接。每条指令信封里带 `auth` 字段，插件比对当前缓存的 token；不一致就丢弃该指令，并通过 R 通道上报 `AUTH_FAILED`（上报本身带的是插件持有的 token）。

---

## 2. 消息信封（两通道共用）

```json
{
  "v": 1,
  "id": "01JFG3W7Q8M5V7H2K9R4T6Y8ZB",
  "type": "sync_folder",
  "ts": 1734444191123,
  "auth": "仅 C 通道携带",
  "reply_to": "仅 ack/error 携带",
  "payload": { }
}
```

- `id`：ULID 字符串（Lua 5.1 的数字都是 double，所以一律用字符串）。
- `v`：协议主版本。接收方遇到未知的 `v` 回 `UNSUPPORTED_VERSION`；遇到未知字段**忽略**；遇到未知 `type` 回 `UNSUPPORTED_TYPE`。
- **幂等**：插件维护最近 128 个已处理 `id` 的 LRU。桌面端如果 20 s 内没收到 ack，会用**同一个 `id`** 重发一次；插件对重复 `id` 不重新执行，只重新回传缓存的 ack。
- **单行上限**：一行 NDJSON 不超过 **64 KiB**（LrSocket 单条消息的上限 SDK 没写，【实测】）。超长的列表用 `batch` 分片发送，见 §3.2。

### 2.1 JSON Schema（Draft 2020-12）

完整 Schema 会落在 `apps/desktop/src-tauri/schemas/ipc-v1.schema.json`，Rust 端用 `serde` + `schemars` 生成并在 CI 里校验，Lua 端按同一份手写校验。下面是规范文本：

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://lighterroom.dev/schemas/ipc-v1.json",
  "title": "LighterRoom IPC v1",
  "$defs": {
    "ulid": { "type": "string", "pattern": "^[0-9A-HJKMNP-TV-Z]{26}$" },
    "absPath": {
      "type": "string", "minLength": 2, "maxLength": 4096,
      "description": "绝对路径，原样使用文件系统给出的形式（见 §3.4 路径规范化）"
    },
    "batch": {
      "type": "object", "additionalProperties": false,
      "required": ["seq", "total"],
      "properties": {
        "seq":   { "type": "integer", "minimum": 1 },
        "total": { "type": "integer", "minimum": 1 },
        "group": { "$ref": "#/$defs/ulid", "description": "同组分片共用；最后一片 seq==total 时触发视图锁定" }
      }
    },
    "module": { "enum": ["library", "develop", null] },
    "selectPolicy": { "enum": ["new", "all", "first", "none"] },
    "rating": { "type": ["integer", "null"], "minimum": 0, "maximum": 5 },
    "pick":   { "enum": [-1, 0, 1, null] },
    "label":  { "type": ["string", "null"], "maxLength": 64 },

    "envelopeBase": {
      "type": "object",
      "required": ["v", "id", "type", "ts", "payload"],
      "properties": {
        "v":  { "const": 1 },
        "id": { "$ref": "#/$defs/ulid" },
        "type": { "type": "string" },
        "ts": { "type": "integer", "description": "Unix 毫秒" },
        "auth": { "type": "string", "minLength": 43, "maxLength": 43 },
        "reply_to": { "$ref": "#/$defs/ulid" },
        "payload": { "type": "object" }
      }
    },

    "sync_folder": {
      "description": "C 通道。静默入库（去重）+ 锁定真实文件夹视图 + 可选切模块",
      "allOf": [{ "$ref": "#/$defs/envelopeBase" }],
      "properties": {
        "type": { "const": "sync_folder" },
        "payload": {
          "type": "object", "additionalProperties": false,
          "required": ["folder_path", "mode", "files"],
          "properties": {
            "folder_path": { "$ref": "#/$defs/absPath" },
            "mode": { "enum": ["import_and_lock", "lock_only", "import_only"],
                      "description": "import_only 用于监听会话：入库但不改动当前视图" },
            "files": { "type": "array", "maxItems": 500, "items": { "$ref": "#/$defs/absPath" },
                       "description": "桌面端已完成扩展名过滤与写入稳定检测；lock_only 时可为空" },
            "switch_to": { "$ref": "#/$defs/module" },
            "select": { "$ref": "#/$defs/selectPolicy" },
            "only_if_active_source_is": { "$ref": "#/$defs/absPath",
              "description": "监听会话用：仅当用户当前视图仍是该文件夹时才刷新选择，否则只入库" },
            "batch": { "$ref": "#/$defs/batch" }
          }
        }
      }
    },

    "import_with_metadata": {
      "description": "C 通道。Cull 送入 LrC：入库 + 写星级/旗标/色标 + 锁定视图",
      "allOf": [{ "$ref": "#/$defs/envelopeBase" }],
      "properties": {
        "type": { "const": "import_with_metadata" },
        "payload": {
          "type": "object", "additionalProperties": false,
          "required": ["folder_path", "items"],
          "properties": {
            "folder_path": { "$ref": "#/$defs/absPath" },
            "items": {
              "type": "array", "maxItems": 300,
              "items": {
                "type": "object", "additionalProperties": false,
                "required": ["path"],
                "properties": {
                  "path": { "$ref": "#/$defs/absPath" },
                  "rating": { "$ref": "#/$defs/rating" },
                  "pick": { "$ref": "#/$defs/pick" },
                  "label": { "$ref": "#/$defs/label" }
                }
              }
            },
            "overwrite_existing_metadata": { "type": "boolean", "default": false,
              "description": "已在目录中的照片是否覆盖其星级/旗标（默认只写新入库的照片）" },
            "lock_folder": { "type": "boolean", "default": true },
            "switch_to": { "$ref": "#/$defs/module" },
            "select": { "$ref": "#/$defs/selectPolicy" },
            "batch": { "$ref": "#/$defs/batch" }
          }
        }
      }
    },

    "ping": {
      "description": "C 通道。探活，插件回 ack，用来测指令通道的往返时延",
      "allOf": [{ "$ref": "#/$defs/envelopeBase" }],
      "properties": { "type": { "const": "ping" }, "payload": { "type": "object", "maxProperties": 0 } }
    },

    "heartbeat": {
      "description": "R 通道 POST /v1/heartbeat。每 5 s 一次",
      "allOf": [{ "$ref": "#/$defs/envelopeBase" }],
      "properties": {
        "type": { "const": "heartbeat" },
        "payload": {
          "type": "object", "additionalProperties": false,
          "required": ["plugin_version", "lrc_version", "socket_port", "socket_state", "catalog_name", "platform"],
          "properties": {
            "plugin_version": { "type": "string", "pattern": "^\\d+\\.\\d+\\.\\d+$" },
            "lrc_version": { "type": "string", "description": "LrApplication.versionString()" },
            "sdk_version": { "type": "number", "description": "LrApplication.versionTable().major" },
            "catalog_name": { "type": "string", "description": "只发 LrPathUtils.leafName(catalog:getPath())，不发完整路径（路径里有用户名）" },
            "socket_port": { "type": "integer", "minimum": 1, "maximum": 65535 },
            "socket_state": { "enum": ["listening", "connected", "rebinding"] },
            "platform": { "enum": ["mac", "win"] },
            "ui_language": { "type": "string", "description": "LrLocalization.currentLanguage()" },
            "uptime_s": { "type": "integer" },
            "last_wake_gap_s": { "type": ["integer", "null"], "description": "最近一次检测到的休眠间隔，诊断用" }
          }
        }
      }
    },
    "heartbeat_response": {
      "description": "HTTP 200 响应体",
      "type": "object", "required": ["ok"],
      "properties": {
        "ok": { "const": true },
        "desktop_version": { "type": "string" },
        "plugin_update_available": { "type": "boolean" },
        "fallback_commands": {
          "type": "array", "maxItems": 4,
          "description": "降级通道：桌面端连续 2 次连不上 socket 时，把待发指令（完整信封）放在这里由心跳捎带；插件按普通指令执行（同样做幂等）",
          "items": { "type": "object" }
        }
      }
    },

    "ack": {
      "description": "R 通道 POST /v1/ack",
      "allOf": [{ "$ref": "#/$defs/envelopeBase" }],
      "required": ["reply_to"],
      "properties": {
        "type": { "const": "ack" },
        "payload": {
          "type": "object", "required": ["status", "elapsed_ms"],
          "properties": {
            "status": { "enum": ["ok", "partial"] },
            "elapsed_ms": { "type": "integer" },
            "imported": { "type": "integer" },
            "skipped_existing": { "type": "integer" },
            "metadata_written": { "type": "integer" },
            "failed": {
              "type": "array", "maxItems": 500,
              "items": { "type": "object", "required": ["path", "code"],
                         "properties": { "path": { "type": "string" }, "code": { "$ref": "#/$defs/errorCode" } } }
            },
            "folder_locked": { "type": "boolean" },
            "module": { "$ref": "#/$defs/module" },
            "batch": { "$ref": "#/$defs/batch" }
          }
        }
      }
    },

    "errorCode": {
      "enum": [
        "AUTH_FAILED", "BAD_REQUEST", "UNSUPPORTED_VERSION", "UNSUPPORTED_TYPE",
        "CATALOG_WRITE_TIMEOUT", "FILE_NOT_FOUND", "ADD_PHOTO_FAILED",
        "FOLDER_NOT_REGISTERED", "SET_SOURCE_FAILED", "METADATA_WRITE_FAILED",
        "LABEL_NOT_IN_ACTIVE_SET", "EXPORT_RENDER_FAILED", "PIPELINE_REJECTED",
        "DESKTOP_UNREACHABLE", "INTERNAL"
      ]
    },
    "error": {
      "description": "R 通道 POST /v1/error。reply_to 可为空（例如插件自发的 socket 故障）",
      "allOf": [{ "$ref": "#/$defs/envelopeBase" }],
      "properties": {
        "type": { "const": "error" },
        "payload": {
          "type": "object", "additionalProperties": false,
          "required": ["code", "message", "retryable"],
          "properties": {
            "code": { "$ref": "#/$defs/errorCode" },
            "message": { "type": "string", "maxLength": 2000 },
            "retryable": { "type": "boolean" },
            "detail": { "type": "object", "description": "Lua 堆栈或结构化上下文；导出诊断包时脱敏" }
          }
        }
      }
    },

    "exportPhotoMeta": {
      "type": "object", "additionalProperties": false,
      "required": ["local_id", "file_name"],
      "properties": {
        "local_id": { "type": "integer", "description": "photo.localIdentifier" },
        "file_name": { "type": "string" },
        "capture_time": { "type": ["string", "null"], "description": "ISO 8601，来自 getRawMetadata('dateTimeOriginal')，LrDate 转换" },
        "make": { "type": ["string", "null"] },
        "model": { "type": ["string", "null"] },
        "lens": { "type": ["string", "null"] },
        "focal_length_mm": { "type": ["number", "null"] },
        "f_number": { "type": ["number", "null"] },
        "exposure_time_s": { "type": ["number", "null"] },
        "iso": { "type": ["integer", "null"] },
        "rating": { "$ref": "#/$defs/rating" },
        "title": { "type": ["string", "null"] }
      }
    },

    "export_begin": {
      "description": "R 通道 POST /v1/export/begin。在 postProcessRenderedPhotos 开头发送",
      "allOf": [{ "$ref": "#/$defs/envelopeBase" }],
      "properties": {
        "type": { "const": "export_begin" },
        "payload": {
          "type": "object", "additionalProperties": false,
          "required": ["export_session_id", "preset_id", "master_disposition", "count"],
          "properties": {
            "export_session_id": { "$ref": "#/$defs/ulid" },
            "preset_id": { "type": "string" },
            "count": { "type": "integer", "minimum": 1 },
            "master_disposition": { "enum": ["keep", "delete_after_success"] },
            "reimport_enabled": { "type": "boolean", "description": "exportSettings.LR_reimportExportedPhoto；为 true 时插件强制 keep" }
          }
        }
      }
    },
    "export_pipeline_trigger": {
      "description": "R 通道 POST /v1/export/trigger。每渲染完成一张发一条（流式并行）",
      "allOf": [{ "$ref": "#/$defs/envelopeBase" }],
      "properties": {
        "type": { "const": "export_pipeline_trigger" },
        "payload": {
          "type": "object", "additionalProperties": false,
          "required": ["export_session_id", "index", "master_path", "master_size", "master_mtime", "photo"],
          "properties": {
            "export_session_id": { "$ref": "#/$defs/ulid" },
            "index": { "type": "integer", "minimum": 0 },
            "master_path": { "$ref": "#/$defs/absPath" },
            "master_size": { "type": "integer", "description": "LrFileUtils.fileAttributes(path).fileSize" },
            "master_mtime": { "type": "number", "description": "fileModificationDate（Cocoa 时间戳，原样回传，桌面端只做相等比较）" },
            "photo": { "$ref": "#/$defs/exportPhotoMeta" }
          }
        }
      }
    },
    "export_trigger_response": {
      "description": "HTTP 202 响应体",
      "type": "object", "required": ["job_id"],
      "properties": { "job_id": { "$ref": "#/$defs/ulid" } }
    },
    "export_end": {
      "description": "R 通道 POST /v1/export/end。renditions 循环结束后发送；它是桌面端可以动母版的唯一前提",
      "allOf": [{ "$ref": "#/$defs/envelopeBase" }],
      "properties": {
        "type": { "const": "export_end" },
        "payload": {
          "type": "object", "additionalProperties": false,
          "required": ["export_session_id", "rendered", "failed", "cancelled"],
          "properties": {
            "export_session_id": { "$ref": "#/$defs/ulid" },
            "rendered": { "type": "integer" },
            "failed": { "type": "integer" },
            "cancelled": { "type": "boolean" }
          }
        }
      }
    }
  }
}
```

### 2.2 R 通道 HTTP 状态码约定
| 码 | 含义 | 插件行为 |
|---|---|---|
| 200 / 202 | 成功 / 已受理（导出任务） | 继续 |
| 400 | Schema 校验失败 | 记日志，不重试 |
| 401 | token 不匹配 | 重读 `runtime.json`，然后重试 1 次 |
| 409 | `export_session_id` 未知 / 已结束 | 不重试 |
| 503 | 桌面端忙（管道队列满） | 1 s、2 s、4 s 退避，最多 3 次 |
| 连接失败 | 桌面端离线 | 心跳间隔从 5 s 退到 15 s；导出时按 §4.5 降级 |

`LrHttp.post(url, body, headers, "POST", timeout)` 的超时：心跳 3 s，ack/error 5 s，导出触发 10 s。所有调用都放在 `LrTasks.startAsyncTask` 里。

---

## 3. 通道生命周期与目录事务时序（M1 的核心）

### 3.1 插件侧：LrSocket 接收与重连状态机（`InitBridge.lua`）

`Info.lua` 的关键字段：

```lua
LrSdkVersion = 13.0, LrSdkMinimumVersion = 12.0,   -- 最低版本见风险 R1
LrToolkitIdentifier = "dev.lighterroom.companion",
LrInitPlugin = "InitBridge.lua",
LrForceInitPlugin = true,                            -- LrC 启动时就初始化，不用等用户点插件菜单
LrShutdownPlugin = "ShutdownBridge.lua",
LrShutdownApp = "ShutdownBridge.lua",
LrExportFilterProvider = { title = LOC "$$$/LighterRoom/Filter=LighterRoom Pipeline",
                           file = "ExportFilter.lua", id = "lighterroom.pipeline" },
```

状态机（`_G.LighterRoom.state`）：

```text
      ┌────────────┐ bind(port=0) ok    ┌───────────┐ onConnected   ┌───────────┐
 ───► │ REBINDING  │ ─────────────────► │ LISTENING │ ────────────► │ CONNECTED │
      └────────────┘  onConnecting 拿到  └───────────┘               └───────────┘
            ▲          真实端口 → 立刻     │  onError("timeout")           │ onClosed
            │          发一次 heartbeat    │  → socket:reconnect()         │ → socket:reconnect()
            │                              ▼  （空闲超时属正常情况）        ▼
            └────── 其它 onError / 检测到休眠 / 连续 3 次 reconnect 失败 ───┘
                     → socket:close()；退避 0.5/1/2/4/8 s（上限 8 s）后用新的 bind 重来
```

实现要点：
1. 整个桥接运行在**一个** `LrTasks.startAsyncTask(function() LrFunctionContext.callWithContext("LighterRoomBridge", function(ctx) ... end) end)` 里。`LrSocket.bind{ functionContext = ctx, plugin = _PLUGIN, port = 0, mode = "receive", onConnecting, onConnected, onMessage, onClosed, onError }`。函数体最后是一个 `while not _G.LighterRoom.shutdown do LrTasks.sleep(1) … end` 主循环，用来让 `ctx` 一直存活。插件关闭时循环退出、`ctx` 结束，socket 随之释放，没有泄漏。
2. **休眠检测**：主循环每次记录 `LrDate.currentTime()`。如果两次 tick 之间相隔超过 30 s（正常是 1 s），说明系统睡过了。这时**不信任现有 socket**，直接 `close()` 后重新 bind（会拿到新端口，下一次心跳会把新端口告诉桌面端）。这就是 SPEC 要求的"休眠唤醒后不失联"。
3. `onMessage(socket, line)` 里**只做三件事**：`pcall(json.decode)`、校验 `auth` 和 `v`、把指令塞进 Lua 队列。真正的目录操作由主循环取出队列，再各自 `LrTasks.startAsyncTask` 执行，**同一时间只跑一个目录任务**（串行锁），防止两个 `withWriteAccessDo` 互相阻塞。
4. 心跳也在主循环里：每 5 个 tick 用 `LrTasks.startAsyncTask` 发一次 `LrHttp.post`，避免网络阻塞拖慢主循环。
5. `ShutdownBridge.lua`：把 `_G.LighterRoom.shutdown` 设为 `true`，然后同步发一条 `socket_state="rebinding"` 的告别心跳（超时 1 s，尽力而为）。

### 3.2 桌面端侧：socket 客户端
- 用 `tokio::net::TcpStream` 连接 `127.0.0.1:<socket_port>`，长连接，`set_nodelay(true)`。
- 每条指令写完一整行就 flush。写失败（`BrokenPipe` 或 `ConnectionReset`）时，把指令放回待发队列，等下一次心跳带来端口后重连。连续 2 次连接失败，就切换到 `heartbeat_response.fallback_commands` 捎带发送（最差延迟大约 5 s，但保证指令能送到）。
- 分片：`files` 超过 500 或 `items` 超过 300 时拆分，同一个 `batch.group` 内 `seq` 从 1 递增。插件对 `seq < total` 的分片**只入库不锁视图**，等收到 `seq == total` 的最后一片时再执行 §3.3 的阶段 C 和 D。
- 每条指令起一个 20 s 的 ack 定时器，超时后用原 `id` 重发一次，再超时就向 UI 报 `DESKTOP_UNREACHABLE`（插件无响应）。

### 3.3 `sync_folder` / `import_with_metadata` 的目录事务时序（**极关键**）

```text
阶段 A  只读查重（不进写事务）
        for path in files: photo = catalog:findPhotoByPath(path)
        → existing[] / toAdd[]
        （如果 LrFileUtils.exists(path) 为 false，记 FILE_NOT_FOUND）

阶段 B  写事务：入库（按每 100 张一个事务分块，单个事务不长时间卡住 UI）
        status = catalog:withWriteAccessDo("LighterRoom: Import", function()
            for p in chunk: local ok, ph = pcall(catalog.addPhoto, catalog, p); …
        end, { timeout = 15, callback = function() blocked = true end })
        blocked → 退避 0.5 / 1 / 2 / 4 s 重试，4 次后报 CATALOG_WRITE_TIMEOUT(retryable=true)
        ──── withWriteAccessDo 返回 = 事务已提交 ────

阶段 B2 写事务：元数据（仅 import_with_metadata；新开一个事务，不和 B 合并）
        对新入库的照片（以及 overwrite_existing_metadata=true 时已存在的照片）：
          photo:setRawMetadata('rating', r > 0 and r or nil)
          photo:setRawMetadata('pickStatus', pick)        -- 1 / 0 / -1
          photo:setRawMetadata('label', label)            -- 见风险 R2
        超时与重试策略同阶段 B

阶段 C  锁定文件夹视图（只在 mode ≠ import_only 且是最后一个分片时执行；必须在 B/B2 全部提交之后，不能放进任何写事务）
        for i = 1, 10 do
            folder = catalog:getFolderByPath(folder_path)
            if folder then break end
            LrTasks.sleep(0.2)                           -- 等新文件夹节点注册
        end
        folder == nil → FOLDER_NOT_REGISTERED
        catalog:setActiveSources({ folder })
        LrTasks.sleep(0.15)；再用 catalog:getActiveSources() 确认 [1] 是这个 folder，不是就重试 1 次 → SET_SOURCE_FAILED

阶段 D  选中 + 切模块（必须在 C 之后，因为只能选中当前视图里可见的照片）
        按 select 策略取照片（"new" = 本次入库的；"all" = folder:getPhotos(false)）
        catalog:setSelectedPhotos(active, others)
        if switch_to then LrApplicationView.switchToModule(switch_to) end

阶段 E  通过 R 通道回 ack（status = failed 为空 ? "ok" : "partial"）
```

监听会话（M2）使用 `mode = "import_only"`，再加上 `only_if_active_source_is`：只有当用户当前的 active source 仍然是该文件夹时，才执行阶段 D 里的"刷新选择"，并且**不切模块、不改视图**。这样用户在修图时不会被打断。

### 3.4 路径规范化（两端约定）
- 桌面端发出去的是**绝对路径、不解析符号链接、不改大小写、不改 Unicode 正规化形式**，保持文件系统枚举出来的原样（macOS APFS 会保留创建时的 NFC/NFD 形式，所以不能自作主张 NFC 化）。Windows 一律用 `\`，去掉末尾分隔符，不加 `\\?\` 前缀。
- 插件查重时先 `findPhotoByPath(path)`，查不到再用 `findPhotoByPath(path, false)`（不区分大小写）补查一次，两个平台默认都是大小写不敏感的卷。
- 桌面端拖放进来的路径，如果在 `/Volumes/…` 下就保留原样；`/private/var` 这类系统软链接路径不做 canonicalize。

---

## 4. 导出管道：`ExportFilter.lua` 与临时文件清理

### 4.1 职责边界
- LrC 负责渲染**母版**（建议导出预设用全尺寸 JPEG 100% sRGB，或 16-bit TIFF），母版写到 LrC 导出对话框里选的目标目录。
- 桌面端负责从母版并行生成多路成片。**所有中间产物都在内存里完成**（缩放、毛玻璃、SVG 铭牌合成、二分法压缩），磁盘上只会出现两类文件：最终成片，以及写入过程中的 `.partial` 文件。

### 4.2 插件侧流程

```lua
function ExportFilter.postProcessRenderedPhotos(functionContext, filterContext)
  local s = filterContext.propertyTable           -- 对话框里选的 preset_id / disposition
  local disp = s.lr_master_disposition
  if filterContext.exportSettings.LR_reimportExportedPhoto then disp = "keep" end  -- 要回导入目录的母版绝不删
  post("/v1/export/begin", {...})
  for sourceRendition, renditionToSatisfy in filterContext:renditions() do
    local ok, pathOrMsg = sourceRendition:waitForRender()
    if ok then
      local attr = LrFileUtils.fileAttributes(pathOrMsg)
      post("/v1/export/trigger", { master_path = pathOrMsg, master_size = attr.fileSize,
                                   master_mtime = attr.fileModificationDate, photo = meta(sourceRendition.photo) })
    else
      renditionToSatisfy:renditionIsDone(false, pathOrMsg)
    end
  end
  post("/v1/export/end", {...})   -- 不管成功、失败还是取消都要发
end
```

- 插件**不会等**桌面端处理完。每条 `trigger` 收到 202 就继续下一张，LrC 的导出进度条只反映 LrC 自己的渲染。
- 照片元数据从 `photo:getRawMetadata` / `getFormattedMetadata` 取，**不依赖母版里的 EXIF**，因为用户的导出预设可能勾了"移除元数据"。
- 对话框（`sectionForFilterInDialog`）打开时，用 `LrHttp.get /v1/presets` 拉取桌面端的管道预设列表；拉不到就显示"伴侣端未运行"，并把滤镜置为直通模式。
- 母版路径与 `renditionToSatisfy` 目标路径的关系属于 **【实测】** 项。M4 先验证 `waitForRender()` 返回的是不是最终落盘路径；如果是 LrC 的中间临时路径，就改成以 `renditionToSatisfy.destinationPath` 为准。

### 4.3 桌面端任务日志（journal）

每个导出会话在 `~/.lighterroom/jobs/<export_session_id>.json` 有一份日志，每次状态变化都原子写入：

```json
{ "session": "01JF…", "preset_id": "xhs-ig", "disposition": "delete_after_success",
  "state": "open | ended | done", "ended_at": null,
  "items": [ { "index": 0, "master_path": "…", "master_size": 48211002, "master_mtime": 756123456.0,
               "outputs": [ { "id": "ig45", "final": "…/IMG_0001_ig45.jpg", "state": "pending|writing|done|failed" } ],
               "master_state": "kept | delete_pending | deleted | kept_due_to_failure" } ] }
```

### 4.4 清理规则（防止硬盘残留母版和半截文件）
1. **原子写**：每路输出先写到同目录下的 `.<stem>_<out>.jpg.partial`，`fsync` 后再 `rename` 成最终文件名。任何时候崩溃，最多只会留下以 `.partial` 结尾的隐藏文件。
2. **删母版要同时满足四个条件**：
   a. `disposition == delete_after_success`；
   b. 已经收到 `export_end`（这时 LrC 不会再访问这个文件，包括"导出后在 Finder 中显示"这类后续动作）；
   c. 这一项的所有输出都是 `done`；
   d. 母版当前的 `size` 和 `mtime` 与 trigger 时上报的完全一致（防止误删用户在此期间替换的同名文件）。
   任何一项不满足，就标为 `kept_due_to_failure`，在 UI 里提示并提供"手动清理"按钮。删除走 `trash` crate 移入废纸篓或回收站，**不做永久删除**，给用户留后悔余地。
3. **会话超时**：一个会话超过 10 分钟没有收到任何消息、也没收到 `export_end`（多半是 LrC 崩溃或被取消），就视为 `ended`，**但母版一律保留**，只清理 `.partial` 文件。
4. **启动清扫**：桌面端启动时遍历 `jobs/`：
   - `writing` 状态的输出：删除对应的 `.partial`，把这一项重新排队（母版还在才重排，不在就标 `failed`）；
   - `delete_pending` 状态的母版：重新检查条件 2 后执行删除；
   - `done` 且超过 7 天的日志：删掉日志文件本身。
5. **桌面端离线时导出**：插件的 trigger 连不上桌面端，就把该会话降级为直通——母版当作普通导出结果保留，通过 `LrDialogs.message` 告诉用户"伴侣端未运行，已仅导出母版"。**插件永远不删除任何文件。**

---

## 5. `raw_preview`：各格式字节级解析策略

### 5.1 通用框架
- 用 `memmap2` 映射文件，**零拷贝**切出 JPEG 区段。所有 offset 和 length 都做 `checked_add` 加越界检查；IFD 链用已访问 offset 集合防环，最多 64 个 IFD、每个 IFD 最多 4096 个条目；单次解析超时 200 ms。
- **候选收集，然后取最优**：每种格式产出若干 `(offset, len, w?, h?, source)` 候选。逐个校验：开头必须是 `FF D8`；扫描 SOF 标记，**只接受 SOF0/SOF1/SOF2**（排除 SOF3 无损 JPEG，那是 CR2/DNG 的 RAW 数据本身）；从 SOF 读出真实宽高。按像素数取最大的那个。
- 方向：一律使用 **RAW 容器自己的** Orientation（IFD0 的 `0x0112`，CR3 用 CMT1 里的）。内嵌 JPEG 自带的 EXIF 方向不可靠（NEF/ARW 的内嵌 JPEG 常常没有这个字段）。
- 解码：`zune-jpeg`（纯 Rust，带 SIMD）。翻页看图时按窗口尺寸解码，配合 DCT 1/2、1/4 缩放快速出图；按 `Z` 进入 100% 时才做全尺寸解码。
- 用 `cargo-fuzz` 对每个解析器做模糊测试，夹具文件放在 `raw_preview/fixtures/`（只放各机型样张的文件头截断版，不放整张 RAW）。

### 5.2 各格式

| 格式 | 识别 | 预览位置与解析 | 典型预览尺寸 |
|---|---|---|---|
| **TIFF 族通用** | `II*\0` / `MM\0*` | 遍历 IFD0→IFD1 链、`SubIFDs (0x014A)`、`ExifIFD (0x8769)`；候选来自 `JPEGInterchangeFormat/Length (0x0201/0x0202)`，以及 `Compression(0x0103)∈{6,7}` 的 `StripOffsets/StripByteCounts (0x0111/0x0117)` 或 `TileOffsets (0x0144)` | — |
| **ARW** | TIFF LE | IFD0 的 `0x0201/0x0202`；部分新机型在 SubIFD 里还有更大的预览，统一走候选取最大 | 多为 1616×1080 |
| **NEF** | TIFF | SubIFD[0] 的 `0x0201/0x0202`，是全尺寸 JPEG（大多数现代机身）；MakerNote 里的 PreviewIFD 只当兜底 | 全尺寸或 ≥1620 |
| **CR2** | TIFF + 偏移 8 处 `CR\x02\0` | IFD0 的 `StripOffsets` 指向全尺寸 JPEG（Compression=6）；IFD3 是 SOF3 的 RAW 数据，会被 SOF 过滤排除 | 全尺寸 |
| **DNG** | TIFF + `DNGVersion (0xC612)` | SubIFD 中 `NewSubfileType(0x00FE)==1` 的预览 IFD；Compression=7 必须过 SOF 检查。DNG 1.7 的 **JPEG XL 预览（Compression=52546）解不了，跳过，回退到下一个候选** | 因相机而异，手机 DNG 常常只有小预览 |
| **ORF** | 魔数 `IIRO` / `IIRS` / `MMOR`（0x4F52/0x5352） | ExifIFD → MakerNote（头部是 `OLYMPUS\0II`，**offset 相对 MakerNote 起点**）→ CameraSettings 子 IFD（`0x2020`）里的 `PreviewImageStart/Length (0x0101/0x0102)` | 多为 3200×2400 |
| **RW2** | 魔数 `IIU\0`（0x0055） | IFD0 的 `JpgFromRaw (0x002E)` 是一整块带自身 EXIF 的 JPEG | 多为 1920×1440 |
| **3FR** | TIFF | 走 TIFF 族通用候选；Hasselblad 内嵌预览普遍偏小 | 常常 < 1600 宽，会触发 §5.3 的"低清"降级 |
| **RAF** | 前 16 字节为 `FUJIFILMCCD-RAW ` | 文件头偏移 `0x54` 是 BE u32 JPEG offset，`0x58` 是 BE u32 JPEG length；方向取内嵌 JPEG 的 EXIF（RAF 外层没有 TIFF IFD0） | 多为 1920 宽级别，较新机型更大 |
| **CR3** | ISO BMFF，`ftyp` 品牌为 `crx ` | ① `moov/trak[0]`：`stsd` 里是 `CRAW` 样本，用 `co64` 取 offset、`stsz` 取 size，得到**全尺寸 JPEG**（首选）；② 顶层 `uuid eaf42b5e-1c98-4b88-b9fb-b7dc406e4d16` 里的 `PRVW`（1620×1080）；③ `moov/uuid 85c0b687-820f-11e0-8111-f4ce462b6a48` 里的 `THMB`（160×120，只用于胶片带缩略图）。EXIF 和方向从同一个 uuid 下的 `CMT1`（IFD0）、`CMT2`（ExifIFD）读取 | 全尺寸 / 1620×1080 |
| **JPG/PNG/WEBP** | 魔数 | 直接解码；JPEG 方向取自身 EXIF | — |
| **HEIC** | `ftyp` 品牌为 `heic` / `heix` / `mif1` | 纯 Rust 没有可用的 HEVC 解码器。macOS 用系统 ImageIO（`CGImageSource`，零依赖）；Windows 用 WIC，需要系统装了 HEVC 扩展，没装就降级 | — |

### 5.3 边界降级梯度（**不允许崩溃，也不允许卡住翻页**）
1. 最优候选长边 ≥ 1600 px：正常显示，允许 100% 放大。
2. 最优候选长边 < 1600 px：正常显示，挂"低清预览"角标，**禁用 100% 放大**，并提示"100% 验焦请在 LrC 中进行"。
3. 没有可解码候选（DNG 只有 JXL 预览、文件损坏、HEIC 在 Windows 上缺解码器）：显示占位卡片（文件名、EXIF 摘要、原因码），**照常可以打星、标旗、送入 LrC**。
4. 解析超时（例如慢速网络盘）：先显示 THMB 或占位，后台继续，不阻塞翻页。

原因码（前端 i18n 键）：`preview.low_res`、`preview.none_embedded`、`preview.unsupported_codec`、`preview.corrupt`、`preview.timeout`。

### 5.4 LRU 与预读
- 缓存单位是"已解码、适配屏幕尺寸的 RGBA 位图"。容量按位图的字节数计（默认上限 1.5 GB，也不超过物理内存的 25%），不按张数计。
- 以当前索引为中心，预读前后各 4 张，**按方向不对称加权**：往前翻时，前方 4 张优先、后方只保留 2 张。工作线程用 `rayon` 池，线程数为 `min(4, 核数 - 1)`。
- 前端用 Tauri 自定义协议 `lr-preview://<hash>` 取图（不走 base64 IPC）。30 ms 的目标指的是缓存命中时，从按键到画面出现的时间。

---

## 6. 实现前发现的风险与待确认细节（3 项）

### R1. 文件夹锁定时序与最低 LrC 版本【M1 第一天实测】
`getFolderByPath` 在新文件夹的入库事务提交后，多久能返回非 nil？`setActiveSources({folder})` 是否在所有目标版本上都能稳定压过"上一次导入"？SDK 文档没有给出保证。§3.3 已经设计了"轮询 10×200 ms 加上 `getActiveSources()` 回读确认"，但**最低支持版本**取决于实测结果。
**决议**：最低支持 **LrC 12（2023）及以上**（`LrSdkMinimumVersion = 12.0`），M1 在 LrC 15.2.1 上实测。

### R2. 色标写入依赖 LrC 当前的"色标集"名称
`setRawMetadata('label', …)` 写入的是**文字**，LrC 只有在文字和当前色标集的名称一致时才显示颜色。中文版 LrC 默认色标集的名称是本地化的，SDK 又**读不到**当前色标集的定义。所以英文 "Red" 写进中文 LrC 后，可能只是一段文字，不显示颜色。
**建议**：M3 只保证星级和 Pick/Reject（这两项与语言无关）100% 准确；色标作为可选项，在设置里让用户填写自己色标集的 5 个名称（默认按 LrC 界面语言预填）。**决议**：已采纳。

### R3. 指令通道端口改由插件绑定，偏离 SPEC 4.1.3
SPEC 写的是"伴侣端生成 `plugin_socket_port`"。但真正 bind 端口的是插件，桌面端预选端口存在被抢占的竞态；而且休眠重建 socket 后端口最好能变。本 RFC 改为插件 `bind(port=0)`、通过心跳上报，`runtime.json` 里的这个字段只做诊断记录，同时新增 `fallback_commands` 心跳捎带作为兜底。另外，LrSocket 单行消息的上限 SDK 没有说明，暂定 64 KiB 加分片，M1 用 500 条路径的指令实测。
**决议**：已采纳，SPEC 4.1.3 以本 RFC 为准。

---

## 7. M1 交付清单预告（确认本 RFC 后开始）
- `apps/desktop`：Tauri v2 骨架、托盘与拖放窗口、`ipc/`（axum、socket 客户端、runtime.json）、`plugin_manager/`（Modules 目录检测、版本比对、一键安装）。
- `plugin/LighterRoom.lrplugin`：`Info.lua`、`InitBridge.lua`（§3.1 状态机）、`ShutdownBridge.lua`、`CatalogActions.lua`（§3.3 的 A–E 阶段）、`lib/json.lua`（rxi/json.lua，MIT，保留版权头）。
- `schemas/ipc-v1.schema.json`，以及 Rust 侧的 Schema 一致性测试。
- 验收脚本：拖入文件夹 → 静默入库 → 锁定视图 → 进入 Develop；追加新图后再次触发，确认不会跳到"上一次导入"。
