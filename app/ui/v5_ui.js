const fs = require("fs");
const p = "src/App.tsx";
let s = fs.readFileSync(p, "utf8");

// 1) Device 接口
s = s.replace(`interface Device {
  device_id: string;
  display_name: string;
  platform: string | null;
  trusted: boolean;
  last_seen_at: string | null;
}`, `interface Device {
  device_id: string;
  display_name: string;
  platform: string | null;
  trusted: boolean;
  last_seen_at: string | null;
  alias: string | null;
  favorite: boolean;
}`);

// 2) 历史筛选状态
s = s.replace(`  const [browserInvite, setBrowserInvite] = useState<string>("");`,
`  const [browserInvite, setBrowserInvite] = useState<string>("");
  const [historyFilter, setHistoryFilter] = useState<"all" | "send" | "recv">("all");`);

// 3) 设备操作函数（放在 startPairing 前）
s = s.replace(`  const startPairing = async () => {`,
`  const displayNameOf = (d: Device) => d.alias && d.alias.trim() ? d.alias : d.display_name;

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
    setToast({ ok: true, text: "历史已清空" });
    setTimeout(() => setToast(null), 4000);
  };

  const startPairing = async () => {`);

// 4) 设备行展示别名 + 星标 + 别名按钮
s = s.replace(`                <label>
                  <input
                    type="radio"
                    name="target"
                    checked={selectedTarget === d.device_id}
                    onChange={() => setSelectedTarget(d.device_id)}
                  />
                  <span className="device-name">{d.display_name}</span>
                  <span className="muted">
                    {d.platform} · {d.trusted ? "已配对" : "未配对"}
                  </span>
                </label>`,
`                <div className="device-row">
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
                      title={d.favorite ? "取消收藏" : "收藏（置顶）"}
                      onClick={() => toggleFavorite(d)}
                    >
                      {d.favorite ? "★" : "☆"}
                    </button>
                    <button className="btn-small" title="设置别名" onClick={() => editAlias(d)}>
                      别名
                    </button>
                  </span>
                </div>`);

// 5) 历史筛选 + 清空
s = s.replace(`        <section className="card">
          <h3>最近传输</h3>
          <ul className="history">
            {history.map((h) => (`,
`        <section className="card">
          <div className="card-head">
            <h3>最近传输</h3>
            <span className="history-tools">
              <select
                value={historyFilter}
                onChange={(e) => setHistoryFilter(e.target.value as "all" | "send" | "recv")}
              >
                <option value="all">全部</option>
                <option value="send">仅发送</option>
                <option value="recv">仅接收</option>
              </select>
              <button className="btn-small" onClick={clearHistory}>
                清空历史
              </button>
            </span>
          </div>
          <ul className="history">
            {history
              .filter((h) => historyFilter === "all" || h.direction === historyFilter)
              .map((h) => (`);
// 结束标签对应的 map 闭合
s = s.replace(`              </li>
            ))}
            {history.length === 0 && <li className="muted">暂无传输记录</li>}
          </ul>
        </section>`,
`              </li>
              ))}
            {history.length === 0 && <li className="muted">暂无传输记录</li>}
          </ul>
        </section>`);

fs.writeFileSync(p, s);
console.log("ui patched");