package org.mywubi

import android.os.SystemClock
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.io.File

class HexagonPredictionTest {
    @Test fun fixedSamplesAndAutomaticKeyboardWorker() = verifyKeyboardWorker(false)
    @Test fun savedManualDeviceRunsOrReportsCpuFallback() = verifyKeyboardWorker(true)

    private fun verifyKeyboardWorker(manual: Boolean) {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        assumeTrue(context.packageName == "org.mywubi.hexagontest" && (manual || Hexagon.supported()))
        val store = EngineStore(context)
        val root = File(store.configFile.parentFile, "models")
        val model = File(root, "qwen25-words--q4km-v1")
        assertTrue("Expected the catalog Qwen GGUF fixture", File(model, "model.gguf").isFile)
        Hexagon.configure(context)
        var config = JSONObject().put("threads", 2).put("wait_ms", 1000).put("max_candidates", 1)
            .put("enabled", true).put("device", if (manual) "hexagon" else "auto").put("loading", "preload_keep")
            .put("model", JSONObject().put("id", "qwen25-words").put("version", "q4km-v1"))
        val found = NpuDetection.detect(context, OnnxRuntime.status.value)
        val evidence = JSONObject().put("detection", found)
        val file = File(context.filesDir, if (manual) "manual-result.json" else "hexagon-result.json")
        var expectDsp = Hexagon.supported()
        if (!manual) {
            val report = NpuValidation.run(context, model, config, found)
            evidence.put("sample", report)
            expectDsp = report.getBoolean("approved")
            assertTrue(report.toString(), (report.optJSONObject("node_events")?.optLong("Hexagon DSP batches") ?: 0L) > 0L)
            assertEquals("CPU + Hexagon NPU", report.getString("actual"))
            assertTrue(report.toString(), (0 until 6).any { report.getJSONObject("hexagon").getJSONArray("words").getJSONArray(it).length() > 0 })
        }
        fun command(op: String, vararg fields: Pair<String, Any>): JSONObject {
            val req = JSONObject().put("op", op)
            fields.forEach { (k, v) -> req.put(k, v) }
            val reply = JSONObject(NativeBridge.inference(req.toString().toByteArray()).toString(Charsets.UTF_8))
            assertTrue(reply.toString(), reply.getBoolean("ok"))
            return reply
        }
        try {
            if (manual) {
                val saved = store.readConfig()
                NativeHandle(saved.getLong("version")).use {
                    NativeHandle(store.saveConfig(saved.getJSONObject("config").put("prediction", config), it.value).getLong("version")).close()
                }
                val disk = store.readConfig()
                NativeHandle(disk.getLong("version")).use { config = disk.getJSONObject("config").getJSONObject("prediction") }
                assertEquals("hexagon", config.getString("device"))
            }
            command("Prepare", "root" to root.absolutePath, "config" to config)
            val deadline = SystemClock.uptimeMillis() + 60000
            while (command("Status").optString("value") != "Ready" && SystemClock.uptimeMillis() < deadline)
                SystemClock.sleep(25)
            assertEquals("Ready", command("Status").getString("value"))
            val key = JSONObject("""{"edit":{"session":1,"generation":1,"editor":1,"epoch":1,"runtime":1},"query":{"engine":1,"version":1},"view":1,"context":1,"model":1,"config":1,"request":1}""")
            val input = JSONObject().put("protocol", 1).put("key", key).put("task", "Predict")
                .put("language", "zh").put("prefix", "北京").put("code", "").put("candidates", JSONArray())
            var value: JSONObject? = null
            for (attempt in 1..2) {
                key.put("request", attempt)
                command("Submit", "request" to input)
                val end = SystemClock.uptimeMillis() + 1500
                value = null
                while (value == null && SystemClock.uptimeMillis() < end) {
                    value = command("Poll", "key" to key).optJSONObject("value")
                    if (value == null) SystemClock.sleep(5)
                }
                if (value?.has("Ok") == true) break
            }
            val execution = command("Execution").getJSONObject("value")
            evidence.put("prediction", value).put("execution", execution)
            file.writeText(evidence.toString(2))
            assertNotNull(value?.optJSONObject("Ok"))
            assertEquals("市", value!!.getJSONObject("Ok").getJSONArray("words").getString(0))
            assertEquals(if (expectDsp) "CPU + Hexagon NPU" else "CPU", execution.getString("actual"))
            if (manual && !expectDsp) assertEquals("GGUF_CPU_ONLY", execution.getString("reason"))
        } finally { command("Close") }
    }
}
