import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { getLang, setLang, t, useLang, type Lang } from "./i18n";
import { useEffect, useRef, useState } from "react";

interface IdentityInfo {
  device_id: string;
  display_name: string;
  fingerprint: string;
  protocol_version: number;
}

interface Device {
  device_id: string;
  display_name: string;
  platform: string | null;
  trusted: boolean;
  last_seen_at: string | null;
  alias: string | null;
  favorite: boolean;
}

interface IncomingRequest {
  request_id: number;
  remote_device_id: string;
  task_id: string;
  files: { name: string; size: number }[];
  total_bytes: number;
  resumed_bytes: number;
  conflicts: string[];
}

interface ProgressEvent {
  task_id: string;
  file_index: number;
  file_name: string;
  total_files: number;
  total_bytes: number;
  done_bytes: number;
  resumed: number;
}

interface TransferDone {
  task_id: string;
  direction: "send" | "recv";
  ok: boolean;
  error?: string;
}

interface HistoryItem {
  task_id: string;
  direction: string;
  remote: string;
  file_count: number;
  total_bytes: number;
  verified: number | null;
  status: string;
  error_kind: string | null;
  connection_type: string | null;
  started_at: string | null;
}

const CONN_LABEL: Record<string, string> = {
  lan_direct: "局域网直连",
  p2p_direct: "P2P 直连",
  relay: "加密中继",
};

function fmtBytes(n: number): string {
  if (n >= 1024 * 1024 * 1024) return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${n} B`;
}

export default function App() {
  useLang(); // 语言变化触发重渲染
  const [identity, setIdentity] = useState<IdentityInfo | null>(null);
  const [receiveDir, setReceiveDir] = useState("");
  const [devices, setDevices] = useState<Device[]>([]);
  const [pairingCode, setPairingCode] = useState<string>("");
  const [pairInputId, setPairInputId] = useState("");
  const [pairInputCode, setPairInputCode] = useState("");
  const [pairMessage, setPairMessage] = useState("");
  const [selectedTarget, setSelectedTarget] = useState<string>("");
  const [incoming, setIncoming] = useState<IncomingRequest | null>(null);
  const [progress, setProgress] = useState<ProgressEvent | null>(null);
  const [history, setHistory] = useState<HistoryItem[]>([]);
  const [toast, setToast] = useState<{ ok: boolean; text: string } | null>(null);
  const [relayUrl, setRelayUrl] = useState<string>("");
  const [discoveryOn, setDiscoveryOn] = useState<boolean>(true);
  const [showSettings, setShowSettings] = useState<boolean>(false);
  const [closeToTray, setCloseToTray] = useState<boolean>(true);
  const [dragging, setDragging] = useState<boolean>(false);
  const [browserInvite, setBrowserInvite] = useState<string>("");
  const [inviteBase, setInviteBase] = useState<string>("");
  const [historyFilter, setHistoryFilter] = useState<"all" | "send" | "recv">("all");
  const [groups, setGroups] = useState<
    { group_id: string; name: string; device_ids: string[] }[]
  >([]);
  const [browserSessions, setBrowserSessions] = useState<
    { session_id: string; browser: string; expires_at: number }[]
  >([]);
  // 企业管理策略（V2.0）：只读展示 + 手动拉取
  const [policyInfo, setPolicyInfo] = useState<{
    managed: boolean;
    last_refresh: number | null;
    scope: string | null;
    groups: { id: string; name: string }[];
    policy: Record<string, unknown>;
  } | null>(null);
  const [policyBase, setPolicyBase] = useState<string>("");
  const [policyToken, setPolicyToken] = useState<string>("");
  const [policyBusy, setPolicyBusy] = useState<boolean>(false);
  const unlisteners = useRef<UnlistenFn[]>([]);
  const selectedTargetRef = useRef<string>("");
  useEffect(() => {
    selectedTargetRef.current = selectedTarget;
  }, [selectedTarget]);

  const refreshDevices = () =>
    invoke<Device[]>("list_devices").then(setDevices).catch(() => {});
  const refreshHistory = () =>
    invoke<HistoryItem[]>("list_transfers", { limit: 20 }).then(setHistory).catch(() => {});
  const refreshGroups = () =>
    invoke<{ group_id: string; name: string; device_ids: string[] }[]>("list_groups")
      .then(setGroups)
      .catch(() => {});

  const refreshBrowserSessions = () =>
    invoke<{ session_id: string; browser: string; expires_at: number }[]>(
      "list_browser_sessions"
    )
      .then(setBrowserSessions)
      .catch(() => {});

  type PolicyInfo = { managed: boolean; last_refresh: number | null; scope: string | null; groups: { id: string; name: string }[]; policy: Record<string, unknown> };
  const refreshPolicy = () => invoke<PolicyInfo>("get_policy").then(setPolicyInfo).catch(() => {});

  /** 从控制面拉取企业策略（token 由后端以 DPAPI/0600 保护存储，供离线刷新与审计上报）。 */
  const pullPolicy = async () => {
    if (!policyBase.trim() || !policyToken.trim()) {
      setToast({ ok: false, text: t("请填写控制面地址与设备 token") });
      return;
    }
    setPolicyBusy(true);
    try {
      await invoke("refresh_policy", {
        baseUrl: policyBase.trim(),
        deviceToken: policyToken.trim(),
      });
      await invoke("fetch_device_groups").catch(() => {}); // 分组同步失败不影响策略
      setPolicyToken(""); // 输入框清空，不回显
      await refreshPolicy();
      setToast({ ok: true, text: t("企业策略已更新") });
    } catch (e) {
      setToast({ ok: false, text: String(e) });
    } finally {
      setPolicyBusy(false);
    }
  };

  useEffect(() => {
    invoke<IdentityInfo>("get_identity").then(setIdentity).catch(() => {});
    invoke<string>("get_receive_dir").then(setReceiveDir).catch(() => {});
    invoke<{ relay_url: string; discovery_enabled: boolean; close_to_tray: boolean }>(
      "get_settings"
    )
      .then((cfg) => {
        setRelayUrl(cfg.relay_url ?? "");
        setDiscoveryOn(cfg.discovery_enabled);
        setCloseToTray(cfg.close_to_tray);
      })
      .catch(() => {});
    refreshDevices();
    refreshHistory();
    refreshGroups();
    refreshBrowserSessions();
    refreshPolicy();

    // 拖放发送：拖入文件到窗口 → 直接向当前选中设备发送
    const dragUnlisten = getCurrentWebviewWindow().onDragDropEvent((event) => {
      if (event.payload.type === "over") {
        setDragging(true);
      } else if (event.payload.type === "drop") {
        setDragging(false);
        const paths = event.payload.paths;
        if (paths.length === 0) return;
        if (!selectedTargetRef.current) {
          setToast({ ok: false, text: t("请先在设备列表选择目标设备，再拖放文件") });
          setTimeout(() => setToast(null), 6000);
          return;
        }
        invoke("send_files", { deviceId: selectedTargetRef.current, paths }).catch((e) => {
          setToast({ ok: false, text: `发送失败：${String(e)}` });
          setTimeout(() => setToast(null), 6000);
        });
      } else {
        setDragging(false);
      }
    });
    const regs = [
      listen<Device>("device-discovered", () => refreshDevices()),
      listen<Device>("device-paired", () => refreshDevices()),
      listen<IncomingRequest>("incoming-request", (e) => setIncoming(e.payload)),
      listen<ProgressEvent>("transfer-progress", (e) => setProgress(e.payload)),
      listen("browser-session-joined", () => refreshBrowserSessions()),
      listen("browser-session-left", () => refreshBrowserSessions()),
      listen<TransferDone>("transfer-done", (e) => {
        setProgress(null);
        setToast({
          ok: e.payload.ok,
          text: e.payload.ok
            ? "传输完成，完整性校验通过"
            : `传输失败：${e.payload.error ?? "未知原因"}`,
        });
        refreshHistory();
        setTimeout(() => setToast(null), 6000);
      }),
    ];
    Promise.all(regs).then((un) => {
      unlisteners.current = un;
    });
    dragUnlisten.then((un) => unlisteners.current.push(un)).catch(() => {});
    return () => unlisteners.current.forEach((u) => u());
  }, []);

  const createGroup = async () => {
    const name = window.prompt("新设备组名称");
    if (!name || !name.trim()) return;
    await invoke("create_group", { name });
    refreshGroups();
  };

  const deleteGroup = async (groupId: string) => {
    await invoke("delete_group", { groupId });
    refreshGroups();
  };

  const assignToGroup = async (d: Device) => {
    const name = window.prompt("加入设备组（输入已有组名或新组名）");
    if (!name || !name.trim()) return;
    let group = groups.find((g) => g.name === name.trim());
    if (!group) {
      await invoke("create_group", { name: name.trim() });
      await refreshGroups();
      const fresh = await invoke<{ group_id: string; name: string; device_ids: string[] }[]>(
        "list_groups"
      );
      setGroups(fresh);
      group = fresh.find((g) => g.name === name.trim());
    }
    if (group) {
      await invoke("add_device_to_group", { groupId: group.group_id, deviceId: d.device_id });
      refreshGroups();
    }
  };

  const exportHistory = async () => {
    const path = await save({ title: "导出传输历史", defaultPath: "transora-history.json" });
    if (typeof path !== "string") return;
    await invoke("export_history", { path });
    setToast({ ok: true, text: t("历史已导出") });
    setTimeout(() => setToast(null), 4000);
  };

  const displayNameOf = (d: Device) => (d.alias && d.alias.trim() ? d.alias : d.display_name);

  const editAlias = async (d: Device) => {
    const next = window.prompt("设备别名（留空清除）", d.alias ?? "");
    if (next === null) return;
    await invoke("set_device_alias", { deviceId: d.device_id, alias: next });
    refreshDevices();
  };

  const toggleFavorite = async (d: Device) => {
    await invoke("set_device_favorite", { deviceId: d.device_id, favorite: !d.favorite });
    refreshDevices();
  };

  const clearHistory = async () => {
    await invoke("clear_history");
    refreshHistory();
    setToast({ ok: true, text: t("历史已清空") });
    setTimeout(() => setToast(null), 4000);
  };

  const startPairing = async () => {
    const r = await invoke<{ code: string }>("start_pairing");
    setPairingCode(r.code);
    setPairMessage("");
  };

  const submitPairing = async () => {
    setPairMessage("正在连接…");
    try {
      const r = await invoke<{ accepted: boolean; reason?: string; display_name?: string }>(
        "pair_with",
        { deviceId: pairInputId, code: pairInputCode }
      );
      setPairMessage(
        r.accepted
          ? `配对成功：${r.display_name ?? "设备"}`
          : `配对被拒绝：${r.reason ?? "原因未知"}`
      );
      if (r.accepted) {
        setPairInputId("");
        setPairInputCode("");
        refreshDevices();
      }
    } catch (e) {
      setPairMessage(`配对失败：${String(e)}`);
    }
  };

  const pickAndSend = async () => {
    if (!selectedTarget) {
      setToast({ ok: false, text: t("请先选择目标设备") });
      return;
    }
    const files = await open({
      multiple: true,
      title: "选择要发送的文件",
    });
    if (!files) return;
    const paths = Array.isArray(files) ? files : [files];
    if (paths.length === 0) return;
    try {
      await invoke("send_files", { deviceId: selectedTarget, paths });
    } catch (e) {
      setToast({ ok: false, text: `发送失败：${String(e)}` });
      setTimeout(() => setToast(null), 6000);
    }
  };

  const retryTask = async (taskId: string, direction: string) => {
    if (!selectedTarget) {
      setToast({ ok: false, text: t("请先选择目标设备") });
      return;
    }
    try {
      const paths = await invoke<string[]>("get_retry_paths", { taskId });
      await invoke("send_files", { deviceId: selectedTarget, paths, taskId });
    } catch (e) {
      setToast({
        ok: false,
        text: direction === "recv" ? "接收任务需由发送方重试" : `重试失败：${String(e)}`,
      });
      setTimeout(() => setToast(null), 6000);
    }
  };

  const cancelTask = async (taskId: string) => {
    try {
      await invoke("cancel_transfer", { taskId });
      setToast({ ok: true, text: t("已取消（接收方保留进度，重试可续传）") });
      setTimeout(() => setToast(null), 5000);
    } catch (e) {
      setToast({ ok: false, text: String(e) });
      setTimeout(() => setToast(null), 5000);
    }
  };

  const saveRelay = async () => {
    await invoke("set_relay_url", { url: relayUrl });
    setToast({ ok: true, text: t("Relay 配置已保存，重启应用后生效") });
    setTimeout(() => setToast(null), 6000);
  };

  const toggleDiscovery = async () => {
    const next = !discoveryOn;
    await invoke("set_discovery_enabled", { enabled: next });
    setDiscoveryOn(next);
    setToast({ ok: true, text: next ? "局域网发现已开启" : "局域网发现已关闭" });
    setTimeout(() => setToast(null), 4000);
  };

  const respond = async (decision: number) => {
    if (!incoming) return;
    await invoke("respond_request", { requestId: incoming.request_id, decision });
    setIncoming(null);
  };

  const saveInviteBase = async () => {
    await invoke("set_invite_link_base", { linkBase: inviteBase });
    setToast({ ok: true, text: t("邀请链接前缀已保存") });
    setTimeout(() => setToast(null), 4000);
  };

  const createBrowserInvite = async () => {
    const r = await invoke<{ link: string }>("create_browser_invite", {});
    setBrowserInvite(r.link);
  };

  const sendToBrowser = async (sessionId: string) => {
    const files = await open({ multiple: true, title: "发送到浏览器会话" });
    if (!files) return;
    const paths = Array.isArray(files) ? files : [files];
    if (paths.length === 0) return;
    try {
      await invoke("send_files", { deviceId: "browser:" + sessionId, paths });
    } catch (e) {
      setToast({ ok: false, text: `发送失败：${String(e)}` });
      setTimeout(() => setToast(null), 6000);
    }
  };

  const revokeBrowserSession = async (sessionId: string) => {
    await invoke("revoke_browser_session", { sessionId });
    refreshBrowserSessions();
  };

  const changeReceiveDir = async () => {
    const dir = await open({ directory: true, title: "选择接收目录" });
    if (typeof dir === "string") {
      await invoke("set_receive_dir", { path: dir });
      setReceiveDir(dir);
    }
  };

  return (
    <div className="app">
      <header className="topbar">
        <div className="brand">
          <span className="brand-name">Transora</span>
          <span className="brand-slogan">Files Move Freely.</span>
        </div>
        {identity && (
          <div className="device" title={`设备 ID: ${identity.device_id}`}>
            <span className="device-name">{identity.display_name}</span>
            <span className="device-fingerprint">
              指纹 {identity.fingerprint.slice(0, 16)}…
            </span>
          </div>
        )}
      </header>

      <main className="content">
        {toast && (
          <div className={toast.ok ? "ok-banner" : "error-banner"}>{toast.text}</div>
        )}

        {/* 设备列表 */}
        <section className="card">
          <div className="card-head">
            <h3>{t("设备")}</h3>
            <button className="btn-small" onClick={startPairing}>{t("显示配对码")}</button>
          </div>
          {pairingCode && (
            <div className="pairing-code">
              配对码 <b>{pairingCode}</b>
              <span className="muted">（120 秒内有效，3 次错误锁定）</span>
            </div>
          )}
          <div className="pair-form">
            <input
              placeholder={t("对方设备 ID（从对方设备页复制）")}
              value={pairInputId}
              onChange={(e) => setPairInputId(e.target.value)}
            />
            <input
              placeholder={t("对方配对码")}
              value={pairInputCode}
              onChange={(e) => setPairInputCode(e.target.value)}
              maxLength={6}
            />
            <button className="btn-small" onClick={submitPairing}>{t("连接配对")}</button>
          </div>
          {pairMessage && <div className="muted pair-message">{pairMessage}</div>}
          <ul className="device-list">
            {devices.map((d) => (
              <li key={d.device_id}>
                <div className="device-row">
                  <label>
                    <input
                      type="radio"
                      name="target"
                      checked={selectedTarget === d.device_id}
                      onChange={() => setSelectedTarget(d.device_id)}
                    />
                    <span className="device-name">{displayNameOf(d)}</span>
                    <span className="muted">
                      {d.platform} · {d.trusted ? "已配对" : "未配对"}
                    </span>
                  </label>
                  <span className="device-actions">
                    <button
                      className="btn-small"
                      aria-label={d.favorite ? t("取消收藏") : t("收藏（置顶）")}
                      title={d.favorite ? t("取消收藏") : t("收藏（置顶）")}
                      onClick={() => toggleFavorite(d)}
                    >
                      {d.favorite ? "★" : "☆"}
                    </button>
                    <button className="btn-small" aria-label={t("设置别名")} title={t("设置别名")} onClick={() => editAlias(d)}>{t("别名")}</button>
                    <button className="btn-small" aria-label={t("加入设备组")} title={t("加入设备组")} onClick={() => assignToGroup(d)}>{t("分组")}</button>
                  </span>
                </div>
              </li>
            ))}
            {devices.length === 0 && (
              <li className="muted">
                {t("还没有发现设备 —— 在另一台设备上打开 Transora 即可自动发现")}
              </li>
            )}
          </ul>
        </section>

        {/* 发送 */}
        <section className="card">
          <div className="card-head">
            <h3>{t("发送文件")}</h3>
            <button className="btn-primary" onClick={pickAndSend} aria-label={t("选择文件发送")}>
              {t("选择文件发送")}
            </button>
          </div>
          {progress && (
            <div className="progress">
              <div
                className="progress-bar"
                role="progressbar"
                aria-valuemin={0}
                aria-valuemax={progress.total_bytes}
                aria-valuenow={progress.done_bytes}
                aria-label={progress.file_name}
              >
                <div
                  className="progress-fill"
                  style={{
                    width: `${Math.min(100, (progress.done_bytes / Math.max(1, progress.total_bytes)) * 100)}%`,
                  }}
                />
              </div>
              <div className="progress-meta">
                <span className="muted">
                  {progress.file_name} · {fmtBytes(progress.done_bytes)} /{" "}
                  {fmtBytes(progress.total_bytes)}
                  {progress.resumed > 0 &&
                    `（续传 ${fmtBytes(progress.resumed)}）`}
                </span>
                <button
                  className="btn-small"
                  onClick={() => cancelTask(progress.task_id)}
                >{t("取消")}</button>
              </div>
            </div>
          )}
        </section>

        {/* 历史 */}
        <section className="card">
          <div className="card-head">
            <h3>{t("最近传输")}</h3>
            <span className="history-tools">
              <select
                value={historyFilter}
                onChange={(e) => setHistoryFilter(e.target.value as "all" | "send" | "recv")}
              >
                <option value="all">{t("全部")}</option>
                <option value="send">{t("仅发送")}</option>
                <option value="recv">{t("仅接收")}</option>
              </select>
              <button className="btn-small" onClick={exportHistory}>{t("导出")}</button>
              <button className="btn-small" onClick={clearHistory}>{t("清空历史")}</button>
            </span>
          </div>
          <ul className="history">
            {history
              .filter((h) => historyFilter === "all" || h.direction === historyFilter)
              .map((h) => (
              <li key={h.task_id}>
                <span className={h.direction === "send" ? "dir-send" : "dir-recv"}>
                  {h.direction === "send" ? "↑ 发送" : "↓ 接收"}
                </span>
                <span className="muted">
                  {h.remote} · {h.file_count} 个文件 · {fmtBytes(h.total_bytes)}
                  {CONN_LABEL[h.connection_type ?? ""]
                    ? ` · ${CONN_LABEL[h.connection_type ?? ""]}`
                    : ""}
                </span>
                <span
                  className={
                    h.status === "done"
                      ? "st-done"
                      : h.status === "failed"
                        ? "st-failed"
                        : "st-active"
                  }
                >
                  {h.status === "done"
                    ? "已完成 ✓"
                    : h.status === "failed"
                      ? "失败"
                      : "进行中"}
                </span>
                {h.status === "failed" && h.direction === "send" && (
                  <button
                    className="btn-small"
                    onClick={() => retryTask(h.task_id, h.direction)}
                    title={t("重试（自动续传接收方已收到的部分）")}
                  >{t("重试")}</button>
                )}
              </li>
              ))}
            {history.length === 0 && <li className="muted">{t("暂无传输记录")}</li>}
          </ul>
        </section>

        {/* 设备组 */}
        <section className="card">
          <div className="card-head">
            <h3>{t("设备组")}</h3>
            <button className="btn-small" onClick={createGroup}>{t("新建组")}</button>
          </div>
          <ul className="history">
            {groups.map((g) => (
              <li key={g.group_id}>
                <span className="dir-recv">{g.name}</span>
                <span className="muted">
                  {g.device_ids.length
                    ? g.device_ids
                        .map((id) => {
                          const d = devices.find((x) => x.device_id === id);
                          return d ? displayNameOf(d) : id.slice(0, 8) + "…";
                        })
                        .join("、")
                    : "（空）"}
                </span>
                <button className="btn-small" onClick={() => deleteGroup(g.group_id)}>{t("删除")}</button>
              </li>
            ))}
            {groups.length === 0 && <li className="muted">{t("暂无设备组")}</li>}
          </ul>
        </section>

        {/* 设置 */}
        <section className="card">
          <div className="card-head">
            <h3>{t("设置")}</h3>
            <button className="btn-small" onClick={() => setShowSettings(!showSettings)}>
              {showSettings ? "收起" : "展开"}
            </button>
          </div>
          {showSettings && (
            <div className="settings">
              <div className="setting-row">
                <span>{t("语言")}</span>
                <select
                  aria-label={t("语言")}
                  value={getLang()}
                  onChange={(e) => setLang(e.target.value as Lang)}
                >
                  <option value="zh">简体中文</option>
                  <option value="en">English</option>
                </select>
              </div>
              <div className="setting-row">
                <span>{t("局域网发现")}</span>
                <button className="btn-small" onClick={toggleDiscovery}>
                  {discoveryOn ? "开启中 · 点击关闭" : "已关闭 · 点击开启"}
                </button>
              </div>
              <div className="setting-row">
                <span>关闭窗口时驻留托盘</span>
                <button
                  className="btn-small"
                  onClick={async () => {
                    const next = !closeToTray;
                    await invoke("set_close_to_tray", { enabled: next });
                    setCloseToTray(next);
                  }}
                >
                  {closeToTray ? "已开启 · 点击关闭" : "已关闭 · 点击开启"}
                </button>
              </div>
              <div className="setting-row">
                <span>加密中继（Relay）</span>
                <div className="setting-inline">
                  <input
                    placeholder={t("http://relay.example.com（留空=仅局域网）")}
                    value={relayUrl}
                    onChange={(e) => setRelayUrl(e.target.value)}
                  />
                  <button className="btn-small" onClick={saveRelay}>{t("保存")}</button>
                </div>
              </div>
              <p className="muted">
                Relay 用于跨网络兜底转发（只转发加密流量）。修改后需重启生效。
              </p>
              <div className="setting-row">
                <span>{t("浏览器临时会话（V1.1）")}</span>
                <button className="btn-small" onClick={createBrowserInvite}>{t("生成邀请链接")}</button>
              </div>
              <div className="setting-inline">
                <input
                  placeholder={t("Web 客户端地址（邀请链接前缀）")}
                  aria-label={t("邀请链接前缀")}
                  value={inviteBase}
                  onChange={(e) => setInviteBase(e.target.value)}
                />
                <button className="btn-small" onClick={saveInviteBase}>
                  {t("保存")}
                </button>
              </div>
              {browserInvite && (
                <div className="browser-invite">
                  <input readOnly value={browserInvite} onFocus={(e) => e.currentTarget.select()} />
                  <span className="muted">链接 60 分钟内一次性有效</span>
                  {!relayUrl && (
                    <span className="conflict-note">
                      ⚠ 未配置 Relay：浏览器无法直连本机（浏览器仅能经中继连接）。
                      请先在上方填写 Relay 地址并重启。
                    </span>
                  )}
                </div>
              )}
              {/* 企业管理策略（V2.0）：只读展示 + 手动拉取；无旁路开关 */}
              <div className="setting-row">
                <span>{t("企业管理策略")}</span>
                <span className={`policy-badge ${policyInfo?.managed ? "on" : ""}`}>
                  {policyInfo?.managed ? t("已纳管（策略强制生效）") : t("未纳管（不受企业策略限制）")}
                </span>
              </div>
              {policyInfo?.managed && (
                <ul className="policy-list">
                  <li>
                    {t("Relay")}：{policyInfo.policy.relay_allowed ? t("允许") : t("禁止")}
                    {!!(policyInfo.policy.relay_urls as string[] | undefined)?.length &&
                      `（白名单 ${(policyInfo.policy.relay_urls as string[]).join(", ")}）`}
                  </li>
                  <li>
                    {t("外部设备")}：{policyInfo.policy.external_devices ? t("允许") : t("禁止")}
                  </li>
                  <li>
                    {t("单文件上限")}：{fmtBytes(Number(policyInfo.policy.max_file_bytes ?? 0))}
                    {" · "}
                    {t("任务文件数上限")}：{String(policyInfo.policy.max_files_per_task ?? "")}
                  </li>
                  <li>
                    {t("允许平台")}：
                    {(policyInfo.policy.allowed_platforms as string[] | undefined)?.join(", ") || "—"}
                  </li>
                  {policyInfo.groups && policyInfo.groups.length > 0 && (
                    <li>
                      {t("所属分组")}：
                      {(policyInfo.groups as { id: string; name: string }[])
                        .map((g) => g.name)
                        .join(", ")}
                    </li>
                  )}
                  {policyInfo.last_refresh && (
                    <li className="muted">
                      {t("上次拉取")}：{new Date(policyInfo.last_refresh * 1000).toLocaleString()}
                      {policyInfo.scope && (
                        <>
                          {" · "}
                          {t("策略来源")}：
                          {t(
                            policyInfo.scope === "device"
                              ? "设备级"
                              : policyInfo.scope === "group"
                                ? "分组级"
                                : "组织级"
                          )}
                        </>
                      )}
                    </li>
                  )}
                </ul>
              )}
              <p className="muted">
                {t("企业策略由管理员下发并在本机强制执行；策略优先于个人设置，不提供关闭选项。")}
              </p>
              <div className="setting-inline">
                <input
                  placeholder={t("控制面地址（如 http://control.example.com:8800）")}
                  aria-label={t("控制面地址")}
                  value={policyBase}
                  onChange={(e) => setPolicyBase(e.target.value)}
                />
                <input
                  type="password"
                  placeholder={t("设备 token（本机保护存储，用于刷新与审计）")}
                  aria-label={t("设备 token")}
                  value={policyToken}
                  onChange={(e) => setPolicyToken(e.target.value)}
                />
                <button className="btn-small" onClick={pullPolicy} disabled={policyBusy}>
                  {policyBusy ? t("拉取中…") : t("拉取策略")}
                </button>
              </div>
              <p className="muted">
                {t("拉取失败时保留上次策略（离线可用）；成功拉取后设备即纳入管理，不能自行退出。")}
              </p>
              <ul className="history">
                {browserSessions.map((bs) => (
                  <li key={bs.session_id}>
                    <span className="dir-recv">浏览器</span>
                    <span className="muted">
                      {bs.browser} · 到期 {new Date(bs.expires_at).toLocaleTimeString()}
                    </span>
                    <button
                      className="btn-small"
                      onClick={() => sendToBrowser(bs.session_id)}
                    >{t("发送文件")}</button>
                    <button
                      className="btn-small"
                      onClick={() => revokeBrowserSession(bs.session_id)}
                    >{t("撤销")}</button>
                  </li>
                ))}
                {browserSessions.length === 0 && (
                  <li className="muted">{t("无活跃浏览器会话")}</li>
                )}
              </ul>
            </div>
          )}
        </section>
      </main>

      {/* 接收确认弹窗 */}
      {incoming && (
        <div className="modal-mask">
          <div className="modal" role="dialog" aria-modal="true" aria-labelledby="incoming-title">
            <h2 id="incoming-title">{t("收到传输请求")}</h2>
            <p className="muted">
              来自{" "}
              <b>
                {incoming.remote_device_id === "browser"
                  ? "浏览器会话"
                  : incoming.remote_device_id.slice(0, 16) + "…"}
              </b>
              ，共 {incoming.files.length} 个文件（{fmtBytes(incoming.total_bytes)}）：
            </p>
            <ul className="file-list">
              {incoming.files.map((f) => (
                <li key={f.name}>
                  {f.name} <span className="muted">({fmtBytes(f.size)})</span>
                </li>
              ))}
            </ul>
            <p className="muted">保存到：{receiveDir}</p>
            {incoming.resumed_bytes > 0 && (
              <p className="muted resume-note">
                检测到上次未完成的传输（已收 {fmtBytes(incoming.resumed_bytes)}），
                接受后将自动续传。
              </p>
            )}
            {incoming.conflicts.length > 0 && (
              <p className="muted conflict-note">
                ⚠ 以下 {incoming.conflicts.length} 个文件已存在，接受将覆盖：
                <br />
                {incoming.conflicts.join("、")}
              </p>
            )}
            <div className="modal-actions">
              {incoming.conflicts.length > 0 ? (
                <>
                  <button
                    className="btn-primary"
                    onClick={() => respond(1)}
                    title={t("已存在文件将被覆盖")}
                  >{t("覆盖接受")}</button>
                  <button
                    className="btn-primary"
                    onClick={() => respond(2)}
                    title={t("保留已有文件，新文件自动重命名")}
                  >{t("重命名接受")}</button>
                  <button className="btn-secondary" onClick={() => respond(0)}>{t("拒绝")}</button>
                </>
              ) : (
                <>
                  <button className="btn-primary" onClick={() => respond(1)}>{t("接受")}</button>
                  <button className="btn-secondary" onClick={() => respond(0)}>{t("拒绝")}</button>
                </>
              )}
            </div>
          </div>
        </div>
      )}

      {dragging && <div className="drag-overlay">松开鼠标发送到当前选中设备</div>}

      <footer className="footer">
        <span className="muted">接收目录：{receiveDir || "…"}</span>
        <button className="btn-small" onClick={changeReceiveDir}>{t("更改")}</button>
        <span className="muted">
          协议 v{identity?.protocol_version ?? "…"} · SHA-256 校验
        </span>
      </footer>
    </div>
  );
}
