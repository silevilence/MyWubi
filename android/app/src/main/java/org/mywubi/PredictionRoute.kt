package org.mywubi

import android.os.SystemClock
import org.json.JSONArray
import org.json.JSONObject

internal fun JSONObject.modelLabel(): String = "${optString("id")} @ ${optString("version")}"

internal fun predictionPath(config: JSONObject): String {
    val personal = config.optJSONObject("personal")
    val general = config.optJSONObject("prediction")?.takeIf { it.optBoolean("enabled") }
    val lanes = buildList {
        if (personal?.optBoolean("predict") == true) {
            when (personal.optString("prediction_mode")) {
                "both" -> { add("个人词频"); add("轻量网络") }
                "neural" -> add("轻量网络")
                else -> add("个人预测")
            }
        }
    }
    return buildList {
        if (lanes.isNotEmpty()) add(lanes.joinToString(" + ") + if (lanes.size > 1) "（并行）" else "")
        general?.optJSONObject("model")?.let { add(if (lanes.isEmpty()) it.modelLabel() else "按需调用 " + it.modelLabel()) }
        if (general != null) add("词典")
    }.joinToString(" → ").ifEmpty { "预测已关闭" }
}

// The package policy still applies. The user's minimum is checked on merged words.
internal fun JSONObject.forRecall() = JSONObject(toString()).put("min_confidence", 0)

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

internal fun JSONObject.requestsGeneral(): Boolean {
    val lanes = getJSONArray("lanes")
    return (0 until lanes.length()).any { lanes.getString(it) == "General" }
}

internal data class PredictionOutcome(
    val source: String,
    val path: String,
    val personalVersion: String? = null,
    val modelOutcome: String? = null,
    val execution: JSONObject? = null,
    val personalTiming: JSONObject? = null,
    val neuralTiming: JSONObject? = null,
    val modelTiming: JSONObject? = null,
    val report: JSONObject? = null,
    val finishUs: Long = 0
)

internal fun failure(code: String?): String = when (code) {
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
    private val workers: PredictionBackend,
    private val diagnostics: Boolean = false
) {
    private val request = work.getJSONObject("request")
    private val key = request.getJSONObject("key")
    val identity = key.toString()
    private val config = work.getJSONObject("config")
    val model = config.optJSONObject("model")?.takeIf { config.optBoolean("enabled") }
    private val pending = linkedSetOf<String>()
    private val starts = mutableMapOf<String, Long>()
    private val timings = mutableMapOf<String, JSONObject>()
    private var version: String? = null
    private var execution: JSONObject? = null
    var nextPollMs = POLL_MS
        private set

    private fun failureAnswer(lane: String, reason: String) =
        JSONObject().put("lane", lane).put("result", JSONObject().put("Err", reason))

    private fun submit(lane: String, replies: JSONArray, send: () -> Boolean) {
        if (lane in starts) return
        starts[lane] = SystemClock.elapsedRealtimeNanos()
        if (runCatching(send).getOrDefault(false)) pending.add(lane)
        else replies.put(failureAnswer(lane, "Load"))
    }

    private fun read(lane: String): JSONObject? {
        val general = lane == "General"
        val reply = if (general) workers.model("PollTimed", "key" to key)
            else workers.personal("Poll", "neural" to (lane == "Neural"), "key" to key)
        check(reply.getBoolean("ok"))
        val done = reply.optJSONObject("value") ?: return null
        val result = if (general) done.getJSONObject("result") else done
        if (general) {
            val info = runCatching { workers.model("Execution").optJSONObject("value") }.getOrNull()
            execution = if (result.has("Ok")) info else info?.let { JSONObject().put("reason", it.opt("reason")) }
        } else {
            (reply.opt("model_version") as? String)?.let { version = it }
        }
        (if (general) done else reply).optJSONObject("timing")?.let {
            timings[lane] = it.put("observed_us", (SystemClock.elapsedRealtimeNanos() - starts.getValue(lane)) / 1000)
        }
        val evidence = reply.optJSONObject("evidence") ?: JSONObject().put("neural_peak", reply.opt("neural_peak"))
        return evidence.put("lane", lane).put("result", result)
    }

    fun poll(work: JSONObject, pressure: Boolean, prepareGeneral: () -> Boolean): PredictionOutcome? {
        val stop = when {
            pressure -> "Cancelled"
            work.optBoolean("expired") -> "Timeout"
            else -> null
        }
        val replies = JSONArray()
        if (stop == null) {
            nextPollMs = if (starts.isEmpty() && !work.requestsGeneral()) 2L else POLL_MS
            val lanes = work.getJSONArray("lanes")
            for (index in 0 until lanes.length()) {
                val lane = lanes.getString(index)
                if (lane != "General") submit(lane, replies) {
                    workers.personal("Submit", "neural" to (lane == "Neural"),
                        "root" to work.getString("personal_root"), "request" to request,
                        "right" to work.opt("right")).getBoolean("ok")
                }
            }
            fun collect(lane: String) {
                val answer = runCatching { read(lane) }.getOrElse { failureAnswer(lane, "Inference") } ?: return
                pending.remove(lane)
                replies.put(answer)
            }
            pending.toList().forEach(::collect)
            // A delayed looper may see both a newly eligible general lane
            // and ready personal replies. Let Rust rank those replies first.
            if (replies.length() == 0 && work.requestsGeneral() && "General" !in starts) {
                submit("General", replies) {
                    prepareGeneral() && workers.model("Submit", "request" to request).getBoolean("ok")
                }
                if ("General" in pending) collect("General")
            }
            if (replies.length() == 0 && pending.isNotEmpty()) return null
        }
        val before = SystemClock.elapsedRealtimeNanos()
        val reply = NativeBridge.objectCall("AdvancePrediction", "session" to session, "key" to key,
            "answers" to replies, "stop" to stop, "diagnostics" to diagnostics,
            "general_started" to ("General" in pending))
        val finishUs = (SystemClock.elapsedRealtimeNanos() - before) / 1000
        if (reply.getString("state") == "Pending") {
            if (pending.isEmpty() || (work.requestsGeneral() && "General" !in starts)) nextPollMs = 0L
            return null
        }
        if (pending.isNotEmpty()) workers.invalidate()
        val report = reply.optJSONObject("report") ?: return PredictionOutcome("Stale", "输入位置已改变")
        val lanes = report.getJSONArray("lanes")
        var modelOutcome: String? = null
        var generalStep: String? = null
        val steps = mutableListOf<String>()
        for (i in 0 until lanes.length()) {
            val branch = lanes.getJSONObject(i)
            val error = branch.opt("error") as? String
            val reason = when {
                error == null -> "命中"
                pressure && error == "Cancelled" -> "系统资源受限"
                error == "Timeout" -> "超过 ${config.optInt("wait_ms")} 毫秒"
                else -> failure(error)
            }
            val name = when (branch.getString("lane")) {
                "Ngram" -> "个人预测"
                "Neural" -> "轻量网络"
                "General" -> {
                    modelOutcome = reason
                    val device = (execution?.opt("actual") as? String)?.let { " · $it" }.orEmpty()
                    "${model?.optString("id")}$device"
                }
                else -> continue
            }
            val step = "$name · $reason · ${branch.optLong("elapsed_us") / 1000} ms"
            if (branch.getString("lane") == "General") generalStep = step else steps.add(step)
        }
        val source = report.getString("source")
        if (source == "Model") modelOutcome = "已显示预测候选"
        val path = buildList {
            if (steps.isNotEmpty()) add(steps.joinToString(" ∥ "))
            generalStep?.let { add(it) }
            if (report.optBoolean("general_skipped")) add("个人预测把握较高，已跳过通用模型 " + model?.optString("id"))
            if (source == "Dictionary") add("词典 · 命中")
            if (source == "Empty" && config.optBoolean("enabled")) add(dictionaryMiss(config))
        }.joinToString(" → ")
        return PredictionOutcome(source, path, version, modelOutcome, execution,
            timings["Ngram"], timings["Neural"], timings["General"], report, finishUs)
    }

    companion object {
        const val POLL_MS = 16L
    }
}
