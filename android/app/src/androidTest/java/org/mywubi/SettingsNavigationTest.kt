package org.mywubi

import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.*
import org.junit.Assert.*
import org.junit.Test

class SettingsNavigationTest {
    private val ins = InstrumentationRegistry.getInstrumentation()
    private val device = UiDevice.getInstance(ins)

    @Test fun skinHasItsOwnPageAndKeepsAppearanceDraftAcrossNavigationAndRecreation() {
        val file=java.io.File(ins.targetContext.filesDir,"settings-draft.json")
        val previous=file.takeIf { it.exists() }?.readBytes()
        try {
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                find(By.text("键盘")).click()
                find(By.text("手机键盘"))
                assertFalse(device.hasObject(By.text("导入皮肤")))
                find(By.text("皮肤")).click()
                find(By.text("我的皮肤"))
                find(By.text("导入皮肤"))
                scenario.onActivity {
                    val model=ViewModelProvider(it)[SettingsModel::class.java]
                    val preference=org.json.JSONObject(model.config!!.getJSONObject("skins").getJSONObject("android").toString())
                    preference.put("mode",if(preference.optString("mode")=="dark") "light" else "dark")
                    model.change("skins","android",preference)
                }
                find(By.text("有未保存更改 · 草稿会保留"))
                find(By.text("键盘")).click()
                find(By.text("手机键盘"))
                find(By.text("皮肤")).click()
                scenario.recreate()
                find(By.text("我的皮肤"))
                find(By.text("有未保存更改 · 草稿会保留"))
                device.takeScreenshot(java.io.File(ins.targetContext.filesDir,"settings-skin-page.png"))
                device.dumpWindowHierarchy(java.io.File(ins.targetContext.filesDir,"settings-skin-page.xml"))
            }
        } finally {
            previous?.let {file.writeBytes(it)} ?: run {if(file.exists()) check(file.delete())}
        }
    }

    @Test fun finalUnicodeCategoryIsSearchableAndKeepsItsOwnDraft() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            selectSettingsTab(device,"特殊输入")
            scenario.onActivity {
                val model=ViewModelProvider(it)[SettingsModel::class.java]
                model.specialSearch="diacritics"
            }
            find(By.text("组合附加符")).click()
            find(By.desc("特殊输入项目详情"))
            find(By.desc("普通输入时追加"))
            find(By.desc("专用模式可用"))
            find(By.textStartsWith("任一开关打开后"))
            scenario.onActivity {
                val model=ViewModelProvider(it)[SettingsModel::class.java]
                assertEquals("diacritics",model.specialSelection)
                assertEquals(20,model.specialTrials.size)
                model.specialTrials.getValue("diacritics").text="0301"
            }
            scenario.recreate()
            find(By.desc("特殊输入项目详情"))
            scenario.onActivity {
                val model=ViewModelProvider(it)[SettingsModel::class.java]
                assertEquals("0301",model.specialTrials.getValue("diacritics").text)
                assertTrue(model.specialTrials.getValue("latin").text.isEmpty())
            }
        }
    }

    @Test fun specialInputRecreationRetainsSelectionSearchAndQueryDraft() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            selectSettingsTab(device,"特殊输入")
            scenario.onActivity {
                val model = ViewModelProvider(it)[SettingsModel::class.java]
                model.specialSearch = "kana"
                model.specialSelection = "kana"
                model.specialDetail = true
                model.specialTrials.getValue("kana").apply { input = "Literal"; text = "shi" }
            }
            find(By.desc("特殊输入项目详情"))
            scenario.recreate()
            find(By.desc("特殊输入项目详情"))
            scenario.onActivity {
                val model = ViewModelProvider(it)[SettingsModel::class.java]
                assertEquals("kana", model.specialSearch)
                assertEquals("kana", model.specialSelection)
                assertTrue(model.specialDetail)
                assertEquals("Literal", model.specialTrials.getValue("kana").input)
                assertEquals("shi", model.specialTrials.getValue("kana").text)
            }
            // Wide layouts already expose the list; only phone layouts have a back level.
            val back = device.findObject(By.text("返回项目列表"))
            back?.click()
            find(By.desc("特殊输入项目列表"))
            scenario.onActivity {
                val model = ViewModelProvider(it)[SettingsModel::class.java]
                if (back != null) assertFalse(model.specialDetail)
                assertEquals("shi", model.specialTrials.getValue("kana").text)
            }
        }
    }

    private fun find(selector: BySelector): UiObject2 {
        val deadline = android.os.SystemClock.uptimeMillis() + 10000
        do {
            ins.uiAutomation.clearCache()
            device.findObject(selector)?.let { return it }
            android.os.SystemClock.sleep(100)
        } while (android.os.SystemClock.uptimeMillis() < deadline)
        error("Missing $selector")
    }

    private fun scrollToText(text: String): UiObject2 {
        for (down in listOf(true, false)) repeat(12) {
            device.waitForIdle()
            ins.waitForIdleSync()
            ins.uiAutomation.clearCache()
            val content = device.findObject(By.desc("设置内容"))?.visibleBounds
            device.findObject(By.text(text))?.let {
                val bounds = it.visibleBounds
                if (bounds.height() > 0 && content?.contains(bounds) == true) return it
            }
            val top = device.displayHeight / 3
            val bottom = device.displayHeight * 3 / 4
            device.swipe(device.displayWidth / 2, if (down) bottom else top,
                device.displayWidth / 2, if (down) top else bottom, 25)
            device.waitForIdle()
        }
        error("Text is not visible inside the settings viewport: $text")
    }

    @Test fun categoriesKeepDraftAndSaveVisibleAfterScrollAndRotation() {
        Configurator.getInstance().waitForIdleTimeout = 500
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            var baseline = false
            val toggle = device.wait(Until.findObject(By.desc("唯一候选自动上屏")), 10000) ?: error("missing setting")
            scenario.onActivity {
                val model = ViewModelProvider(it)[SettingsModel::class.java]
                baseline = model.config?.getJSONObject("basic")?.getBoolean("auto_commit_unique") ?: false
            }
            toggle.click()
            assertTrue(device.wait(Until.hasObject(By.text("有未保存更改 · 草稿会保留")), 5000))
            for (tab in listOf("键盘", "皮肤", "码表", "预测")) {
                selectSettingsTab(device,tab)
                device.waitForIdle()
                assertTrue(device.findObject(By.text("保存设置")).isEnabled)
                device.swipe(device.displayWidth / 2, device.displayHeight * 2 / 3, device.displayWidth / 2, device.displayHeight / 3, 25)
                device.waitForIdle()
                assertTrue(device.findObject(By.text("保存设置")).isEnabled)
            }
            device.takeScreenshot(java.io.File(ins.targetContext.filesDir, "settings-prediction.png"))
            try {
                device.setOrientationLeft(); device.waitForIdle()
                assertTrue(device.wait(Until.hasObject(By.text("保存设置")), 5000))
                assertTrue(device.hasObject(By.text("有未保存更改 · 草稿会保留")))
            } finally { device.setOrientationNatural(); device.unfreezeRotation(); device.waitForIdle() }
            selectSettingsTab(device,"常用")
            device.waitForIdle()
            scenario.onActivity {
                val model = ViewModelProvider(it)[SettingsModel::class.java]
                assertEquals(!baseline, model.config!!.getJSONObject("basic").getBoolean("auto_commit_unique"))
            }
            device.takeScreenshot(java.io.File(ins.targetContext.filesDir, "settings-common.png"))
            // Discard the test draft without touching the user's saved configuration.
            find(By.text("重新载入")).click()
            find(By.text("重新载入磁盘设置？"))
            find(By.text("重新载入")).click()
            assertTrue(find(By.text("没有未保存更改")).isEnabled)
        }
    }

    @Test fun packageExplainsBackendAvailabilityAndOffersWorkingDictionaryPath() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            selectSettingsTab(device,"预测")
            scrollToText("预测模型与资源（实验性）").click()
            val features = org.json.JSONObject(NativeBridge.inference("""{"op":"Features"}""".toByteArray()).toString(Charsets.UTF_8))
            val explanation = if (features.getJSONObject("value").getBoolean("llama"))
                "GGUF 运行组件随应用提供，模型可从下方下载或导入。" else "当前版本不含通用模型运行组件"
            scrollToText(explanation)
            assertTrue(device.hasObject(By.text(explanation)))
            assertTrue(device.hasObject(By.text("保存设置")))
            device.takeScreenshot(java.io.File(ins.targetContext.filesDir, "settings-model-availability.png"))
            scrollToText("选用词典预测").click()
            device.waitForIdle()
            scenario.onActivity {
                val model = ViewModelProvider(it)[SettingsModel::class.java]
                assertTrue(model.config!!.getJSONObject("prediction").getBoolean("enabled"))
                assertTrue(model.config!!.getJSONObject("prediction").isNull("model"))
                model.reload(true)
            }
        }
    }
}
