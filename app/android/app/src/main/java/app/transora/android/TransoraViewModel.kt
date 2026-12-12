package app.transora.android

import android.app.Application
import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import app.transora.ffi.FfiDevice
import app.transora.ffi.FfiIdentity
import app.transora.ffi.TransoraCore
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.File

/** 接收请求（UI 弹窗）。 */
data class IncomingRequest(
    val requestId: Long,
    val remoteDeviceId: String,
    val taskId: String,
    val totalBytes: Long,
    val fileCount: Int,
    val resumedBytes: Long,
    val conflicts: List<String>,
)

/** 传输进度。 */
data class TransferProgress(
    val taskId: String,
    val fileName: String,
    val doneBytes: Long,
    val totalBytes: Long,
)

/** UI 状态。 */
data class AppUiState(
    val identity: FfiIdentity? = null,
    val devices: List<FfiDevice> = emptyList(),
    val pairingCode: String? = null,
    val incoming: IncomingRequest? = null,
    val progress: TransferProgress? = null,
    val toast: String? = null,
    val history: List<JSONObject> = emptyList(),
    val relayUrl: String = "",
    /** 配对二维码载荷（transora:pair?d=<id>&c=<code>），startPairing 时生成 */
    val pairQrPayload: String? = null,
    /** 深链/扫码消息（一次性提示） */
    val deepLinkMessage: String? = null,
)

/**
 * V1.2 Android 核心 ViewModel：
 * 封装 transora-ffi（UniFFI 生成的 Kotlin 绑定），事件通过轮询 takeEvents() 消费。
 */
class TransoraViewModel(app: Application) : AndroidViewModel(app) {
    private var core: TransoraCore? = null
    private val _ui = MutableStateFlow(AppUiState())
    val ui: StateFlow<AppUiState> = _ui

    private val prefs = app.getSharedPreferences("transora", Context.MODE_PRIVATE)
    private var foregroundActive = false

    init {
        // 深链/扫码事件总线订阅（冷启动 pending + 实时事件）
        viewModelScope.launch {
            DeepLinkBus.collect { handleScannedText(it) }
        }
        viewModelScope.launch(Dispatchers.IO) {
            val dataDir = File(app.filesDir, "transora").apply { mkdirs() }
            // UniFFI 原生库由 System.loadLibrary 加载（绑定生成时写入）
            core = TransoraCore(dataDir.absolutePath)
            val relay = prefs.getString("relay_url", "").orEmpty().ifBlank { null }
            core?.start(relay)
            _ui.value = _ui.value.copy(
                identity = core?.identity(),
                relayUrl = relay ?: "",
            )
            eventLoop()
        }
    }

    /** 轮询事件队列（发现/配对/传输/接收请求）。 */
    private suspend fun eventLoop() {
        while (true) {
            val events = withContext(Dispatchers.IO) { core?.takeEvents() ?: emptyList() }
            for (raw in events) {
                runCatching { JSONObject(raw) }.getOrNull()?.let(::handleEvent)
            }
            refreshDevices()
            delay(1000)
        }
    }

    private fun handleEvent(ev: JSONObject) {
        when (ev.optString("kind")) {
            "incoming-request" -> {
                val conflicts = ev.optJSONArray("conflicts")?.let { arr ->
                    (0 until arr.length()).map { arr.optString(it) }
                } ?: emptyList()
                _ui.value = _ui.value.copy(
                    incoming = IncomingRequest(
                        requestId = ev.optLong("request_id"),
                        remoteDeviceId = ev.optString("remote_device_id"),
                        taskId = ev.optString("task_id"),
                        totalBytes = ev.optLong("total_bytes"),
                        fileCount = ev.optInt("file_count"),
                        resumedBytes = ev.optLong("resumed_bytes"),
                        conflicts = conflicts,
                    )
                )
            }
            "transfer-progress" -> {
                if (!foregroundActive) {
                    foregroundActive = true
                    TransferForegroundService.start(getApplication())
                }
                _ui.value = _ui.value.copy(
                    progress = TransferProgress(
                        taskId = ev.optString("task_id"),
                        fileName = ev.optString("file_name"),
                        doneBytes = ev.optLong("done_bytes"),
                        totalBytes = ev.optLong("total_bytes"),
                    )
                )
            }
            "transfer-done" -> {
                if (foregroundActive) {
                    foregroundActive = false
                    TransferForegroundService.stop(getApplication())
                }
                val ok = ev.optBoolean("ok")
                // 接收方向：把文件保存到系统「下载/Transora」
                val receivedNote = if (ok && ev.optString("direction") == "recv") {
                    val paths = ev.optJSONArray("received_paths")?.let { arr ->
                        (0 until arr.length()).map { arr.optString(it) }
                    } ?: emptyList()
                    val saved = paths.count { p ->
                        runCatching { saveToDownloads(File(p)) }.getOrDefault(false)
                    }
                    if (saved > 0) "，已保存 $saved 个文件到下载/Transora" else ""
                } else ""
                _ui.value = _ui.value.copy(
                    progress = null,
                    toast = if (ok) "传输完成，完整性校验通过$receivedNote" else "传输失败",
                )
                refreshHistory()
            }
            "device-paired" -> {
                _ui.value = _ui.value.copy(pairingCode = null, toast = "配对成功")
            }
        }
    }

    fun refreshDevices() {
        viewModelScope.launch(Dispatchers.IO) {
            runCatching { core?.listDevices() }.onSuccess {
                _ui.value = _ui.value.copy(devices = it.orEmpty())
            }
        }
    }

    fun refreshHistory() {
        viewModelScope.launch(Dispatchers.IO) {
            runCatching { core?.listTransfers(20u) }.onSuccess { list ->
                _ui.value = _ui.value.copy(
                    history = list.orEmpty().mapNotNull { runCatching { JSONObject(it) }.getOrNull() }
                )
            }
        }
    }

    fun startPairing() {
        viewModelScope.launch(Dispatchers.IO) {
            val code = core?.startPairing()
            val me = _ui.value.identity?.deviceId.orEmpty()
            _ui.value = _ui.value.copy(
                pairingCode = code,
                pairQrPayload = code?.let { "transora:pair?d=$me&c=$it" },
            )
        }
    }

    fun pairWith(deviceId: String, code: String) {
        viewModelScope.launch(Dispatchers.IO) {
            runCatching { core?.pairWith(deviceId, code) }.onSuccess { ok ->
                _ui.value = _ui.value.copy(
                    toast = if (ok == true) "配对成功" else "配对被拒绝",
                )
                refreshDevices()
            }.onFailure {
                _ui.value = _ui.value.copy(toast = "配对失败：${it.message}")
            }
        }
    }

    /** 处理扫码/深链文本：transora:pair?d=&c= 自动发起配对；transora://join 提示浏览器打开。 */
    fun handleScannedText(text: String) {
        val uri = runCatching { android.net.Uri.parse(text) }.getOrNull() ?: return
        when {
            uri.scheme == "transora" && uri.host == "pair" -> {
                val d = uri.getQueryParameter("d")
                val c = uri.getQueryParameter("c")
                if (d != null && c != null) {
                    _ui.value = _ui.value.copy(toast = "正在配对…")
                    pairWith(d, c)
                } else {
                    _ui.value = _ui.value.copy(toast = "二维码缺少配对信息")
                }
            }
            uri.scheme == "transora" && uri.host == "join" -> {
                _ui.value = _ui.value.copy(
                    toast = "这是浏览器会话邀请，请在浏览器中打开",
                )
            }
            else -> _ui.value = _ui.value.copy(toast = "无法识别的二维码")
        }
    }

    /** 取消发送任务（接收端保留 .part，重试可续传）。 */
    fun cancelTransfer(taskId: String) {
        viewModelScope.launch(Dispatchers.IO) {
            core?.cancelTransfer(taskId)
            _ui.value = _ui.value.copy(toast = "已取消（接收方保留进度，重试可续传）")
        }
    }

    /** 把接收到的文件保存到系统下载目录（API 29+ 免权限；低版本回退应用外部目录）。 */
    private fun saveToDownloads(file: File): Boolean {
        if (!file.exists()) return false
        val ctx = getApplication<Application>()
        return try {
            if (android.os.Build.VERSION.SDK_INT >= 29) {
                val values = android.content.ContentValues().apply {
                    put(android.provider.MediaStore.MediaColumns.DISPLAY_NAME, file.name)
                    put(android.provider.MediaStore.MediaColumns.MIME_TYPE, "application/octet-stream")
                    put(
                        android.provider.MediaStore.MediaColumns.RELATIVE_PATH,
                        android.os.Environment.DIRECTORY_DOWNLOADS + "/Transora",
                    )
                }
                val uri = ctx.contentResolver.insert(
                    android.provider.MediaStore.Downloads.EXTERNAL_CONTENT_URI,
                    values,
                ) ?: return false
                ctx.contentResolver.openOutputStream(uri)?.use { out ->
                    file.inputStream().use { it.copyTo(out) }
                } != null
            } else {
                val dir = File(ctx.getExternalFilesDir(null), "Transora").apply { mkdirs() }
                val dst = File(dir, file.name)
                file.copyTo(dst, overwrite = true)
                dst.exists()
            }
        } catch (_: Exception) {
            false
        }
    }

    fun respondIncoming(decision: UByte) {
        val req = _ui.value.incoming ?: return
        core?.respondIncoming(req.requestId.toUInt(), decision)
        _ui.value = _ui.value.copy(incoming = null)
    }

    /**
     * 发送 SAF 选择的文件（content:// URI 复制到应用缓存后交给核心层，
     * Rust 层需要文件系统路径）。
     */
    fun sendFiles(deviceId: String, uris: List<Uri>) {
        val ctx = getApplication<Application>()
        viewModelScope.launch(Dispatchers.IO) {
            val paths = mutableListOf<String>()
            for (uri in uris) {
                runCatching {
                    val name = queryDisplayName(ctx, uri) ?: "file"
                    val dst = File(ctx.cacheDir, "outbox-$name")
                    ctx.contentResolver.openInputStream(uri)?.use { input ->
                        dst.outputStream().use { output -> input.copyTo(output) }
                    }
                    paths += dst.absolutePath
                }
            }
            if (paths.isEmpty()) {
                _ui.value = _ui.value.copy(toast = "无法读取所选文件")
                return@launch
            }
            runCatching { core?.sendFiles(deviceId, paths) }
                .onSuccess {
                    _ui.value = _ui.value.copy(toast = "发送完成")
                }
                .onFailure {
                    _ui.value = _ui.value.copy(toast = "发送失败：${it.message}")
                }
            refreshHistory()
        }
    }

    fun revokeDevice(deviceId: String) {
        viewModelScope.launch(Dispatchers.IO) {
            runCatching { core?.revokeDevice(deviceId) }
            refreshDevices()
        }
    }

    fun setRelay(url: String) {
        prefs.edit().putString("relay_url", url).apply()
        _ui.value = _ui.value.copy(toast = "Relay 配置已保存，重启应用后生效")
    }

    fun clearToast() {
        _ui.value = _ui.value.copy(toast = null)
    }

    private fun queryDisplayName(ctx: Context, uri: Uri): String? =
        ctx.contentResolver.query(uri, null, null, null, null)?.use { c ->
            if (c.moveToFirst()) {
                val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (idx >= 0) c.getString(idx) else null
            } else null
        }
}