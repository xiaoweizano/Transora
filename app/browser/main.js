// Transora Web 客户端（V1.1 浏览器临时会话）
//
// 加载 wasm（由 CI 构建到 ./pkg/，本机受企业 DLP 限制无法构建）。
// 使用方式：桌面端生成邀请链接（含 token/桌面 ID/Relay）→ 在浏览器打开。
//
// 大文件支持（wasm 流式分块）：
// - 上传：File.slice() 分块读取 + JsSha256 增量摘要，不整块驻留内存；
// - 接收：wasm 回调逐块交付；提前选择保存文件夹（File System Access API）
//   时直接写盘（内存占用恒定），否则回退内存分段。

const CHUNK_SIZE = 1 << 20; // 1 MiB

const statusEl = document.getElementById("status");
const sessionMetaEl = document.getElementById("session-meta");
const sendCard = document.getElementById("send-card");
const recvCard = document.getElementById("recv-card");
const fileInput = document.getElementById("file-input");
const sendList = document.getElementById("send-list");
const recvList = document.getElementById("recv-list");
const capsEl = document.getElementById("caps");
const pickDirBtn = document.getElementById("pick-dir");
const saveModeEl = document.getElementById("save-mode");

let session = null; // wasm BrowserSession
let mod = null; // wasm 模块
let dirHandle = null; // File System Access API 保存目录（可选）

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
    ["File System Access（可选，支持大文件落盘）", "showDirectoryPicker" in window],
  ];
  capsEl.innerHTML = caps
    .map(([name, ok]) => `<li>${ok ? "✅" : "❌"} ${name}</li>`)
    .join("");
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

// ── 保存目录（用户手势内选择；之后所有接收文件直接写入该目录） ──
pickDirBtn.addEventListener("click", async () => {
  if (!("showDirectoryPicker" in window)) {
    saveModeEl.textContent = "此浏览器不支持 File System Access API";
    return;
  }
  try {
    dirHandle = await window.showDirectoryPicker({ mode: "readwrite" });
    saveModeEl.textContent = `保存到文件夹：${dirHandle.name}`;
    pickDirBtn.hidden = true;
  } catch (e) {
    if (e?.name !== "AbortError") console.warn(e);
  }
});

// 单个文件的流式保存器：目录模式直接写盘（内存恒定）；否则内存分段。
// 说明：wasm 每块都生成新的 Uint8Array，持有引用是安全的。
function createFileSaver(name) {
  if (dirHandle) {
    const state = { writerPromise: null, chain: Promise.resolve() };
    const enqueue = (fn) => {
      state.chain = state.chain
        .then(fn)
        .catch((e) => console.error("写入失败:", name, e));
    };
    return {
      start() {
        state.writerPromise = dirHandle
          .getFileHandle(name, { create: true })
          .then((fh) => fh.createWritable());
      },
      write(chunk) {
        enqueue(async () => {
          const w = await state.writerPromise;
          await w.write(chunk);
        });
      },
      async done() {
        await state.chain;
        const w = await state.writerPromise;
        await w.close();
      },
    };
  }
  const chunks = [];
  return {
    start() {},
    write(chunk) {
      chunks.push(chunk);
    },
    async done() {
      const blob = new Blob(chunks, { type: "application/octet-stream" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = name;
      a.textContent = `下载 ${name}`;
      const li = document.createElement("li");
      li.appendChild(a);
      recvList.appendChild(li);
    },
  };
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

  // 接收循环（流式分块回调）
  (async () => {
    while (session) {
      let saver = null;
      let li = null;
      try {
        const done = await session.receive_next(
          (name) => {
            saver = createFileSaver(name);
            saver.start();
            li = document.createElement("li");
            li.textContent = `${name} — 接收中…`;
            li.className = "muted";
            recvList.appendChild(li);
          },
          (chunk) => saver.write(chunk),
          (verified) => {
            saver
              .done()
              .then(() => {
                li.textContent = `${li.textContent.replace(" — 接收中…", "")} — ${verified ? "校验通过 ✓" : "校验失败 ✗"}`;
                li.className = verified ? "ok" : "err";
              })
              .catch((e) => {
                console.error(e);
                li.textContent += " — 保存失败";
                li.className = "err";
              });
          }
        );
        if (done == null) break; // 会话关闭
      } catch (e) {
        console.error(e);
        if (li) li.textContent += " — 失败";
        break;
      }
    }
  })();
}

// ── 上传（分块读取 + 增量摘要，两遍扫描：先算 hash，再发送） ──
fileInput.addEventListener("change", async () => {
  if (!session) return;
  for (const file of fileInput.files) {
    const li = document.createElement("li");
    li.textContent = `${file.name} — 发送中…`;
    sendList.appendChild(li);
    try {
      const hasher = new mod.JsSha256();
      for (let off = 0; off < file.size; off += CHUNK_SIZE) {
        const buf = await file.slice(off, off + CHUNK_SIZE).arrayBuffer();
        hasher.update(new Uint8Array(buf));
      }
      const hash = hasher.finalize_hex();
      await session.begin_upload(file.name, hash, file.size);
      for (let off = 0; off < file.size; off += CHUNK_SIZE) {
        const buf = await file.slice(off, off + CHUNK_SIZE).arrayBuffer();
        await session.upload_chunk(new Uint8Array(buf));
      }
      const ok = await session.finish_upload();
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
