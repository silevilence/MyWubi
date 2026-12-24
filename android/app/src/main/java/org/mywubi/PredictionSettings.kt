package org.mywubi

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.text.input.PlatformImeOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import org.json.JSONObject
import kotlin.math.roundToInt

internal const val PREDICTION_SAMPLE_FIELD = "org.mywubi.predictionSample"

@Composable
internal fun PredictionSettings(model: SettingsModel, config: JSONObject, general: JSONObject) {
    val personal = config.optJSONObject("personal")?.optBoolean("predict") == true
    val enabled = general.optBoolean("enabled")
    val selected = general.optJSONObject("model")
    val count = general.optInt("display_limit").takeIf { it > 0 }
        ?: config.getJSONObject("basic").optInt("candidate_count", 5)
    val confidence = general.optInt("min_confidence")
    val path = predictionPath(config)

    Card(Modifier.fillMaxWidth(), colors = CardDefaults.cardColors(
        containerColor = MaterialTheme.colorScheme.secondaryContainer)) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(if (model.dirty) "草稿 · 保存后生效" else "已保存的预测方式",
                style = MaterialTheme.typography.labelLarge)
            Text(path, style = MaterialTheme.typography.titleMedium)
            if (model.dirty) Text("已保存　${model.savedPredictionPath}")
            val active = LastPredictionDevice.activePath
            if (active != null && active != model.savedPredictionPath)
                Text("键盘仍在使用　$active")
            if (enabled || personal) {
                Text("最多 $count 个词　·　" + if (confidence == 0) "不额外筛选" else "最低置信度 $confidence")
            }
            HorizontalDivider()
            Text("最近一次键盘预测", style = MaterialTheme.typography.labelLarge)
            Text(LastPredictionDevice.path ?: "本次启动后暂无记录", style = MaterialTheme.typography.bodyMedium)
        }
    }
    SettingToggle("个人预测", personal, !model.busy) { model.change("personal", "predict", it) }
    if (personal) {
        val mode = config.getJSONObject("personal").optString("prediction_mode", "ngram")
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            listOf("ngram" to "个人词频", "neural" to "轻量网络", "both" to "两路融合").forEach { (key, label) ->
                FilterChip(
                    selected = key == mode, enabled = !model.busy,
                    onClick = { model.change("personal", "prediction_mode", key) },
                    label = { Text(label) }, modifier = Modifier.weight(1f)
                )
            }
        }
        LaunchedEffect(Unit) { model.refreshPersonalReadiness() }
        Text(model.personalReadiness.ifBlank { "正在读取个人模型状态…" },
            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.primary)
        if (mode != "ngram") {
            Text("训练轻量网络需要开启后台学习，保存设置后更新个人模型。", style = MaterialTheme.typography.bodySmall)
            if (mode == "neural") Text("仅用轻量网络时，网络未就绪就没有个人候选。想保留个人词频，请选「两路融合」。")
        }
    }
    SettingToggle("通用预测（含词典）", enabled, !model.busy) { model.change("prediction", "enabled", it) }
    Text(when {
        personal && enabled && selected != null -> "个人预测和通用模型同时运行。相同的词合并计分，按综合得分排序。都没有合适的词时再查词典。"
        personal && enabled -> "先查个人习惯。没有合适的词时，按上方顺序继续。"
        personal -> "只查个人习惯。未学到相关用法时，候选栏会留空。"
        enabled -> "上屏后按顺序预测。空格选第一项，继续打码会收起预测。"
        else -> "打开任意一项即可测试。个人数据收集和学习仍由你单独控制。"
    }, style = MaterialTheme.typography.bodyMedium)

    PredictionSample(model, personal, personal || enabled)
    SettingsDisclosure("候选筛选") {
        var draftCount by remember(count) { mutableIntStateOf(count) }
        var draftConfidence by remember(confidence) { mutableIntStateOf(confidence) }
        val followsKeyboard = general.optInt("display_limit") == 0
        Text("最多显示 $draftCount 个预测词" + if (followsKeyboard && draftCount == count) "（跟随普通候选数）" else "")
        Slider(modifier = Modifier.semantics { contentDescription = "预测词数量上限" },
            value = draftCount.toFloat(), onValueChange = { draftCount = it.roundToInt() },
            onValueChangeFinished = { if (draftCount != count) model.change("prediction", "display_limit", draftCount) },
            steps = 8, valueRange = 1f..10f, enabled = !model.busy)
        if (!followsKeyboard) TextButton(enabled = !model.busy, onClick = {
            model.change("prediction", "display_limit", 0)
        }) { Text("恢复跟随普通候选数") }
        Text("最低置信度　" + if (draftConfidence == 0) "关闭" else "$draftConfidence / 100")
        Slider(modifier = Modifier.semantics { contentDescription = "预测最低置信度" },
            value = draftConfidence.toFloat(), onValueChange = { draftConfidence = it.roundToInt() },
            onValueChangeFinished = { if (draftConfidence != confidence) model.change("prediction", "min_confidence", draftConfidence) },
            steps = 99, valueRange = 0f..100f, enabled = !model.busy)
        Text("先过滤低分词，再限制数量。门槛越高，显示越少。设为 0 时不额外筛选。")
        Text("同一个词被多路推荐时会加分。最低置信度按合并后的得分筛选，词典回退按匹配权重筛选。得分不代表正确率。",
            style = MaterialTheme.typography.bodySmall)
        if (enabled && selected != null && draftConfidence > 0) {
            Text("仅由通用模型推荐的词得分较低。想保留这些词，建议先设为 0。")
        }
    }
    PersonalSettings(model, config)
    HorizontalDivider()
    Text("通用预测来源", style = MaterialTheme.typography.titleMedium)
    Text(when {
        selected == null -> "词典 · 无需下载"
        enabled -> "${selected.modelLabel()} → 词典"
        else -> "已选 ${selected.modelLabel()}，通用预测已关闭"
    })
    if (selected != null) {
        if (enabled) Text("模型每次最多处理 ${general.optInt("max_candidates", 16)} 个候选，可在「运行状态与性能」调整。")
        PredictionDeviceChoice(model, general)
        if (model.modelsLoaded && model.models.none { it.modelLabel() == selected.modelLabel() })
            Text("找不到已选模型或校验失败，通用预测将使用词典。", color = MaterialTheme.colorScheme.error)
    }
    OutlinedButton(enabled = !model.busy, onClick = {
        model.changeSettings("prediction", "model" to JSONObject.NULL, "enabled" to true)
    }) { Text("选用词典预测") }
    Text("选择模型请打开「预测模型与资源 → 导入与选择模型」。", style = MaterialTheme.typography.bodySmall)
}

@Composable
private fun PredictionSample(model: SettingsModel, personal: Boolean, enabled: Boolean) {
    val focus = LocalFocusManager.current
    val keyboard = KeyboardOptions(platformImeOptions = PlatformImeOptions(privateImeOptions = PREDICTION_SAMPLE_FIELD))
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        OutlinedTextField(value = model.samplePrefix, onValueChange = {
            if (it.codePointCount(0, it.length) <= 256) {
                model.samplePrefix = it
                model.clearPredictionReport()
            }
        }, keyboardOptions = keyboard, label = { Text("光标前的文字") }, singleLine = true, enabled = !model.busy,
            modifier = Modifier.fillMaxWidth())
        if (personal) OutlinedTextField(value = model.sampleRight, onValueChange = {
            if (it.codePointCount(0, it.length) <= 256) {
                model.sampleRight = it
                model.clearPredictionReport()
            }
        }, keyboardOptions = keyboard, label = { Text("光标后的文字（可留空）") }, singleLine = true,
            enabled = !model.busy, modifier = Modifier.fillMaxWidth())
        Button(enabled = enabled && !model.busy && model.samplePrefix.isNotBlank(),
            onClick = {
                focus.clearFocus()
                model.previewPrediction(model.samplePrefix, if (personal) model.sampleRight else "")
            }) { Text(if (model.previewRunning) "正在测试…" else "测试预测") }
        Text("按页面上的设置测试，未保存也能试。测试不会修改键盘配置。",
            style = MaterialTheme.typography.bodySmall)
        if (model.predictionReport.isNotEmpty()) {
            OutlinedCard(Modifier.fillMaxWidth()) {
                val report = model.predictionReport
                val summary = report.substringBefore("\n\n各阶段耗时\n")
                val stages = report.substringAfter("\n\n各阶段耗时\n", "")
                val details = stages.substringBefore("\n\n单路与融合对照\n")
                val ranking = stages.substringAfter("\n\n单路与融合对照\n", "")
                Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(summary, Modifier.semantics { liveRegion = LiveRegionMode.Polite })
                    if (details.isNotBlank()) {
                        HorizontalDivider()
                        Text("各阶段耗时", style = MaterialTheme.typography.titleSmall)
                        Text(details, style = MaterialTheme.typography.bodyMedium)
                    }
                    if (ranking.isNotBlank()) {
                        SettingsDisclosure("单路与融合对照") {
                            Text("各路先按原名次列出，分数为该路对合并结果的贡献。", style = MaterialTheme.typography.bodySmall)
                            ranking.lineSequence().forEach { line ->
                                Text(line, style = if (line == "最终排名") MaterialTheme.typography.titleSmall
                                    else MaterialTheme.typography.bodyMedium)
                            }
                        }
                    }
                }
            }
        }
    }
}
