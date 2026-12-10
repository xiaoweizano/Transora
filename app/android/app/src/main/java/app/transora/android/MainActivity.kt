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
import androidx.compose.foundation.layout.weight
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
        val deepLink = intent?.data?.toString()
        setContent {
            MaterialTheme {
                val vm: TransoraViewModel = viewModel()
                androidx.compose.runtime.LaunchedEffect(deepLink) {
                    deepLink?.let { vm.handleScannedText(it) }
                }
                TransoraApp(viewModel = vm)
            }
        }
    }

    override fun onNewIntent(intent: android.content.Intent) {
        super.onNewIntent(intent)
        // 单实例模式下新的深链（transora://…）
        intent.data?.let { handleExternalLink(it.toString()) }
    }

    private fun handleExternalLink(link: String) {
        // 简化：交给 ViewModel（通过全局单例状态）——此处记录，下次组合时提示
        pendingLink = link
    }

    companion object {
        /** 简化深链暂存（正式实现用 SingleLiveEvent/Flow）。 */
        @Volatile
        var pendingLink: String? = null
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

    // 处理 Activity.onNewIntent 暂存的深链
    androidx.compose.runtime.LaunchedEffect(Unit) {
        MainActivity.pendingLink?.let {
            viewModel.handleScannedText(it)
            MainActivity.pendingLink = null
        }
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
                Text(
                    "${p.fileName}：${p.doneBytes}/${p.totalBytes}",
                    style = MaterialTheme.typography.bodySmall,
                )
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
