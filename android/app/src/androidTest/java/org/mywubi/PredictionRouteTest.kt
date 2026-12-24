package org.mywubi

import android.os.Bundle
import android.view.accessibility.AccessibilityNodeInfo
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.*
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.File

class PredictionRouteTest {
    private val ins = InstrumentationRegistry.getInstrumentation()
    private val app = ins.targetContext
    private val store = EngineStore(app)
    private val device = UiDevice.getInstance(ins)

    @Test fun previewUsesDraftAndKeepsKeyboardAndSavedConfigurationUntouched() {
        val saved = store.configFile.readBytes()
        val oldPath = LastPredictionDevice.path
        val loaded = store.readConfig()
        NativeHandle(loaded.getLong("version")).use {
            val config = loaded.getJSONObject("config")
            val prediction = config.getJSONObject("prediction")
                .put("enabled", true).put("model", JSONObject.NULL)
                .put("display_limit", 2).put("min_confidence", 0)
            config.getJSONObject("personal").put("predict", false)
            val sample = PredictionPreview.run(store.configFile, config, "北京", "", false)
            assertTrue(sample, sample.contains("词典 · 命中"))
            assertTrue(sample, sample.contains("第 1 名") && sample.contains("超过数量上限"))
            assertEquals(2, sample.lineSequence().first().split("、").size)
            val first = sample.lineSequence().first().substringAfter("候选　").substringBefore("、")
            val midText = PredictionPreview.run(store.configFile, config, "北京", first, false)
            assertFalse(midText, midText.lineSequence().first().substringAfter("候选　").split("、").contains(first))
            assertTrue(midText, midText.contains("与光标右侧重复"))
            prediction.put("min_confidence", 100)
            val strict = PredictionPreview.run(store.configFile, config, "北京", "", false)
            assertTrue(strict, strict.contains("候选　无") && strict.contains("门槛"))
            prediction.put("min_confidence", 0).put("display_limit", 1)
                .put("model", JSONObject().put("id", "not-installed").put("version", "v1"))
            config.getJSONObject("personal").put("predict", true)
            val limited = PredictionPreview.run(store.configFile, config, "北京", "", true)
            assertTrue(limited, limited.contains("系统资源受限") && limited.contains("词典 · 命中"))
            assertEquals(1, limited.lineSequence().first().split("、").size)
            assertEquals(oldPath, LastPredictionDevice.path)
            assertArrayEquals(saved, store.configFile.readBytes())
        }
    }

    @Test fun settingsShowsSourcesAndTestsWithoutSaving() {
        val draft = File(app.filesDir, "settings-draft.json")
        val original = draft.takeIf { it.exists() }?.readBytes()
        val saved = store.configFile.readBytes()
        val oldTimeout = Configurator.getInstance().waitForIdleTimeout
        Configurator.getInstance().waitForIdleTimeout = 500
        try {
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                selectSettingsTab(device, "预测")
                val general = "通用预测（含词典）"
                if (!findSettingsControl(device, By.desc(general)).actionNode().isChecked)
                    clickSetting(device, general, true)
                if (!findSettingsControl(device, By.desc("个人预测")).actionNode().isChecked)
                    clickSetting(device, "个人预测", true)
                lateinit var originalPermissions: Pair<Boolean, Boolean>
                scenario.onActivity {
                    val personal = ViewModelProvider(it)[SettingsModel::class.java].config!!.getJSONObject("personal")
                    originalPermissions = personal.getBoolean("learn") to personal.getBoolean("collect")
                }
                findSettingsControl(device, By.text("个人预测 → 词典"))
                clickSetting(device, "轻量网络")
                findSettingsControl(device, By.text("轻量网络 → 词典"))
                findSettingsControl(device, By.textContains("仅用轻量网络"))
                clickSetting(device, "两路融合")
                findSettingsControl(device, By.text("个人词频 + 轻量网络（并行） → 词典"))
                scenario.onActivity {
                    val model = ViewModelProvider(it)[SettingsModel::class.java]
                    val p = model.config!!.getJSONObject("personal")
                    assertEquals("both", p.getString("prediction_mode"))
                    assertEquals(originalPermissions, p.getBoolean("learn") to p.getBoolean("collect"))
                }
                clickSetting(device, "个人词频")
                findSettingsControl(device, By.text("个人预测 → 词典"))
                device.takeScreenshot(File(app.filesDir, "prediction-overview.png"))
                clickSetting(device, "测试预测")
                val report = findSettingsControl(device, By.textContains("词典 · 命中"))
                assertTrue(report.text, report.text.contains("当前草稿") && report.text.contains("个人预测") &&
                    report.text.contains("ms") && report.text.contains("候选"))
                device.takeScreenshot(File(app.filesDir, "prediction-report.png"))
                findSettingsControl(device, By.text("各阶段耗时"))
                val stages = findSettingsControl(device, By.textContains("词典初次召回"))
                assertTrue(stages.text, stages.text.contains("版本检查") && stages.text.contains("结果校验与回退") &&
                    stages.text.contains("准备预测请求") && stages.text.contains("读取候选"))
                device.takeScreenshot(File(app.filesDir, "prediction-stages.png"))
                expandSettingsControl(device, "单路与融合对照")
                findSettingsControl(device, By.textStartsWith("等待结果"))
                findSettingsControl(device, By.text("最终排名"))
                assertTrue(findSettingsControl(device, By.textStartsWith("第 1 名")).text.contains("分"))
                device.takeScreenshot(File(app.filesDir, "prediction-ranking.png"))
                clickSetting(device, "单路与融合对照")
                expandSettingsControl(device, "候选筛选")
                findSettingsControl(device, By.textStartsWith("最低置信度"))
                device.dumpWindowHierarchy(File(app.filesDir, "prediction-controls.xml"))
                device.setOrientationLeft()
                findSettingsControl(device, By.textStartsWith("最低置信度"))
                device.takeScreenshot(File(app.filesDir, "prediction-landscape.png"))
                assertArrayEquals(saved, store.configFile.readBytes())
                scenario.onActivity {
                    val model = ViewModelProvider(it)[SettingsModel::class.java]
                    assertTrue(model.dirty)
                    assertTrue(model.predictionReport.contains("词典 · 命中"))
                }
                device.setOrientationNatural()
                device.waitForIdle()
                for ((label, value) in listOf("预测词数量上限" to 8f, "预测最低置信度" to 75f)) {
                    findSettingsControl(device, By.desc(label))
                    // A partially visible slider can be clipped by the fixed save bar.
                    val nodes = ArrayDeque(listOf(ins.uiAutomation.rootInActiveWindow))
                    var changed = false
                    while (nodes.isNotEmpty()) {
                        val node = nodes.removeFirst() ?: continue
                        if (node.contentDescription?.toString() == label) {
                            changed = node.performAction(
                                AccessibilityNodeInfo.AccessibilityAction.ACTION_SET_PROGRESS.id,
                                Bundle().apply { putFloat(AccessibilityNodeInfo.ACTION_ARGUMENT_PROGRESS_VALUE, value) })
                            break
                        }
                        repeat(node.childCount) { nodes.add(node.getChild(it)) }
                    }
                    assertTrue(label, changed)
                    device.waitForIdle()
                }
                scenario.onActivity {
                    val model = ViewModelProvider(it)[SettingsModel::class.java]
                    val p = model.config!!.getJSONObject("prediction")
                    assertTrue(p.toString(), p.optInt("display_limit") == 8)
                    assertTrue(p.toString(), p.optInt("min_confidence") == 75)
                    assertTrue(model.predictionReport.isEmpty())
                }
            }
        } finally {
            device.setOrientationNatural()
            device.unfreezeRotation()
            Configurator.getInstance().waitForIdleTimeout = oldTimeout
            if (original == null) draft.delete() else draft.writeBytes(original)
        }
    }

    @Test fun strongLocalResultsSkipGeneralAndWeakOrSlowWorkersShareOneDeadline() {
        val loaded = store.readConfig()
        NativeHandle(loaded.getLong("version")).use {
            val config = loaded.getJSONObject("config")
            config.getJSONObject("personal").put("predict", true).put("prediction_mode", "both")
            val prediction = config.getJSONObject("prediction").put("enabled", true)
                .put("model", JSONObject().put("id", "test-model").put("version", "v1"))
                .put("display_limit", 3).put("min_confidence", 0)
            for (scenario in listOf("Strong", "LateStrong", "Recent", "Miss", "General", "Personal")) {
                val recent = scenario == "Recent"
                val strong = scenario == "Strong" || scenario == "LateStrong" || recent
                var personalReady = scenario != "Personal" && scenario != "LateStrong"
                prediction.put("wait_ms", 500)
                val sample = NativeBridge.objectCall("PredictionPreview", "path" to store.configFile.path,
                    "config" to config, "prefix" to "北京", "right" to "")
                NativeHandle(sample.getLong("handle")).use { owner ->
                    val work = predictionWork(owner.value)
                    val key = work.getJSONObject("request").getJSONObject("key")
                    val calls = mutableListOf<String>()
                    fun answer(vararg words: String) = JSONObject().put("Ok", JSONObject().put("key", key)
                        .put("protocol", 1).put("words", org.json.JSONArray(words.toList())))
                    val backend = object : PredictionBackend {
                        override fun personal(op: String, vararg fields: Pair<String, Any?>): JSONObject {
                            val lane = if (fields.toMap()["neural"] == true) "Neural" else "Ngram"
                            calls.add("$lane/$op")
                            val reply = JSONObject().put("ok", true)
                            if (op == "Poll" && personalReady) {
                                val value = when {
                                    scenario == "Miss" -> JSONObject().put("Err", "Empty")
                                    recent && lane == "Ngram" -> answer("大学", "市")
                                    else -> answer("市")
                                }
                                val evidence = if (recent && lane == "Ngram") {
                                    JSONObject().put("recent_position", 2).put("suffix", JSONObject()
                                        .put("length", 2).put("weight", 24).put("total", 32).put("runner_up", 8))
                                } else if (lane == "Ngram") {
                                    val n = if (strong) 2 else 1
                                    JSONObject().put("suffix", JSONObject().put("length", n)
                                        .put("weight", 12).put("total", 12).put("runner_up", 0))
                                } else JSONObject().put("neural_peak", if (strong) 0.91 else 0.2)
                                reply.put("value", value).put("evidence", evidence)
                            }
                            return reply
                        }
                        override fun model(op: String, vararg fields: Pair<String, Any>): JSONObject {
                            calls.add("General/$op")
                            val reply = JSONObject().put("ok", true)
                            if (op == "PollTimed" && scenario != "General")
                                reply.put("value", JSONObject().put("result", answer("大学")))
                            return reply
                        }
                    }
                    val route = PredictionRoute(owner.value, work, backend, diagnostics = true)
                    fun poll(snapshot: JSONObject) = route.poll(snapshot, false) {
                        calls.add("General/Configure")
                        true
                    }
                    val initial = poll(work)
                    val first = if (scenario == "LateStrong") {
                        assertNull(initial)
                        android.os.SystemClock.sleep(90)
                        personalReady = true
                        val late = predictionWork(owner.value)
                        assertTrue(late.requestsGeneral())
                        poll(late)
                    } else initial
                    assertEquals(listOf("Ngram/Submit", "Neural/Submit"), calls.take(2))
                    assertFalse(calls.contains("General/Submit"))
                    if (strong) {
                        assertEquals("Personal", first?.source)
                        val ranking = first!!.report!!.getJSONArray("ranking")
                        assertTrue(first.report!!.getString("details").contains("个人词频 + 轻量网络"))
                        assertTrue(first.path.contains("跳过通用模型"))
                        assertTrue(calls.none { it.startsWith("General/") })
                        assertEquals(2, ranking.getJSONObject(0).getJSONArray("contributions").length())
                        assertEquals("市", ranking.getJSONObject(0).getString("text"))
                        val origins = NativeBridge.objectCall("Candidates", "session" to owner.value,
                            "offset" to 0, "count" to 3).getJSONArray("origins")
                        assertEquals("Personal", origins.getString(0))
                        assertEquals(recent, first.report!!.getBoolean("recent_agreement"))
                        assertEquals(if (recent) 2 else 1, origins.length())
                        if (recent) {
                            assertEquals("大学", ranking.getJSONObject(1).getString("text"))
                            assertTrue(first.report!!.getString("details").contains("近期连续"))
                        }
                    } else {
                        assertNull(first)
                        if (scenario == "Personal") android.os.SystemClock.sleep(90)
                        val second = poll(predictionWork(owner.value))
                        if (scenario == "Miss") {
                            assertEquals("Model", second?.source)
                        } else {
                            assertNull(second)
                            android.os.SystemClock.sleep(520)
                            val result = poll(predictionWork(owner.value))
                            assertEquals(if (scenario == "Personal") "Model" else "Personal", result?.source)
                            assertTrue(result!!.path.contains("超过 500 毫秒"))
                            assertTrue(calls.contains("General/Invalidate"))
                        }
                        assertEquals(1, calls.count { it == "General/Submit" })
                        assertEquals(1, calls.count { it == "General/Configure" })
                        assertEquals(1, calls.count { it == "General/PollTimed" })
                    }
                    assertTrue(predictionWork(owner.value).isNull("request"))
                }
            }
        }
    }
    @Test fun personalMissUsesPreloadedQwenInPreview() {
        val root = File(store.configFile.parentFile,"models/qwen25-words--q4km-v1")
        org.junit.Assume.assumeTrue(File(root, "manifest.json").isFile)
        val settings = store.readConfig()
        NativeHandle(settings.getLong("version")).use {
            val config = settings.getJSONObject("config")
            config.getJSONObject("personal").put("predict", true)
            config.getJSONObject("prediction").put("enabled", true)
                .put("model", JSONObject().put("id","qwen25-words").put("version","q4km-v1"))
                .put("loading","preload_keep").put("wait_ms",1000).put("threads",4)
                .put("max_candidates",1).put("display_limit",1).put("device","cpu")
            val output = PredictionPreview.run(store.configFile, config, "北京", "", false)
            assertTrue(output, output.contains("个人预测") && output.contains("qwen25-words · CPU · 命中"))
            assertTrue(output, output.contains("候选　市"))
            assertTrue(output, output.contains("推理与筛选") && output.contains("通用模型按需参与"))
            File(app.filesDir, "parallel-qwen.txt").writeText(output)
        }
    }
}
