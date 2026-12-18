package org.mywubi

import android.content.ClipData
import android.content.ClipboardManager
import android.os.Build
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.RadioButton
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.flow.first
import org.json.JSONObject
import java.io.File

internal fun npuReason(reason: String): String = when (reason.substringBefore(':')) {
    "HEXAGON_REQUIRES_GGUF" -> "骁龙 Hexagon 需要兼容的 GGUF 模型，已使用 CPU"
    "GGUF_CPU_ONLY" -> "当前 GGUF 适配器使用 CPU"
    "HEXAGON_LOAD" -> "Hexagon 驱动或模型加载失败，使用 CPU"
    "HEXAGON_ACCESS" -> "系统拒绝了应用的 Hexagon 驱动访问请求，使用 CPU"
    "HEXAGON_UNCONFIRMED" -> "未取得 Hexagon 运算记录，使用 CPU"
    "HEXAGON_EXECUTION" -> "Hexagon 预测失败，使用 CPU"
    "HEXAGON_TIMEOUT" -> "Hexagon 预测连续超时，使用 CPU"
    "PACKAGE_CPU_ONLY" -> "模型包仅声明 CPU，或沿用旧版清单"
    "NNAPI_UNAVAILABLE" -> "当前运行组件或系统加速设备不可用"
    "NO_CURRENT_VALIDATION" -> "尚无适用于当前模型和预算的验证结果"
    "BENCHMARK_GATE" -> "固定样例的候选或延迟未达到 CPU 对照要求"
    "PLACEMENT_GATE" -> "未确认全图使用 NPU"
    "NNAPI_TIMEOUT" -> "加速预测连续超时，已暂停使用此组合"
    "NNAPI_LOAD" -> "NNAPI 未能加载此模型，回退至 CPU"
    "NNAPI_EXECUTION", "NNAPI_PREDICT" -> "驱动执行失败，已保留 CPU 路径"
    else -> reason
}

internal object LastPredictionDevice {
    // Source and timing only. Keep typed words and test samples out of history.
    var activePath by mutableStateOf<String?>(null)
    var path by mutableStateOf<String?>(null)
    var entry by mutableStateOf<JSONObject?>(null)
        private set

    // Capture only the identity and the backend's execution report, never the request.
    fun record(model: JSONObject, outcome: String, execution: JSONObject? = null) {
        val current = JSONObject().put("id", model.getString("id")).put("version", model.getString("version"))
            .put("outcome", outcome).put("actual", execution?.opt("actual")).put("reason", execution?.opt("reason"))
        if (entry?.toString() != current.toString()) entry = current
    }

    fun summary(selection: JSONObject?): String {
        val last = entry?.takeIf { it.optString("id") == selection?.optString("id") &&
            it.optString("version") == selection?.optString("version") }
            ?: return "本次打开应用后尚无该模型的键盘预测记录"
        return listOfNotNull(last.opt("actual") as? String, last.opt("outcome") as? String,
            (last.opt("reason") as? String)?.let(::npuReason)).joinToString(" · ")
    }
}

private fun canSelectHexagon(context: android.content.Context, manifest: JSONObject?) =
    manifest?.optString("backend") == "LlamaCpp" && manifest.isNull("android_execution") &&
        Hexagon.supported() && File(context.applicationInfo.nativeLibraryDir, "libmywubi_hexagon_worker.so").isFile

internal fun androidPredictionDevice(device: String): String = when (device) {
    "auto", "hexagon" -> device
    else -> "cpu"
}

@Composable
internal fun PredictionDeviceChoice(model: SettingsModel, prediction: JSONObject) {
    val selection = prediction.getJSONObject("model")
    LaunchedEffect(selection.optString("id"), selection.optString("version")) {
        snapshotFlow { model.busy }.first { !it }
        model.ensureModelsLoaded()
    }
    val manifest = model.models.firstOrNull { it.optString("id") == selection.optString("id") &&
        it.optString("version") == selection.optString("version") }
    val hexagon = canSelectHexagon(LocalContext.current, manifest)
    PredictionDeviceOptions(model, prediction.optString("device", "cpu"), hexagon)
    Text("最近一次模型请求：${LastPredictionDevice.summary(selection)}")
    if (hexagon) Text("选择骁龙 NPU 并保存后，键盘会尝试用 CPU 和 NPU 一起预测。")
    if (prediction.optBoolean("enabled"))
        Text("模型最多等待 ${prediction.optInt("wait_ms", 200)} 毫秒。超时会回退到词典，可在「运行状态与性能」调整。")
    if (manifest?.optString("id") == "qwen25-words" &&
        (!prediction.optBoolean("enabled") || prediction.optString("loading") != "preload_keep" ||
            prediction.optInt("wait_ms") != 1000 || prediction.optInt("max_candidates") != 1)) {
        Text("试用 Qwen 会开启预测、提前加载模型，每次最多等 1 秒出 1 个词。保存设置后生效。")
        OutlinedButton(enabled = !model.busy, onClick = {
            model.changeSettings("prediction", "enabled" to true, "loading" to "preload_keep",
                "wait_ms" to 1000, "max_candidates" to 1)
        }) { Text("使用 Qwen 试用设置") }
    }
}

@Composable
internal fun PredictionDeviceOptions(model: SettingsModel, selected: String, hexagon: Boolean) {
    val current = androidPredictionDevice(selected)
    val options = buildList {
        add("自动" to "auto")
        add("仅 CPU" to "cpu")
        if (hexagon) add("骁龙 NPU（Hexagon）" to "hexagon")
    }
    fun choose(device: String) {
        model.changeSettings("prediction", "device" to device, "device_name" to "")
    }
    if (hexagon) {
        Text("预测设备")
        Column(Modifier.selectableGroup()) {
            for ((title, device) in options) {
                Row(Modifier.heightIn(min = 48.dp).selectable(current == device, enabled = !model.busy,
                    role = Role.RadioButton, onClick = { choose(device) }), verticalAlignment = Alignment.CenterVertically) {
                    RadioButton(selected = current == device, onClick = null, enabled = !model.busy)
                    Text(title)
                }
            }
        }
        return
    }
    val label = options.firstOrNull { it.second == current }?.first ?: "骁龙 NPU（当前未就绪）"
    TableChoice("预测设备", label, options, !model.busy, ::choose)
}

@Composable
internal fun PredictionDeviceSettings(model: SettingsModel, prediction: JSONObject) {
    val context = LocalContext.current
    val runtime by OnnxRuntime.status.collectAsState()
    var revision by remember { mutableIntStateOf(0) }
    val detection = remember(runtime, revision) { NpuDetection.cached(context, runtime) }
    val selection = prediction.optJSONObject("model")
    val name = selection?.let { "${it.getString("id")}--${it.getString("version")}" }
    val manifest = model.models.firstOrNull { "${it.getString("id")}--${it.getString("version")}" == name }
    LaunchedEffect(name) {
        if (name != null) {
            snapshotFlow { model.busy }.first { !it }
            model.ensureModelsLoaded()
        }
    }
    val task = when {
        name == null -> "词典预测"
        manifest == null -> "模型包待校验"
        manifest.optJSONObject("capabilities")?.optBoolean("proposes_words") == true -> "下一词生成"
        else -> "候选评分"
    }
    val compatibility = when {
        manifest == null -> task
        canSelectHexagon(context, manifest) -> "$task · 支持手动选择骁龙 Hexagon NPU"
        manifest.optString("backend") == "LlamaCpp" -> "$task · GGUF 使用 CPU"
        manifest.optJSONObject("android_execution")?.optString("provider") == "nnapi" -> "$task · 可验证 ONNX 图的 NNAPI 分配"
        else -> "$task · 使用 ONNX CPU"
    }
    val key = listOf(name, manifest?.opt("files"), prediction.optInt("threads"), prediction.optInt("wait_ms"),
        prediction.optInt("max_candidates"), runtime.name).joinToString("|")
    var sample by remember(key) { mutableStateOf<JSONObject?>(null) }
    val state = detection?.let {
        val devices = it.optJSONArray("devices")
        if (Hexagon.supported() && devices != null && (0 until devices.length()).none { i -> devices.getJSONObject(i).getInt("type") == 4 })
            "芯片内置 Hexagon NPU，NNAPI 未列出专用加速器"
        else NpuDetection.State.valueOf(it.getString("state")).label
    } ?: "尚未检测"
    val devices = detection?.optJSONArray("devices")
    val drivers = (0 until (devices?.length() ?: 0)).joinToString("\n") { i ->
        val d = devices!!.getJSONObject(i)
        "${d.getString("name")} · ${d.getString("driver")}"
    }
    val actual = LastPredictionDevice.summary(selection)
    val report = sample
    val reason = report?.opt("reason") as? String
    val hexagonResult = report?.optJSONObject("hexagon")?.let {
        val batches = report.optJSONObject("node_events")?.optLong("Hexagon DSP batches") ?: 0L
        val automatic = if (report.optBoolean("approved")) "自动模式可使用 NPU" else "自动模式使用 CPU"
        "Hexagon 完成 $batches 批运算，$automatic"
    }
    val error = detection?.optString("error").orEmpty()
    val chip = if (Build.VERSION.SDK_INT >= 31) Build.SOC_MODEL else Build.HARDWARE
    val diagnostics = listOf("${Build.MANUFACTURER} ${Build.MODEL} · $chip · Android ${Build.VERSION.RELEASE} (API ${Build.VERSION.SDK_INT})",
        "${NativeBridge.runtimeAbi()} · ONNX Runtime ${OnnxComponent.version} · ${runtime.label}", state, drivers, error,
        "模型 ${name ?: "词典"} · $compatibility", "预测开关 ${prediction.optBoolean("enabled")} · 设备设置 ${androidPredictionDevice(prediction.optString("device"))} · 最长等待 ${prediction.optInt("wait_ms", 200)} 毫秒", "最近一次键盘预测：$actual",
        report?.let { "固定样例：${it.optString("actual")} · ${it.optJSONObject("node_events") ?: ""}" }, hexagonResult, reason)
        .filterNot { it.isNullOrBlank() }.joinToString("\n")
    Column {
        Text("加速器检测：$state")
        if (drivers.isNotEmpty()) Text(drivers)
        OutlinedButton(enabled = !model.busy && runtime != OnnxRuntime.State.Checking, onClick = {
            model.work {
                NpuDetection.detect(context, runtime)
                val publish: () -> Unit = { revision++; sample = null }
                publish
            }
        }) { Text(if (detection == null) "检测加速器" else "重新检测加速器") }
        Text("${name ?: "仅词典"} · $compatibility")
        OutlinedButton(enabled = !model.busy && manifest != null && runtime != OnnxRuntime.State.Checking, onClick = {
            model.work {
                val found = NpuDetection.detect(context, runtime)
                val result = runCatching {
                    NpuValidation.run(context, File(model.store.configFile.parentFile, "models/$name"), prediction, found)
                }.getOrElse { JSONObject().put("actual", "执行设备未确认").put("reason", it.message ?: "VALIDATION_FAILED") }
                val publish: () -> Unit = { revision++; sample = result }
                publish
            }
        }) { Text("用固定样例验证模型") }
        report?.let {
            Text("固定样例执行设备：${it.optString("actual")}")
            hexagonResult?.let { summary -> Text(summary) }
            reason?.let { code -> Text(npuReason(code)) }
            val words = (it.optJSONObject("hexagon") ?: it.optJSONObject("nnapi") ?: it.optJSONObject("cpu"))?.optJSONArray("words")
            words?.optJSONArray(0)?.let { first -> Text("「北京」的预测：" + (0 until first.length()).joinToString("、") { n -> first.getString(n) }.ifEmpty { "无候选" }) }
        }
        var copied by remember(diagnostics) { mutableStateOf(false) }
        OutlinedButton(onClick = {
            context.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("MyWubi 预测诊断", diagnostics))
            copied = true
        }) { Text(if (copied) "已复制诊断信息" else "复制诊断信息") }
    }
}
