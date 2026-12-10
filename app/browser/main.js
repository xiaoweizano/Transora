// Transora Web 客户端（V1.1 浏览器临时会话）
//
// 加载 wasm（由 CI 构建到 ./pkg/，本机受企业 DLP 限制无法构建）。
// 使用方式：桌面端生成邀请链接（含 token/桌面 ID/Relay）→ 在浏览器打开。

const statusEl = document.getElementById("status");
const sessionMetaEl = document.getElementById("session-meta");
const sendCard = document.getElementById("send-card");
const recvCard = document.getElementById("recv-card");
const fileInput = document.getElementById("file-input");
const sendList = document.getElementById("send-list");
const recvList = document.getElementById("recv-list");
const capsEl = document.getElementById("caps");

let session = null; // wasm BrowserSession

function setStatus(text, cls = "muted") {
  statusEl.textContent = text;
  statusEl.className = cls;
}

// ── 能力检测（02 需求 V1.1：浏览器能力检测与限制提示） ──
function renderCaps() {
  const caps = [
    ["WebAssembly", typeof WebAssembly === "object"],
    ["WebCrypto (SHA-256)", !!(window.crypto && crypto.subtle)],
    ["File API", typeof FileReader !== "undefined"],
    ["File System Access（可选）", "showSaveFilePicker" in window],
  ];
  capsEl.innerHTML = caps
    .map(([name, ok]) => `<li>${ok ? "✅" : "❌"} ${name}</li>`)
    .join("");
  return caps.every(([, ok]) => ok || true);
}

// ── 邀请解析 ──
function parseInvite() {
  const p = new URLSearchParams(location.search);
  const token = p.get("t");
  const desktopId = p.get("d");
  const relay = p.get("r");
  if (!token || !desktopId || !relay) return null;
  return { token, desktopId, relay };
}

// ── WebCrypto SHA-256（hex） ──
async function sha256Hex(data) {
  const digest = await crypto.subtle.digest("SHA-256", data);
  return [...new Uint8Array(digest)]
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

// ── 下载保存 ──
function saveFile(name, bytes) {
  const blob = new Blob([bytes], { type: "application/octet-stream" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.className = "download";
  a.textContent = `下载 ${name}`;
  const li = document.createElement("li");
  li.appendChild(a);
  recvList.appendChild(li);
}

async function main() {
  renderCaps();
  const invite = parseInvite();
  if (!invite) {
    setStatus("缺少邀请参数。请在桌面端生成邀请链接后打开。", "err");
    return;
  }
  if (typeof WebAssembly !== "object") {
    setStatus("此浏览器不支持 WebAssembly，无法加入会话。", "err");
    return;
  }

  let mod;
  try {
    // wasm-bindgen 生成（CI）：./pkg/transora_browser_spike.js
    mod = await import("./pkg/transora_browser_spike.js");
    await mod.default?.();
  } catch (e) {
    setStatus(
      "wasm 模块未构建（./pkg 缺失）。请用 CI 产物部署，或按 app/browser/README.md 本地构建。",
      "err"
    );
    console.error(e);
    return;
  }

  setStatus("正在加入会话…");
  const identity = new mod.BrowserIdentity();
  try {
    session = await mod.BrowserSession.join(
      identity,
      invite.desktopId,
      invite.relay,
      invite.token
    );
  } catch (e) {
    setStatus(`加入失败：${e}`, "err");
    return;
  }
  setStatus("已连接（加密中继）", "ok");
  sessionMetaEl.textContent = `与「${session.desktop_name()}」的临时会话 · ID ${session.session_id().slice(0, 8)}… · 60 分钟有效`;
  sendCard.hidden = false;
  recvCard.hidden = false;

  // 离开提示（关闭标签页即断开会话）
  window.addEventListener("beforeunload", (e) => {
    e.preventDefault();
    e.returnValue = "";
  });

  // 接收循环
  (async () => {
    while (session) {
      try {
        const files = await session.receive_next();
        if (!files) break; // 会话关闭
        for (const f of files) {
          const li = document.createElement("li");
          li.textContent = `${f.name} — ${f.verified ? "校验通过 ✓" : "校验失败 ✗"}`;
          li.className = f.verified ? "ok" : "err";
          recvList.appendChild(li);
          if (f.verified) saveFile(f.name, f.data());
        }
      } catch (e) {
        console.error(e);
        break;
      }
    }
  })();
}

// ── 上传 ──
fileInput.addEventListener("change", async () => {
  if (!session) return;
  for (const file of fileInput.files) {
    const li = document.createElement("li");
    li.textContent = `${file.name} — 发送中…`;
    sendList.appendChild(li);
    try {
      const buf = await file.arrayBuffer();
      const hash = await sha256Hex(buf);
      const ok = await session.upload(file.name, hash, new Uint8Array(buf));
      li.textContent = `${file.name} — ${ok ? "完成，校验通过 ✓" : "失败"}`;
      li.className = ok ? "ok" : "err";
    } catch (e) {
      li.textContent = `${file.name} — 失败：${e}`;
      li.className = "err";
    }
  }
  fileInput.value = "";
});

main();