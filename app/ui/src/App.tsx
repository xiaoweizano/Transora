import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";

interface IdentityInfo {
  device_id: string;
  display_name: string;
  fingerprint: string;
  protocol_version: number;
}

/**
 * 首页/传输工作台骨架（06 UX 规范）：
 * - 顶部：品牌 + 设备身份（指纹可核验）
 * - 主体：拖放区（Phase 1 接入真实发送流程前不渲染为可用状态）
 * - 底部：接收目录与协议版本信息
 *
 * 约束：不把未实现功能伪装成可用 —— 传输按钮在传输集成完成前显示"开发中"。
 */
export default function App() {
  const [identity, setIdentity] = useState<IdentityInfo | null>(null);
  const [receiveDir, setReceiveDir] = useState<string>("");
  const [error, setError] = useState<string>("");

  useEffect(() => {
    invoke<IdentityInfo>("get_identity")
      .then(setIdentity)
      .catch((e) => setError(String(e)));
    invoke<string>("get_receive_dir")
      .then(setReceiveDir)
      .catch(() => {});
  }, []);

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
        {error && <div className="error-banner">{error}</div>}

        <section className="dropzone" aria-label="文件拖放区">
          <div className="dropzone-inner">
            <div className="capypy-placeholder" aria-hidden="true">
              🦫
            </div>
            <h2>把文件拖到这里</h2>
            <p>设备间端到端直连传输，校验后才算送达</p>
          </div>
        </section>

        <section className="status-row">
          <div className="card">
            <h3>连接方式</h3>
            <p className="muted">
              局域网直连 / 互联网 P2P / 加密中继
              <br />
              <span className="dev-note">网络集成开发中（Phase 1）</span>
            </p>
          </div>
          <div className="card">
            <h3>协议与安全</h3>
            <p className="muted">
              协议版本 v{identity?.protocol_version ?? "…"} · SHA-256 完整性校验
              <br />
              <span className="dev-note">传输功能开发中（Phase 1）</span>
            </p>
          </div>
        </section>
      </main>

      <footer className="footer">
        <span className="muted">
          接收目录：{receiveDir || "…"}
        </span>
      </footer>
    </div>
  );
}
