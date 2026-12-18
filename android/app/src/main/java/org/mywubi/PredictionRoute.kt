package org.mywubi

import android.os.SystemClock
import org.json.JSONObject

internal fun JSONObject.modelLabel(): String = "${optString("id")} @ ${optString("version")}"

internal fun predictionPath(config: JSONObject): String {
    val general = config.optJSONObject("prediction")
    val personal = config.optJSONObject("personal")?.optBoolean("predict") == true
    if (personal && general?.optBoolean("enabled") == true) {
        general.optJSONObject("model")?.let { return "个人预测 + ${it.modelLabel()}（并行） → 词典" }
    }
    return buildList {
        if (personal) add("个人预测")
        if (general?.optBoolean("enabled") == true) {
            general.optJSONObject("model")?.let { add(it.modelLabel()) }
            add("词典")
        }
    }.joinToString(" → ").ifEmpty { "预测已关闭" }
}

internal interface PredictionBackend {
    fun personal(op: String, vararg fields: Pair<String, Any?>): JSONObject
    fun model(op: String, vararg fields: Pair<String, Any>): JSONObject
    fun invalidate() {
        runCatching { personal("Invalidate") }
        runCatching { model("Invalidate") }
    }
}

/** The preview has its own native queues. It cannot consume or cancel keyboard work. */
internal class PredictionWorkers(private val preview: Boolean = false) : PredictionBackend {
    override fun personal(op: String, vararg fields: Pair<String, Any?>): JSONObject {
        val request = JSONObject().put("op", op).put("preview", preview)
        fields.forEach { (key, value) -> request.put(key, value ?: JSONObject.NULL) }
        return JSONObject(NativeBridge.personalRuntime(request.toString().toByteArray()).toString(Charsets.UTF_8))
    }

    override fun model(op: String, vararg fields: Pair<String, Any>): JSONObject {
        val request = JSONObject().put("op", op)
        fields.forEach { (key, value) -> request.put(key, value) }
        val bytes = request.toString().toByteArray()
        val result = if (preview) NativeBridge.previewInference(bytes) else NativeBridge.inference(bytes)
        return JSONObject(result.toString(Charsets.UTF_8))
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
    val execution: JSONObject? = null,
    val personalTiming: JSONObject? = null,
    val modelTiming: JSONObject? = null,
    val finishUs: Long = 0
)

private fun failure(code: String?): String = when (code) {
    "Capability" -> "缺少上下文或不支持此任务"
    "MissingModel" -> "没有可用模型"
    "Load", "UnsupportedModel" -> "模型加载失败"
    "LowConfidence" -> "置信度不足"
    "Timeout" -> "超时"
    "Uncalibrated" -> "缺少模型门槛"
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
    private val workers: PredictionBackend
) {
    private val request = work.getJSONObject("request")
    private val key = request.getJSONObject("key")
    val identity = key.toString()
    private val config = work.getJSONObject("config")
    private val general = config.optBoolean("enabled")
    val model = config.optJSONObject("model")?.takeIf { general }
    private val budget = config.optInt("wait_ms", 200)
    private val start = SystemClock.elapsedRealtime()
    private val personal = work.optJSONObject("personal")?.optBoolean("predict") == true
    private var started = false
    private var personalStartNs = 0L
    private var modelStartNs = 0L
    var nextPollMs = POLL_MS
        private set
    private var version: String? = null
    private var personalAnswer: Answer? = null
    private var modelAnswer: Answer? = null
    private var execution: JSONObject? = null

    private data class Answer(
        val response: JSONObject?,
        val reason: String,
        val elapsed: Long,
        val timing: JSONObject? = null
    )

    private fun elapsed() = SystemClock.elapsedRealtime() - start
    private fun unavailable(reason: String) = Answer(null, reason, elapsed())

    // Submit both jobs before polling either queue, even on a warm personal hit.
    private fun submit(work: JSONObject, configured: Boolean) {
        started = true
        if (personal) runCatching {
            personalStartNs = SystemClock.elapsedRealtimeNanos()
            check(workers.personal("Submit", "root" to work.getString("personal_root"),
                "request" to request, "right" to work.opt("right"),
                "minimum" to config.optInt("min_confidence")).getBoolean("ok"))
        }.onFailure { personalAnswer = unavailable("提交失败") }
        if (model != null) {
            if (!configured) modelAnswer = unavailable("模型未就绪")
            else runCatching {
                modelStartNs = SystemClock.elapsedRealtimeNanos()
                check(workers.model("Submit", "request" to request).getBoolean("ok"))
            }.onFailure { modelAnswer = unavailable("提交失败") }
        }
    }

    private fun JSONObject.timingSince(startNs: Long) = optJSONObject("timing")?.apply {
        put("observed_us", (SystemClock.elapsedRealtimeNanos() - startNs) / 1000)
    }

    private fun pollPersonal(): Answer? {
        val reply = workers.personal("Poll", "key" to key)
        check(reply.getBoolean("ok"))
        val result = reply.optJSONObject("value") ?: return null
        version = reply.opt("model_version") as? String
        val response = result.optJSONObject("Ok")
        val words = response?.optJSONArray("words")?.length() ?: 0
        val reason = when {
            words > 0 -> "命中"
            response != null && config.optInt("min_confidence") > 0 -> "未命中或低于门槛"
            else -> failure(result.opt("Err") as? String)
        }
        return Answer(response?.takeIf { words > 0 }, reason, elapsed(), reply.timingSince(personalStartNs))
    }

    private fun pollModel(): Answer? {
        val reply = workers.model("PollTimed", "key" to key)
        check(reply.getBoolean("ok"))
        val done = reply.optJSONObject("value") ?: return null
        val result = done.getJSONObject("result")
        val response = result.optJSONObject("Ok")
        val info = runCatching { workers.model("Execution").optJSONObject("value") }.getOrNull()
        execution = if (response != null) info else info?.let { JSONObject().put("reason", it.opt("reason")) }
        val reason = if (response != null) "命中" else failure(result.opt("Err") as? String)
        return Answer(response, reason, elapsed(), done.timingSince(modelStartNs))
    }

    fun poll(work: JSONObject, pressure: Boolean, configured: Boolean): PredictionOutcome? {
        if (pressure || work.optBoolean("expired")) {
            val reason = if (pressure) "系统资源受限" else "超过 $budget 毫秒"
            if (personal && personalAnswer == null) personalAnswer = unavailable(reason)
            if (model != null && modelAnswer == null) modelAnswer = unavailable(reason)
            workers.invalidate()
            return finish(null, false, reason)
        }
        // One early check for an in-memory hit, then return to frame cadence.
        nextPollMs = if (!started && personal) 2L else POLL_MS
        if (!started) submit(work, configured)
        if (personal && personalAnswer == null) {
            personalAnswer = runCatching { pollPersonal() }.getOrElse { unavailable("读取失败") }
        }
        if (model != null && modelAnswer == null) {
            modelAnswer = runCatching { pollModel() }.getOrElse { unavailable("读取失败") }
        }
        personalAnswer?.response?.let {
            if (model != null && modelAnswer == null) {
                runCatching { workers.model("Invalidate") }
                modelAnswer = unavailable("个人预测已命中，取消等待")
            }
            return finish(it, true)
        }
        if (model != null && modelAnswer == null) return null
        if (personal && personalAnswer == null) {
            // Hold a usable general result while there is time for another poll.
            // Never discard it merely because the personal worker is still loading.
            if (modelAnswer?.response == null || work.optLong("remaining_ms", budget.toLong()) > nextPollMs + 4) return null
            runCatching { workers.personal("Invalidate") }
            personalAnswer = unavailable("临近总时限，采用通用结果")
        }
        return finish(modelAnswer?.response, false)
    }

    private fun finish(response: JSONObject?, usePersonal: Boolean, stopped: String? = null): PredictionOutcome {
        val before = SystemClock.elapsedRealtimeNanos()
        val reply = NativeBridge.objectCall("FinishPrediction", "session" to session, "key" to key,
            "response" to response, "personal" to usePersonal)
        val finishUs = (SystemClock.elapsedRealtimeNanos() - before) / 1000
        val source = reply.opt("source") as? String ?: "Stale"
        val reason = when {
            source == "Stale" -> "输入位置已改变"
            reply.optBoolean("expired") -> "超过 $budget 毫秒"
            stopped != null -> stopped
            source == "Model" -> "已显示预测候选"
            modelAnswer?.response != null -> "候选未通过校验"
            else -> modelAnswer?.reason
        }
        val steps = buildList {
            personalAnswer?.let {
                val result = if (usePersonal && source != "Personal") "未采用" else it.reason
                add("个人预测 · $result · ${it.elapsed} ms")
            }
            modelAnswer?.let {
                val device = (execution?.opt("actual") as? String)?.let { name -> " · $name" }.orEmpty()
                val result = when {
                    source == "Model" -> "命中"
                    source == "Personal" && it.response != null -> "已返回，优先采用个人预测"
                    source == "Personal" -> it.reason
                    else -> reason ?: it.reason
                }
                add("${model?.optString("id")}$device · $result · ${it.elapsed} ms")
            }
        }
        val path = buildList {
            if (steps.isNotEmpty()) add(steps.joinToString(" ∥ "))
            if (source == "Dictionary") add("词典 · 命中")
            if (source == "Empty" && general) add(dictionaryMiss(config))
            if (source == "Stale") add("已取消")
        }.joinToString(" → ")
        return PredictionOutcome(source, path, version.takeIf { source == "Personal" },
            reason.takeIf { model != null && source != "Personal" }, execution,
            personalAnswer?.timing, modelAnswer?.timing, finishUs)
    }

    companion object {
        const val POLL_MS = 16L
    }
}
