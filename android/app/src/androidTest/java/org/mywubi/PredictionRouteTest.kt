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
            assertEquals(2, sample.lineSequence().first().split("、").size)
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
                findSettingsControl(device, By.text("个人预测 → 词典"))
                device.takeScreenshot(File(app.filesDir, "prediction-overview.png"))
                clickSetting(device, "测试预测")
                val report = findSettingsControl(device, By.textContains("词典 · 命中"))
                assertTrue(report.text, report.text.contains("当前草稿") && report.text.contains("个人预测") &&
                    report.text.contains("ms") && report.text.contains("候选"))
                device.takeScreenshot(File(app.filesDir, "prediction-report.png"))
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
        }
    }
}
