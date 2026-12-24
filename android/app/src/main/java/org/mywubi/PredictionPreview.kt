package org.mywubi

import android.os.SystemClock
import org.json.JSONObject
import java.io.File

/** Sections are independent of localized headings and blank lines in a report. */
internal data class PreviewReport(val summary: String, val stages: String = "", val details: String = "") {
    override fun toString() = buildString {
        append(summary)
        if (stages.isNotBlank()) append("\n\n各阶段耗时\n").append(stages)
        if (details.isNotBlank()) append("\n\n单路与融合对照\n").append(details)
    }
}

/** Caller runs on the settings worker. No live session, editor, capture or saved config changes. */
internal object PredictionPreview {
    private fun duration(us: Long) = when {
        us == 0L -> "<1 µs"
        us < 1000 -> "$us µs"
        else -> "${us / 1000}.${us / 100 % 10} ms"
    }

    private fun JSONObject.time(key: String) = duration(getLong(key))

    private fun JSONObject.delivery(): String {
        val measured = keys().asSequence().filter { it.endsWith("_us") && it != "observed_us" }
            .sumOf { getLong(it) }
        return duration((getLong("observed_us") - measured).coerceAtLeast(0))
    }

    private fun StringBuilder.personalDetails(label: String, timing: JSONObject?) {
        timing?.let { t ->
            val hit = t.optBoolean("cached")
            appendLine()
            appendLine(when {
                hit -> "$label · 复用内存索引"
                t.optLong("load_us") > 0 -> "$label · 重新加载"
                else -> label
            })
            appendLine("排队 ${t.time("queue_us")}　版本检查 ${t.time("check_us")}")
            if (t.optLong("lock_us") > 0) appendLine("等待数据锁 ${t.time("lock_us")}")
            if (t.optLong("load_us") > 0) appendLine("模型加载 ${t.time("load_us")}")
            if (t.optLong("validate_us") > 0) appendLine("记录读取与校验 ${t.time("validate_us")}")
            if (t.optLong("index_us") > 0) appendLine("建立索引 ${t.time("index_us")}")
            if (hit || t.optLong("index_us") > 0) appendLine("查询与排序 ${t.time("lookup_us")}")
            appendLine("传递与轮询 ${t.delivery()}")
        }
    }

    private fun StringBuilder.details(outcome: PredictionOutcome?) {
        personalDetails("个人词频", outcome?.personalTiming)
        personalDetails("轻量网络", outcome?.neuralTiming)
        outcome?.modelTiming?.let { t ->
            appendLine()
            appendLine("通用模型")
            appendLine("排队 ${t.time("queue_us")}")
            if (t.optLong("load_us") > 0) appendLine("模型加载 ${t.time("load_us")}")
            if (t.optLong("warmup_us") > 0) appendLine("预热 ${t.time("warmup_us")}")
            if (t.optLong("inference_us") > 0) appendLine("推理与筛选 ${t.time("inference_us")}")
            appendLine("传递与轮询 ${t.delivery()}")
        }
    }

    fun run(file: File, config: JSONObject, prefix: String, right: String, limited: Boolean): String =
        sample(file, config, prefix, right, limited).toString()

    @Synchronized
    fun sample(file: File, config: JSONObject, prefix: String, right: String, limited: Boolean): PreviewReport {
        val start = SystemClock.elapsedRealtimeNanos()
        val general = config.getJSONObject("prediction")
        val hasModel = general.optBoolean("enabled") && !general.isNull("model")
        val workers = PredictionWorkers(preview = true)
        val preload = hasModel && !limited && general.optString("loading") == "preload_keep"
        try {
            var configurationUs: Long? = null
            val ready by lazy(LazyThreadSafetyMode.NONE) {
                val before = SystemClock.elapsedRealtimeNanos()
                runCatching {
                    workers.model("Configure", "root" to File(file.parentFile, "models").absolutePath,
                        "config" to general.forRecall()).getBoolean("ok")
                }.getOrDefault(false).also {
                    configurationUs = (SystemClock.elapsedRealtimeNanos() - before) / 1000
                }
            }
            val prepare = preload && ready
            val configuredAt = SystemClock.elapsedRealtimeNanos()
            var preparation = ""
            if (prepare) {
                var phase: Any?
                do {
                    phase = workers.model("Status").opt("value")
                    if (phase == "Ready" || phase is JSONObject) break
                    Thread.sleep(16)
                } while (SystemClock.elapsedRealtimeNanos() - configuredAt < 30_000_000_000L)
                val status = when (phase) {
                    "Ready" -> "完成"
                    is JSONObject -> "失败"
                    else -> "超时"
                }
                preparation = "模型预加载$status ${duration((SystemClock.elapsedRealtimeNanos() - configuredAt) / 1000)}\n"
            }
            val setup = SystemClock.elapsedRealtimeNanos()
            val sample = NativeBridge.objectCall("PredictionPreview", "path" to file.path,
                "config" to config, "prefix" to prefix, "right" to right)
            NativeHandle(sample.getLong("handle")).use { owner ->
                val session = owner.value
                val begin = SystemClock.elapsedRealtimeNanos()
                var work = predictionWork(session)
                val requested = SystemClock.elapsedRealtimeNanos()
                val outcome = if (work.isNull("request")) null else {
                    val route = PredictionRoute(session, work, workers, diagnostics = true)
                    var result: PredictionOutcome?
                    do {
                        val configured = hasModel && !limited && !work.optBoolean("expired") &&
                            work.requestsGeneral() && ready
                        result = route.poll(work, limited, configured)
                        if (result == null) {
                            Thread.sleep(route.nextPollMs)
                            work = predictionWork(session)
                        }
                    } while (result == null)
                    result
                }
                val resolved = SystemClock.elapsedRealtimeNanos()
                val list = NativeBridge.objectCall("Candidates", "session" to session,
                    "offset" to 0, "count" to 64).getJSONArray("candidates")
                val words = (0 until list.length()).joinToString("、") { list.getJSONObject(it).getString("text") }
                val path = outcome?.path ?: if (words.isEmpty()) dictionaryMiss(general) else "词典 · 命中"
                val end = SystemClock.elapsedRealtimeNanos()
                val recall = sample.getLong("recall_us")
                val predictionUs = (end - begin) / 1000 + recall
                val setupUs = ((begin - setup) / 1000 - recall).coerceAtLeast(0)
                val report = outcome?.report
                val lanes = report?.optJSONArray("lanes")
                val parallel = (0 until (lanes?.length() ?: 0)).count { lanes?.optJSONObject(it)?.optString("lane") != "Dictionary" }
                val summary = buildString {
                    appendLine("候选　${words.ifEmpty { "无" }}")
                    appendLine(path.replace(" ∥ ", "\n").replace(" → ", "\n→ "))
                    if (parallel > 0 && report != null) appendLine("等待结果 ${report.time("wait_us")}")
                    appendLine("预测 ${duration(predictionUs)}　总计 ${duration((end - start) / 1000)}")
                }.trimEnd()
                val stages = buildString {
                    configurationUs?.let { appendLine("模型配置 ${duration(it)}") }
                    append(preparation)
                    appendLine("准备测试环境 ${duration(setupUs)}")
                    appendLine("词典初次召回 ${duration(recall)}")
                    appendLine("准备预测请求 ${duration((requested - begin) / 1000)}")
                    if (outcome != null) appendLine("结果校验与回退 ${duration(outcome.finishUs)}")
                    appendLine("读取候选 ${duration((end - resolved) / 1000)}")
                    details(outcome)
                    if (outcome != null) {
                        appendLine()
                        if (parallel > 1) appendLine(if (outcome.modelOutcome != null) "通用模型按需参与，所有来源共用等待时限。" else "两条个人路径同时运行，耗时不相加。")
                        append("预测用时包含等待结果的时间，分项仅列已完成的步骤。")
                    }
                }.trimEnd()
                return PreviewReport(summary, stages, report?.optString("details").orEmpty())
            }
        } finally {
            workers.invalidate()
            runCatching { workers.personal("Close") }
            if (hasModel) runCatching { workers.model("Close") }
        }
    }
}
