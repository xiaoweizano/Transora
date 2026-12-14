/**
 * Transora 国际化（V1.5 需求：至少中文简体与英文）。
 *
 * 设计：以中文字符串为键（zh 为默认文案，en 为映射表）。
 * 未收录的键回退中文——保证新增文案不会出现空白。
 * 注意：后端（Rust）返回的错误消息当前为中文，UI 层不翻译（已知限制，
 * 见 docs/HANDOFF.md）。
 */
import { useEffect, useState } from "react";

export type Lang = "zh" | "en";

const stored = (typeof localStorage !== "undefined"
  ? localStorage.getItem("transora.lang")
  : null) as Lang | null;

let current: Lang =
  stored ?? (typeof navigator !== "undefined" && navigator.language.startsWith("zh") ? "zh" : "en");

const listeners = new Set<() => void>();

export function getLang(): Lang {
  return current;
}

export function setLang(lang: Lang) {
  current = lang;
  try {
    localStorage.setItem("transora.lang", lang);
  } catch {
    /* 忽略存储失败 */
  }
  listeners.forEach((f) => f());
}

/** React hook：语言变化时触发重渲染。 */
export function useLang(): Lang {
  const [lang, setLocal] = useState<Lang>(current);
  useEffect(() => {
    const fn = () => setLocal(current);
    listeners.add(fn);
    return () => {
      listeners.delete(fn);
    };
  }, []);
  return lang;
}

/** 翻译（zh 原文为键；en 缺失回退原文）。 */
export function t(zh: string): string {
  if (current === "zh") return zh;
  return EN[zh] ?? zh;
}

const EN: Record<string, string> = {
  // 企业策略（V2.0）
  "企业管理策略": "Organization policy",
  "已纳管（策略强制生效）": "Managed (policy enforced)",
  "未纳管（不受企业策略限制）": "Not managed (no org restrictions)",
  "允许": "Allowed",
  "禁止": "Blocked",
  "外部设备": "External devices",
  "单文件上限": "Max file size",
  "任务文件数上限": "Max files per task",
  "允许平台": "Allowed platforms",
  "上次拉取": "Last fetched",
  "所属分组": "Groups",
  "策略来源": "Policy source",
  "组织级": "Organization",
  "分组级": "Group",
  "设备级": "Device",
  "企业策略由管理员下发并在本机强制执行；策略优先于个人设置，不提供关闭选项。":
    "Organization policy is issued by your admin and enforced locally. It overrides personal settings and cannot be disabled.",
  "控制面地址": "Control plane URL",
  "控制面地址（如 http://control.example.com:8800）": "Control plane URL (e.g. http://control.example.com:8800)",
  "设备 token": "Device token",
  "设备 token（本机保护存储，用于刷新与审计）": "Device token (stored protected locally for refresh and audit)",
  "拉取策略": "Fetch policy",
  "拉取中…": "Fetching…",
  "请填写控制面地址与设备 token": "Please fill in the control plane URL and device token",
  "企业策略已更新": "Organization policy updated",
  "拉取失败时保留上次策略（离线可用）；成功拉取后设备即纳入管理，不能自行退出。":
    "On failure the previous policy is kept (works offline). Once fetched, this device is managed and cannot opt out.",
  // 品牌与顶栏
  "Files Move Freely.": "Files Move Freely.",
  "指纹": "Fingerprint",
  // 设备区
  "设备": "Devices",
  "显示配对码": "Show pairing code",
  "扫码配对": "Scan to pair",
  "发送文件": "Send files",
  "配对码": "Pairing code",
  "配对码（120 秒内有效，3 次错误锁定）": "Pairing code (valid 120s, locked after 3 failures)",
  "（120 秒内有效，3 次错误锁定）": "(valid 120s, locked after 3 failures)",
  "对方设备 ID（从对方设备页复制）": "Peer device ID (copy from the peer's device page)",
  "对方配对码": "Peer pairing code",
  "连接配对": "Connect & pair",
  "还没有发现设备 —— 在另一台设备上打开 Transora 即可自动发现":
    "No devices yet — open Transora on another device to discover automatically",
  "已配对": "Paired",
  "未配对": "Not paired",
  "选中": "Select",
  "已选中 ✓": "Selected ✓",
  "配对": "Pair",
  "撤销": "Revoke",
  "别名": "Alias",
  "分组": "Group",
  "收藏（置顶）": "Favorite (pin to top)",
  "取消收藏": "Unfavorite",
  "设置别名": "Set alias",
  "设备别名（留空清除）": "Device alias (empty to clear)",
  "加入设备组": "Add to group",
  "加入设备组（输入已有组名或新组名）": "Add to group (existing or new group name)",
  "在线": "online",
  // 发送与进度
  "选择要发送的文件": "Select files to send",
  "选择文件发送": "Select files to send",
  "取消": "Cancel",
  "已取消（接收方保留进度，重试可续传）":
    "Cancelled (receiver keeps progress; retry resumes)",
  "请先选择目标设备": "Select a target device first",
  "请先在设备列表选择目标设备，再拖放文件":
    "Select a target device in the list before dropping files",
  "松开鼠标发送到当前选中设备": "Release to send to the selected device",
  // 历史
  "最近传输": "Recent transfers",
  "全部": "All",
  "仅发送": "Sent only",
  "仅接收": "Received only",
  "清空历史": "Clear history",
  "导出": "Export",
  "导出传输历史": "Export transfer history",
  "历史已导出": "History exported",
  "历史已清空": "History cleared",
  "暂无传输记录": "No transfers yet",
  "传输完成，完整性校验通过": "Transfer complete, integrity verified",
  "传输失败": "Transfer failed",
  "失败": "Failed",
  "已完成 ✓": "Done ✓",
  "进行中": "In progress",
  "重试": "Retry",
  "重试（自动续传接收方已收到的部分）": "Retry (auto-resumes received parts)",
  "接收任务需由发送方重试": "Receiver-side task: ask the sender to retry",
  "发送失败": "Send failed",
  "↑ 发送": "↑ Sent",
  "↓ 接收": "↓ Received",
  "局域网直连": "LAN direct",
  "P2P 直连": "P2P direct",
  "加密中继": "Encrypted relay",
  // 设备组
  "设备组": "Device groups",
  "新建组": "New group",
  "新设备组名称": "New group name",
  "（空）": "(empty)",
  "暂无设备组": "No groups yet",
  "删除": "Delete",
  // 设置
  "设置": "Settings",
  "展开": "Expand",
  "收起": "Collapse",
  "局域网发现": "LAN discovery",
  "局域网发现已开启": "LAN discovery enabled",
  "局域网发现已关闭": "LAN discovery disabled",
  "已开启 · 点击关闭": "Enabled · click to disable",
  "已关闭 · 点击开启": "Disabled · click to enable",
  "开启中 · 点击关闭": "Running · click to disable",
  "关闭窗口时驻留托盘": "Keep running in tray on close",
  "加密中继（Relay）": "Encrypted relay (Relay)",
  "保存": "Save",
  "Relay 配置已保存，重启应用后生效":
    "Relay saved. Restart the app to apply",
  "Relay 用于跨网络兜底转发（只转发加密流量）。修改后需重启生效。":
    "Relay forwards encrypted traffic as a cross-network fallback. Restart required.",
  "http://relay.example.com（留空=仅局域网）": "http://relay.example.com (empty = LAN only)",
  "浏览器临时会话（V1.1）": "Temporary browser sessions (V1.1)",
  "生成邀请链接": "Create invite link",
  "链接 60 分钟内一次性有效": "One-time link, valid for 60 minutes",
  "⚠ 未配置 Relay：浏览器无法直连本机（浏览器仅能经中继连接）。请先在上方填写 Relay 地址并重启。":
    "⚠ Relay not configured: browsers cannot connect directly (relay only). Fill in the Relay address above and restart.",
  "无活跃浏览器会话": "No active browser sessions",
  "浏览器": "Browser",
  "到期": "expires",
  "发送到浏览器会话": "Send to browser session",
  // 接收弹窗
  "收到传输请求": "Incoming transfer",
  "来自": "From",
  "共": "total",
  "个文件": "files",
  "保存到": "Save to",
  "接受": "Accept",
  "拒绝": "Decline",
  "覆盖接受": "Overwrite & accept",
  "重命名接受": "Keep both (rename)",
  "已存在文件将被覆盖": "Existing files will be overwritten",
  "保留已有文件，新文件自动重命名": "Keep existing files, rename new ones",
  "浏览器会话": "Browser session",
  "检测到上次未完成的传输": "Unfinished transfer detected",
  "接受后将自动续传": "will resume automatically after accepting",
  "⚠ 以下": "⚠ The following",
  "个文件已存在，接受将覆盖：": "files already exist and will be overwritten:",
  // 接收目录与底栏
  "接收目录：": "Receive folder: ",
  "协议 v": "Protocol v",
  "SHA-256 校验": "SHA-256 verification",
  "更改": "Change",
  "选择接收目录": "Choose receive folder",
  "无": "none",
  // 配对弹窗
  "输入对方配对码": "Enter peer pairing code",
  "6 位配对码": "6-digit pairing code",
  "设备：": "Device: ",
  "正在连接…": "Connecting…",
  "配对成功": "Paired successfully",
  "配对成功：": "Paired with ",
  "配对被拒绝：": "Pairing declined: ",
  "配对失败：": "Pairing failed: ",
  "配对被拒绝": "Pairing declined",
  "原因未知": "Unknown reason",
  "未知原因": "Unknown",
  "开发中": "In development",
  "网络集成开发中（Phase 1）": "Networking integration in progress (Phase 1)",
  "传输功能开发中（Phase 1）": "Transfer feature in progress (Phase 1)",
  "连接方式": "Connection",
  "协议与安全": "Protocol & security",
  "把文件拖到这里": "Drop files here",
  "设备间端到端直连传输，校验后才算送达":
    "End-to-end device transfers, verified before delivery",
  "局域网直连 / 互联网 P2P / 加密中继": "LAN direct / Internet P2P / Encrypted relay",
  "语言": "Language",
  "邀请链接前缀": "Invite link prefix",
  "邀请链接前缀已保存": "Invite link prefix saved",
  "Web 客户端地址（邀请链接前缀）": "Web client URL (invite link prefix)",
};