package org.mywubi

import android.os.SystemClock
import org.json.JSONObject
import java.io.File

/** Caller runs on the settings worker. No live session, editor, capture or saved config changes. */
internal object PredictionPreview {
    @Synchronized
    fun run(file: File, config: JSONObject, prefix: String, right: String, limited: Boolean): String {
        val start = SystemClock.elapsedRealtime()
        val general = config.getJSONObject("prediction")
        val hasModel = general.optBoolean("enabled") && !general.isNull("model")
        val workers = PredictionWorkers(preview = true)
        val preload = hasModel && !limited && general.optString("loading") == "preload_keep"
        try {
            val ready = hasModel && !limited && runCatching {
                workers.model("Configure", "root" to File(file.parentFile, "models").absolutePath,
                    "config" to general).getBoolean("ok")
            }.getOrDefault(false)
            var preparation = ""
            if (preload && ready) {
                var phase: Any?
                do {
                    phase = workers.model("Status").opt("value")
                    if (phase == "Ready" || phase is JSONObject) break
                    Thread.sleep(16)
                } while (SystemClock.elapsedRealtime() - start < 30_000)
                val status = when (phase) {
                    "Ready" -> "完成"
                    is JSONObject -> "失败"
                    else -> "超时"
                }
                preparation = "模型预加载$status ${SystemClock.elapsedRealtime() - start} ms\n"
            }
            val sample = NativeBridge.objectCall("PredictionPreview", "path" to file.path,
                "config" to config, "prefix" to prefix, "right" to right)
            NativeHandle(sample.getLong("handle")).use { owner ->
                val session = owner.value
                val begin = SystemClock.elapsedRealtime()
                var work = predictionWork(session)
                val outcome = if (work.isNull("request")) null else {
                    val route = PredictionRoute(session, work, workers)
                    var result: PredictionOutcome?
                    do {
                        result = route.poll(work, limited, ready)
                        if (result == null) {
                            Thread.sleep(16)
                            work = predictionWork(session)
                        }
                    } while (result == null)
                    result
                }
                val list = NativeBridge.objectCall("Candidates", "session" to session,
                    "offset" to 0, "count" to 64).getJSONArray("candidates")
                val words = (0 until list.length()).joinToString("、") { list.getJSONObject(it).getString("text") }
                val path = outcome?.path ?: if (words.isEmpty()) dictionaryMiss(general) else "词典 · 命中"
                val end = SystemClock.elapsedRealtime()
                val recall = sample.getLong("recall_us")
                val duration = (end - begin) + recall / 1000
                val timing = if (duration == 0L) "不到 1 ms" else "$duration ms"
                return "候选　${words.ifEmpty { "无" }}\n$path\n" +
                    "预测 $timing（初次召回 $recall µs）\n" +
                    "${preparation}总计 ${end - start} ms（含准备时间）"
            }
        } finally {
            workers.invalidate()
            if (hasModel) runCatching { workers.model("Close") }
        }
    }
}
