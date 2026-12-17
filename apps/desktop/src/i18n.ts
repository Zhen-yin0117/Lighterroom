// en-US / zh-CN strings. Follows the system language by default (SPEC §2.2).
// The full language switch lands in M5; every UI string already goes through t().

const en = {
  "nav.sessions": "Sessions",
  "nav.cull": "Cull",
  "nav.export": "Export Pipelines",
  "nav.settings": "Settings & Diagnostics",
  "nav.soon": "soon",

  "link.online": "Lightroom Classic connected",
  "link.offline": "Lightroom Classic not connected",

  "sessions.title": "Sessions",
  "sessions.subtitle": "Drop a folder: silent import, lock the full folder view, open Develop.",
  "drop.hint": "Drop a photo folder here",
  "drop.sub": "or drop any photo — its folder is used",
  "drop.active": "Release to send to Lightroom Classic",
  "drop.offlineNote": "Lightroom Classic is not connected. Commands wait and are sent as soon as it is.",
  "drop.compact": "Drop folder",

  "jobs.empty": "No folders synced yet.",
  "jobs.sending": "Sending…",
  "jobs.done": "{imported} imported · {skipped} already in catalog",
  "jobs.locked": "folder view locked",
  "jobs.failedFiles": "{n} file(s) failed",
  "jobs.timeout": "No answer from the plug-in",
  "jobs.error": "Error: {code}",
  "jobs.files": "{n} images",

  "err.no_supported_images": "No supported images in this folder.",
  "err.not_found": "That path no longer exists.",
  "err.non_utf8_path": "This path cannot be handled.",
  "err.io": "The folder could not be read.",

  "settings.title": "Settings & Diagnostics",
  "settings.plugin": "Lightroom Classic plug-in",
  "settings.install": "Install plug-in",
  "settings.update": "Update plug-in",
  "settings.reinstall": "Reinstall",
  "settings.reveal": "Show Modules folder",
  "settings.ping": "Test connection",
  "settings.pingOk": "Round trip {ms} ms",
  "settings.pingFail": "No answer ({reason})",
  "settings.installed": "Installed. Restart Lightroom Classic to load it.",
  "settings.bundled": "Bundled version",
  "settings.installedVersion": "Installed version",
  "settings.lrc": "Lightroom Classic",
  "settings.catalog": "Catalog",
  "settings.socket": "Command socket",
  "settings.http": "Companion HTTP port",
  "settings.heartbeat": "Last heartbeat",
  "settings.secondsAgo": "{s} s ago",

  "state.not_installed": "Not installed",
  "state.not_installed.help": "Install the plug-in, then restart Lightroom Classic.",
  "state.outdated": "Update available ({installed} → {bundled})",
  "state.outdated.help": "Update, then restart Lightroom Classic.",
  "state.lrc_not_running": "Lightroom Classic is not running",
  "state.lrc_not_running.help": "Start Lightroom Classic. The plug-in connects by itself.",
  "state.not_loaded": "Plug-in not loaded",
  "state.not_loaded.help": "Restart Lightroom Classic, or enable LighterRoom in File › Plug-in Manager.",
  "state.ready": "Ready",
  "state.ready.help": "Everything is connected.",
} as const;

type Key = keyof typeof en;

const zh: Record<Key, string> = {
  "nav.sessions": "监听与导入",
  "nav.cull": "极速初筛",
  "nav.export": "导出管道",
  "nav.settings": "设置与诊断",
  "nav.soon": "即将推出",

  "link.online": "已连接 Lightroom Classic",
  "link.offline": "未连接 Lightroom Classic",

  "sessions.title": "监听与导入",
  "sessions.subtitle": "拖入文件夹：静默入库、锁定完整文件夹视图、直达修改照片模块。",
  "drop.hint": "把照片文件夹拖到这里",
  "drop.sub": "也可以拖入单张照片，会使用它所在的文件夹",
  "drop.active": "松开即发送到 Lightroom Classic",
  "drop.offlineNote": "Lightroom Classic 尚未连接。指令会排队，连接后立即发送。",
  "drop.compact": "拖入文件夹",

  "jobs.empty": "还没有同步过文件夹。",
  "jobs.sending": "发送中…",
  "jobs.done": "新入库 {imported} 张 · 已在目录中 {skipped} 张",
  "jobs.locked": "已锁定文件夹视图",
  "jobs.failedFiles": "{n} 个文件失败",
  "jobs.timeout": "插件没有响应",
  "jobs.error": "出错：{code}",
  "jobs.files": "{n} 张图片",

  "err.no_supported_images": "这个文件夹里没有支持的图片。",
  "err.not_found": "这个路径已经不存在。",
  "err.non_utf8_path": "无法处理这个路径。",
  "err.io": "无法读取这个文件夹。",

  "settings.title": "设置与诊断",
  "settings.plugin": "Lightroom Classic 插件",
  "settings.install": "安装插件",
  "settings.update": "更新插件",
  "settings.reinstall": "重新安装",
  "settings.reveal": "打开 Modules 文件夹",
  "settings.ping": "测试连接",
  "settings.pingOk": "往返 {ms} ms",
  "settings.pingFail": "没有响应（{reason}）",
  "settings.installed": "已安装。重启 Lightroom Classic 后生效。",
  "settings.bundled": "内置版本",
  "settings.installedVersion": "已安装版本",
  "settings.lrc": "Lightroom Classic",
  "settings.catalog": "目录",
  "settings.socket": "指令通道",
  "settings.http": "伴侣端 HTTP 端口",
  "settings.heartbeat": "上次心跳",
  "settings.secondsAgo": "{s} 秒前",

  "state.not_installed": "未安装",
  "state.not_installed.help": "安装插件后重启 Lightroom Classic。",
  "state.outdated": "有新版本（{installed} → {bundled}）",
  "state.outdated.help": "更新后重启 Lightroom Classic。",
  "state.lrc_not_running": "Lightroom Classic 未运行",
  "state.lrc_not_running.help": "启动 Lightroom Classic，插件会自动连接。",
  "state.not_loaded": "插件未加载",
  "state.not_loaded.help": "重启 Lightroom Classic，或在“文件 › 增效工具管理器”中启用 LighterRoom。",
  "state.ready": "已就绪",
  "state.ready.help": "一切已连接。",
};

const lang: "zh" | "en" = navigator.language.toLowerCase().startsWith("zh") ? "zh" : "en";

export function t(key: Key, vars: Record<string, string | number> = {}): string {
  const template: string = lang === "zh" ? zh[key] : en[key];
  return template.replace(/\{(\w+)\}/g, (_, k) => String(vars[k] ?? `{${k}}`));
}

export type { Key as I18nKey };
