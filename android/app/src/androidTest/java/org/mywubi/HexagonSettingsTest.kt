package org.mywubi

import android.app.Application
import android.app.Presentation
import android.graphics.PixelFormat
import android.hardware.display.DisplayManager
import android.media.ImageReader
import android.os.SystemClock
import androidx.compose.ui.node.RootForTest
import androidx.compose.ui.platform.ComposeView
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.semantics.*
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.setViewTreeLifecycleOwner
import androidx.savedstate.setViewTreeSavedStateRegistryOwner
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Test

/** Exercise the actual settings controls on a private display without taking
 * over the primary screen, its input method, or the user's clipboard. */
@OptIn(androidx.compose.ui.InternalComposeUiApi::class)
class HexagonSettingsTest {
    @Test fun fixedSampleShowsDspEvidenceAndAutomaticDecision() = verifySettings(true)
    @Test fun deviceControlsSaveAndReloadAllThreeChoices() = verifySettings(false)

    private fun verifySettings(verifyDsp: Boolean) {
        val ins = InstrumentationRegistry.getInstrumentation()
        val app = ins.targetContext.applicationContext as Application
        assumeTrue(app.packageName == "org.mywubi.hexagontest" && (!verifyDsp || Hexagon.supported()))
        val reader = ImageReader.newInstance(900, 1600, PixelFormat.RGBA_8888, 2)
        reader.setOnImageAvailableListener({ it.acquireLatestImage()?.close() }, android.os.Handler(app.mainLooper))
        val display = app.getSystemService(DisplayManager::class.java).createVirtualDisplay(
            "MyWubi-test", 900, 1600, 240, reader.surface, DisplayManager.VIRTUAL_DISPLAY_FLAG_PRESENTATION)
        val store = ViewModelStore()
        lateinit var dialog: Presentation
        lateinit var owner: ImeViewOwner
        lateinit var view: ComposeView
        lateinit var model: SettingsModel
        fun find(node: SemanticsNode, prefix: String): SemanticsNode? {
            if (node.config.getOrNull(SemanticsProperties.Text)?.any { it.text.startsWith(prefix) } == true) return node
            return node.children.firstNotNullOfOrNull { find(it, prefix) }
        }
        fun awaitText(prefix: String, click: Boolean = false): String {
            val end = SystemClock.elapsedRealtime() + 60000
            while (SystemClock.elapsedRealtime() < end) {
                var found: String? = null
                ins.runOnMainSync {
                    val root = (view.getChildAt(0) as? RootForTest)?.semanticsOwner?.rootSemanticsNode
                    val node = root?.let { find(it, prefix) } ?: return@runOnMainSync
                    if (click && (node.config.contains(SemanticsProperties.Disabled) ||
                        node.config.getOrNull(SemanticsActions.OnClick)?.action?.invoke() != true)) return@runOnMainSync
                    found = node.config[SemanticsProperties.Text].first().text
                }
                found?.let { return it }
                SystemClock.sleep(100)
            }
            throw AssertionError("设置页未出现 $prefix")
        }
        try {
            ins.runOnMainSync {
                owner = ImeViewOwner()
                dialog = Presentation(app, display.display)
                view = ComposeView(dialog.context)
                dialog.window!!.decorView.setViewTreeLifecycleOwner(owner)
                dialog.window!!.decorView.setViewTreeSavedStateRegistryOwner(owner)
                model = ViewModelProvider(store, ViewModelProvider.AndroidViewModelFactory(app))[SettingsModel::class.java]
                val prediction = JSONObject("""{"threads":2,"wait_ms":1000,"max_candidates":1,"model":{"id":"qwen25-words","version":"q4km-v1"}}""")
                view.setContent {
                    if (verifyDsp) PredictionDeviceSettings(model, prediction) else {
                        // Exercise all three controls even on hardware without Hexagon.
                        model.config?.getJSONObject("prediction")?.let {
                            Column {
                                PredictionDeviceOptions(model, it.getString("device"), hexagon = true)
                                if (it.optJSONObject("model") != null) PredictionDeviceChoice(model, it)
                                androidx.compose.material3.Button(enabled = !model.busy && model.dirty, onClick = model::save) {
                                    androidx.compose.material3.Text("保存设置")
                                }
                                if (!model.busy && !model.dirty) androidx.compose.material3.Text("已保存 " + it.getString("device"))
                            }
                        }
                    }
                }
                dialog.setContentView(view)
                owner.visible(true)
                dialog.show()
            }
            if (!verifyDsp) {
                for ((title, value) in listOf("骁龙 NPU" to "hexagon", "仅 CPU" to "cpu", "自动" to "auto")) {
                    awaitText(title, click = true)
                    awaitText("保存设置", click = true)
                    awaitText("已保存 $value")
                    val disk = model.store.readConfig()
                    NativeHandle(disk.getLong("version")).use {
                        assertEquals(value, disk.getJSONObject("config").getJSONObject("prediction").getString("device"))
                    }
                }
                ins.runOnMainSync {
                    model.changeSettings("prediction", "enabled" to false, "wait_ms" to 200, "model" to
                        JSONObject("""{"id":"qwen25-words","version":"q4km-v1"}"""))
                }
                awaitText("使用 Qwen 试用设置", click = true)
                awaitText("保存设置", click = true)
                awaitText("已保存 auto")
                val saved = model.store.readConfig()
                NativeHandle(saved.getLong("version")).use {
                    val prediction = saved.getJSONObject("config").getJSONObject("prediction")
                    assertTrue(prediction.getBoolean("enabled"))
                    assertEquals(1000, prediction.getInt("wait_ms"))
                    assertEquals(1, prediction.getInt("max_candidates"))
                    assertEquals("preload_keep", prediction.getString("loading"))
                    assertEquals("auto", prediction.getString("device"))
                }
                return
            }
            awaitText("qwen25-words--q4km-v1 · 下一词生成 · 支持手动选择骁龙")
            awaitText("用固定样例验证模型", click = true)
            awaitText("固定样例执行设备：CPU + Hexagon NPU")
            assertTrue(awaitText("Hexagon 完成").contains("自动模式"))
            awaitText("加速器检测：芯片内置 Hexagon NPU")
        } finally {
            ins.runOnMainSync {
                dialog.dismiss()
                owner.destroy()
                store.clear()
            }
            display.release()
            reader.close()
        }
    }
}
