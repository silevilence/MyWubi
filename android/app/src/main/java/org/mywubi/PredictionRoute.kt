package org.mywubi

import android.os.SystemClock
import org.json.JSONObject

internal fun JSONObject.modelLabel(): String = "${optString("id")} @ ${optString("version")}"

internal fun predictionPath(config: JSONObject): String {
    val general = config.optJSONObject("prediction")
    return buildList {
        if (config.optJSONObject("personal")?.optBoolean("predict") == true) add("个人预测")
        if (general?.optBoolean("enabled") == true) {
            general.optJSONObject("model")?.let { add(it.modelLabel()) }
            add("词典")
        }
    }.joinToString(" → ").ifEmpty { "预测已关闭" }
}

/** The preview has its own native queues. It cannot consume or cancel keyboard work. */
internal class PredictionWorkers(private val preview: Boolean = false) {
    fun personal(op: String, vararg fields: Pair<String, Any?>): JSONObject {
        val request = JSONObject().put("op", op).put("preview", preview)
        fields.forEach { (key, value) -> request.put(key, value ?: JSONObject.NULL) }
        return JSONObject(NativeBridge.personalRuntime(request.toString().toByteArray()).toString(Charsets.UTF_8))
    }

    fun model(op: String, vararg fields: Pair<String, Any>): JSONObject {
        val request = JSONObject().put("op", op)
        fields.forEach { (key, value) -> request.put(key, value) }
        val bytes = request.toString().toByteArray()
        val result = if (preview) NativeBridge.previewInference(bytes) else NativeBridge.inference(bytes)
        return JSONObject(result.toString(Charsets.UTF_8))
    }

    fun invalidate() {
        runCatching { personal("Invalidate") }
        runCatching { model("Invalidate") }
    }
}

internal fun dictionaryMiss(config: JSONObject) =
    if (config.optInt("min_confidence") > 0) "词典 · 未命中或低于门槛" else "词典 · 未命中"

internal fun predictionWork(session: Long) =
    NativeBridge.objectCall("PredictionWork", "session" to session, "routed" to true)

internal data class PredictionOutcome(
    val source: String,
    val path: String,
    val personalVersion: String? = null,
    val modelOutcome: String? = null,
    val execution: JSONObject? = null
)

private fun failure(code: String?): String = when (code) {
    "Capability" -> "缺少上下文或不支持此任务"
    "MissingModel" -> "没有可用模型"
    "Load", "UnsupportedModel" -> "模型加载失败"
    "LowConfidence" -> "置信度不足"
    "Timeout" -> "超时"
    "Limit" -> "超过模型限制"
    "Empty", null -> "未命中"
    "Inference" -> "推理失败"
    "Proposals" -> "候选格式无效"
    "Cancelled" -> "已取消"
    else -> "未完成（$code）"
}

/** One acknowledged prefix, one deadline, one publication. Both the IME and
 * explicit samples drive this state machine without waiting on the UI thread. */
internal class PredictionRoute(
    private val session: Long,
    work: JSONObject,
    private val workers: PredictionWorkers
) {
    private val request = work.getJSONObject("request")
    private val key = request.getJSONObject("key")
    val identity = key.toString()
    private val config = work.getJSONObject("config")
    private val general = config.optBoolean("enabled")
    val model = config.optJSONObject("model")?.takeIf { general }
    private val budget = config.optInt("wait_ms", 200)
    private val steps = mutableListOf<String>()
    private val start = SystemClock.elapsedRealtime()
    private var personal = work.optJSONObject("personal")?.optBoolean("predict") == true
    private var submitted = false
    private var modelStart = start
    private var version: String? = null

    fun poll(work: JSONObject, pressure: Boolean, configured: Boolean): PredictionOutcome? {
        val expired = work.optBoolean("expired")
        if (pressure || expired) {
            val reason = if (pressure) "系统资源受限" else "超过 $budget 毫秒"
            if (personal) steps.add("个人预测 · $reason · ${SystemClock.elapsedRealtime() - start} ms")
            if (model != null && (personal || !submitted)) steps.add("模型 · $reason")
            workers.invalidate()
            return finish(null, reason)
        }

        if (personal) {
            val elapsed = SystemClock.elapsedRealtime() - start
            val result = runCatching {
                if (!submitted) {
                    workers.personal("Submit", "root" to work.getString("personal_root"),
                        "request" to request, "right" to work.opt("right"),
                        "minimum" to config.optInt("min_confidence"))
                    submitted = true
                }
                val reply = workers.personal("Poll", "key" to key)
                version = reply.opt("model_version") as? String
                reply.optJSONObject("value")
            }.getOrElse { JSONObject().put("Err", "Inference") }
            // Reserve the rest of the shared deadline for the general model.
            if (result == null && (model == null || elapsed < minOf(60, budget / 3))) return null
            val response = result?.optJSONObject("Ok")
            if ((response?.optJSONArray("words")?.length() ?: 0) > 0) {
                steps.add("个人预测 · 命中 · $elapsed ms")
                return finish(response, null)
            }
            if (result == null) runCatching { workers.personal("Invalidate") }
            val reason = when {
                result == null -> "超时"
                response != null && config.optInt("min_confidence") > 0 -> "未命中或低于门槛"
                else -> failure(result.opt("Err") as? String)
            }
            steps.add("个人预测 · $reason · $elapsed ms")
            personal = false
            submitted = false
            modelStart = SystemClock.elapsedRealtime()
        }
        if (model == null) return finish(null, null)
        if (!configured) return finish(null, "模型未就绪")
        val result = runCatching {
            if (!submitted) {
                check(workers.model("Submit", "request" to request).getBoolean("ok"))
                submitted = true
            }
            val reply = workers.model("Poll", "key" to key)
            check(reply.getBoolean("ok"))
            reply.optJSONObject("value")
        }.getOrElse { JSONObject().put("Err", "Inference") } ?: return null
        val response = result.optJSONObject("Ok")
        val execution = runCatching { workers.model("Execution").optJSONObject("value") }.getOrNull()
        val evidence = if (response != null) execution else execution?.let { JSONObject().put("reason", it.opt("reason")) }
        return finish(response, failure(result.opt("Err") as? String), evidence)
    }

    private fun finish(response: JSONObject?, error: String?, evidence: JSONObject? = null): PredictionOutcome {
        val reply = NativeBridge.objectCall("FinishPrediction", "session" to session, "key" to key,
            "response" to response, "personal" to personal)
        val source = reply.opt("source") as? String ?: "Stale"
        val expired = reply.optBoolean("expired")
        val outcome = when {
            source == "Stale" -> "输入位置已改变"
            expired -> "超过 $budget 毫秒"
            source == "Model" -> "已显示预测候选"
            else -> error
        }
        if (model != null && !personal && submitted) {
            val device = (evidence?.opt("actual") as? String)?.let { " · $it" }.orEmpty()
            val detail = if (source == "Model") "命中" else outcome
            steps.add("${model.optString("id")}$device · $detail · ${SystemClock.elapsedRealtime() - modelStart} ms")
        } else if (model != null && !personal && error != null && !expired) {
            if (steps.none { it.startsWith("模型 ·") }) steps.add("${model.optString("id")} · $error")
        }
        if (source == "Personal" && model != null) steps.add("已跳过通用模型")
        if (source == "Dictionary") steps.add("词典 · 命中")
        if (source == "Empty" && general) steps.add(dictionaryMiss(config))
        if (source == "Stale") steps.add("已取消")
        return PredictionOutcome(source, steps.joinToString(" → "),
            version.takeIf { source == "Personal" }, outcome.takeIf { !personal }, evidence)
    }
}
