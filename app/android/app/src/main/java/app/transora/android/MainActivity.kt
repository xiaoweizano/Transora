package app.transora.android

import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.unit.dp
import com.google.zxing.BarcodeFormat
import com.google.zxing.EncodeHintType
import com.google.zxing.qrcode.QRCodeWriter
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import androidx.lifecycle.viewmodel.compose.viewModel

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // 冷启动深链：ViewModel 可能尚未创建，投递到总线（pending 暂存）
        intent?.data?.toString()?.let { DeepLinkBus.post(it) }
        setContent {
            MaterialTheme {
                val vm: TransoraViewModel = viewModel()
                TransoraApp(viewModel = vm)
            }
        }
    }

    override fun onNewIntent(intent: android.content.Intent) {
        super.onNewIntent(intent)
        // 单实例模式：新的深链投递到总线，由 ViewModel 订阅消费
        intent.data?.let { DeepLinkBus.post(it.toString()) }
    }
}

@Composable
fun TransoraApp(viewModel: TransoraViewModel = viewModel()) {
    val ui by viewModel.ui.collectAsState()

    var selectedDevice by remember { mutableStateOf<String?>(null) }
    var showPair by remember { mutableStateOf(false) }
    var pairDeviceId by remember { mutableStateOf("") }
    var pairCode by remember { mutableStateOf("") }
    var relayInput by remember { mutableStateOf(ui.relayUrl) }
    var controlUrlInput by remember { mutableStateOf(ui.controlUrl) }
    var controlTokenInput by remember { mutableStateOf("") }

    val filePicker = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenMultipleDocuments()
    ) { uris: List<Uri> ->
        val target = selectedDevice ?: run {
            viewModel.clearToast()
            return@rememberLauncherForActivityResult
        }
        if (uris.isNotEmpty()) viewModel.sendFiles(target, uris)
    }

    val scanLauncher = rememberLauncherForActivityResult(ScanContract()) { result ->
        result.contents?.let { viewModel.handleScannedText(it) }
    }

    Scaffold { padding ->
        Column(
            modifier = Modifier
                .padding(padding)
                .padding(16.dp)
                .fillMaxWidth()
        ) {
            // 身份
            Text("Transora", style = MaterialTheme.typography.headlineMedium)
            ui.identity?.let {
                Text("本机：${it.displayName}", style = MaterialTheme.typography.bodyMedium)
                Text(
                    "指纹 ${it.fingerprint.take(20)}…",
                    style = MaterialTheme.typography.bodySmall,
                )
            }
            Spacer(Modifier.height(12.dp))

            // 操作行
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(onClick = { viewModel.startPairing() }) { Text("显示配对码") }
                OutlinedButton(
                    onClick = {
                        scanLauncher.launch(
                            ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                        )
                    },
                ) { Text("扫码配对") }
                OutlinedButton(
                    onClick = { filePicker.launch(arrayOf("*/*")) },
                    enabled = selectedDevice != null,
                ) { Text("发送文件") }
            }

            ui.pairingCode?.let { code ->
                Spacer(Modifier.height(8.dp))
                Card {
                    Column(Modifier.padding(12.dp)) {
                        Text("配对码：$code", style = MaterialTheme.typography.titleMedium)
                        ui.pairQrPayload?.let { payload ->
                            QrImage(payload, sizeDp = 180)
                        }
                        Text("120 秒内有效；对方可扫码或手动输入设备 ID + 配对码", style = MaterialTheme.typography.bodySmall)
                    }
                }
            }

            Spacer(Modifier.height(12.dp))
            Text("设备", style = MaterialTheme.typography.titleMedium)
            LazyColumn(modifier = Modifier.weight(1f)) {
                items(ui.devices) { d ->
                    Card(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(vertical = 4.dp)
                    ) {
                        Column(Modifier.padding(12.dp)) {
                            Text(
                                "${d.displayName}${if (d.online) " · 在线" else ""}",
                                style = MaterialTheme.typography.titleSmall,
                            )
                            Text(
                                "${d.platform ?: "?"} · ${if (d.trusted) "已配对" else "未配对"}",
                                style = MaterialTheme.typography.bodySmall,
                            )
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                TextButton(onClick = { selectedDevice = d.deviceId }) {
                                    Text(if (selectedDevice == d.deviceId) "已选中 ✓" else "选中")
                                }
                                if (!d.trusted) {
                                    TextButton(onClick = {
                                        pairDeviceId = d.deviceId
                                        showPair = true
                                    }) { Text("配对") }
                                } else {
                                    TextButton(onClick = { viewModel.revokeDevice(d.deviceId) }) {
                                        Text("撤销")
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // 进度
            ui.progress?.let { p ->
                Spacer(Modifier.height(8.dp))
                Row(
                    verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        "${p.fileName}：${p.doneBytes}/${p.totalBytes}",
                        style = MaterialTheme.typography.bodySmall,
                    )
                    TextButton(onClick = { viewModel.cancelTransfer(p.taskId) }) { Text("取消") }
                }
            }

            // toast
            ui.toast?.let {
                Spacer(Modifier.height(8.dp))
                Text(it, style = MaterialTheme.typography.bodySmall)
            }

            Spacer(Modifier.height(8.dp))
            OutlinedTextField(
                value = relayInput,
                onValueChange = { relayInput = it },
                label = { Text("Relay 地址（可选，浏览器/跨网需要）") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            TextButton(onClick = { viewModel.setRelay(relayInput) }) { Text("保存 Relay") }

            // 企业策略（V2.0）：纳管状态与摘要（只读；策略优先于个人设置）
            Spacer(Modifier.height(8.dp))
            if (ui.policyManaged) {
                Text("企业策略：已纳管（强制生效）", style = MaterialTheme.typography.bodySmall)
                Text(ui.policySummary, style = MaterialTheme.typography.bodySmall)
                if (ui.policyGroups.isNotEmpty()) {
                    Text("所属分组：${ui.policyGroups.joinToString(", ")}", style = MaterialTheme.typography.bodySmall)
                }
                if (ui.policyLastRefresh > 0) {
                    val ts = java.text.SimpleDateFormat("yyyy-MM-dd HH:mm", java.util.Locale.getDefault())
                        .format(java.util.Date(ui.policyLastRefresh * 1000))
                    val scope = when (ui.policyScope) {
                        "device" -> "设备级"
                        "group" -> "分组级"
                        "org" -> "组织级"
                        else -> null
                    }
                    Text(
                        "上次拉取：$ts" + (scope?.let { " · 来源：$it" } ?: ""),
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
            } else {
                Text("企业策略：未纳管（不受企业策略限制）", style = MaterialTheme.typography.bodySmall)
            }
            // 企业控制面配置（V2.0）：地址 + 设备 token → 拉取策略并启用审计上报
            OutlinedTextField(
                value = controlUrlInput,
                onValueChange = { controlUrlInput = it },
                label = { Text("控制面地址（可选，如 http://control.example.com:8800）") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            OutlinedTextField(
                value = controlTokenInput,
                onValueChange = { controlTokenInput = it },
                label = { Text("设备 token（用后保存到本机，用于策略刷新与审计）") },
                singleLine = true,
                visualTransformation = androidx.compose.ui.text.input.PasswordVisualTransformation(),
                modifier = Modifier.fillMaxWidth(),
            )
            TextButton(onClick = {
                if (controlUrlInput.isNotBlank() && controlTokenInput.isNotBlank()) {
                    viewModel.refreshPolicyFromServer(controlUrlInput, controlTokenInput)
                    controlTokenInput = ""
                }
            }) { Text("拉取企业策略") }
        }
    }

    // 接收确认弹窗（不静默接收）
    ui.incoming?.let { req ->
        AlertDialog(
            onDismissRequest = { viewModel.respondIncoming(0u) },
            title = { Text("收到传输请求") },
            text = {
                Column {
                    Text("来自：${req.remoteDeviceId.take(16)}…")
                    Text("文件数：${req.fileCount}，共 ${req.totalBytes} 字节")
                    if (req.resumedBytes > 0) {
                        Text("检测到未完成传输（已收 ${req.resumedBytes} 字节），接受后续传")
                    }
                    if (req.conflicts.isNotEmpty()) {
                        Text("将覆盖 ${req.conflicts.size} 个已有文件")
                    }
                }
            },
            confirmButton = {
                Button(onClick = { viewModel.respondIncoming(1u) }) { Text("覆盖接受") }
            },
            dismissButton = {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (req.conflicts.isNotEmpty()) {
                        TextButton(onClick = { viewModel.respondIncoming(2u) }) {
                            Text("重命名接受")
                        }
                    }
                    TextButton(onClick = { viewModel.respondIncoming(0u) }) { Text("拒绝") }
                }
            },
        )
    }

    // 配对码输入弹窗
    if (showPair) {
        AlertDialog(
            onDismissRequest = { showPair = false },
            title = { Text("输入对方配对码") },
            text = {
                Column {
                    Text("设备：${pairDeviceId.take(16)}…")
                    OutlinedTextField(
                        value = pairCode,
                        onValueChange = { pairCode = it.filter(Char::isDigit).take(6) },
                        label = { Text("6 位配对码") },
                        singleLine = true,
                    )
                }
            },
            confirmButton = {
                Button(onClick = {
                    viewModel.pairWith(pairDeviceId, pairCode)
                    showPair = false
                    pairCode = ""
                }) { Text("连接配对") }
            },
            dismissButton = {
                TextButton(onClick = { showPair = false }) { Text("取消") }
            },
        )
    }
}

/** 生成并显示配对二维码（ZXing）。 */
@Composable
fun QrImage(content: String, sizeDp: Int = 180) {
    val bitmap = remember(content) { generateQrBitmap(content) }
    bitmap?.let {
        Image(
            bitmap = it.asImageBitmap(),
            contentDescription = "配对二维码",
            modifier = Modifier.size(sizeDp.dp),
        )
    }
}

private fun generateQrBitmap(content: String, size: Int = 512): Bitmap? = runCatching {
    val hints = mapOf(EncodeHintType.MARGIN to 1)
    val matrix = QRCodeWriter().encode(content, BarcodeFormat.QR_CODE, size, size, hints)
    val bmp = Bitmap.createBitmap(size, size, Bitmap.Config.RGB_565)
    for (x in 0 until size) {
        for (y in 0 until size) {
            bmp.setPixel(x, y, if (matrix[x, y]) Color.BLACK else Color.WHITE)
        }
    }
    bmp
}.getOrNull()
