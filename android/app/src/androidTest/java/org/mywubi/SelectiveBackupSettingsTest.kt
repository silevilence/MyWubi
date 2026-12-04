package org.mywubi

import android.net.Uri
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.*
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.File

class SelectiveBackupSettingsTest {
    @Test fun desktopSettingsSurviveRestorePhoneEditAndExport() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val device = UiDevice.getInstance(instrumentation)
        val store = EngineStore(context)
        val original = store.configFile.readBytes()
        val root = java.nio.file.Files.createTempDirectory(context.cacheDir.toPath(), "desktop-settings-").toFile()
        val source = File(root, "desktop.toml").apply { writeText("""
            [basic]
            ascii_punctuation_after_digit = true
            ignore_unmatched_candidate_digit = true
            [appearance]
            font_size = 27
            [hotkey]
            quick_word = "ctrl_shift_f12"
            [skins.windows.selection]
            id = "desktop-skin"
            version = "1.0.0"
            component = "desktop"
            [prediction]
            device = "cuda"
            device_name = "CUDA0"
        """.trimIndent()) }
        val archive = File(root, "input.mwb")
        val output = File(root, "output.mwb")
        val categories = listOf("settings-basic", "settings-hotkey", "settings-appearance", "settings-skins", "settings-prediction")
        val export = JSONObject().put("action", "Export").put("file", archive.path)
            .put("selected", JSONArray(categories))
        val request = JSONObject().put("op", "Backup").put("config", source.path).put("request", export)
        val response = JSONObject(NativeBridge.personalManage(request.toString().toByteArray()).decodeToString())
        assertTrue(response.toString(), response.getBoolean("ok"))
        try {
            ActivityScenario.launch(MainActivity::class.java).use { activity ->
                fun model(action: (SettingsModel) -> Unit) {
                    activity.onActivity { action(ViewModelProvider(it)[SettingsModel::class.java]) }
                }
                fun chooseSettings() {
                    for (label in listOf("常规设置", "皮肤偏好", "预测设置")) {
                        val row = findSettingsControl(device, By.textStartsWith("$label（"))
                        clickSetting(device, row.text)
                    }
                }
                findSettingsControl(device, By.desc("唯一候选自动上屏"))
                selectSettingsTab(device, "备份与恢复")
                model { it.backup.load(Uri.fromFile(archive)) }
                chooseSettings()
                clickSetting(device, "预览恢复")
                findSettingsControl(device, By.textContains("替换 · 常规设置"))
                model {
                    assertEquals(categories.toSet(), it.backup.selected)
                    val lines = it.backup.preview!!.getJSONArray("lines")
                    assertEquals(3, lines.length())
                    assertFalse(lines.toString().contains("windows", ignoreCase = true))
                }
                clickSetting(device, "确认恢复所选项目")
                findSettingsControl(device, By.textStartsWith("恢复完成"))
                selectSettingsTab(device, "常用")
                val habits = UiScrollable(UiSelector().description("设置内容").scrollable(true)).setAsVerticalList()
                assertFalse(habits.scrollIntoView(UiSelector().descriptionContains("Windows")))
                clickSetting(device, "显示候选编码提示", description = true)
                clickSetting(device, "保存设置")
                findSettingsControl(device, By.text("已保存；输入法启动或重载后应用"))
                selectSettingsTab(device, "备份与恢复")
                clickSetting(device, "选择本机备份项目")
                findSettingsControl(device, By.textStartsWith("主码表"))
                chooseSettings()
                model { it.backup.export(Uri.fromFile(output)) }
                findSettingsControl(device, By.text("备份已导出"))
            }
            java.util.zip.ZipFile(output).use { zip ->
                fun read(name: String) = zip.getInputStream(zip.getEntry(name)).bufferedReader().use { JSONObject(it.readText()) }
                val manifest = read("manifest.json").getJSONArray("items")
                val payloads = (0 until manifest.length()).associate { index ->
                    manifest.getJSONObject(index).getString("id") to read("data/$index")
                }
                assertEquals(categories.toSet(), payloads.keys)
                val basic = payloads.getValue("settings-basic")
                assertFalse(basic.getBoolean("show_code_hints"))
                assertTrue(basic.getBoolean("ascii_punctuation_after_digit"))
                assertTrue(basic.getBoolean("ignore_unmatched_candidate_digit"))
                assertEquals("ctrl_shift_f12", payloads.getValue("settings-hotkey").getString("quick_word"))
                assertEquals(27, payloads.getValue("settings-appearance").getInt("font_size"))
                val skin = payloads.getValue("settings-skins").getJSONObject("windows").getJSONObject("selection")
                assertEquals("desktop-skin", skin.getString("id"))
                val prediction = payloads.getValue("settings-prediction")
                assertEquals("cuda", prediction.getString("device"))
                assertEquals("CUDA0", prediction.getString("device_name"))
            }
        } finally {
            store.configFile.writeBytes(original)
            EngineUpdates.request(context)
            root.deleteRecursively()
        }
    }

    @Test fun clearPreviewCanBeCancelledAndOnlyClearsTheConfirmedCategory() {
        val ctx=InstrumentationRegistry.getInstrumentation().targetContext
        val device=UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
        val store=EngineStore(ctx)
        val root=java.nio.file.Files.createTempDirectory(ctx.cacheDir.toPath(),"backup-ui-").toFile()
        val table=File(root,"test.dict").apply { writeText("a\t甲\t8\n") }
        val user=File(root,"user.dict").apply { writeText("# mywubi-user-dict version=2\na\t甲\t-4\nz\t原词\t0\n") }
        val old=store.readConfig()
        val initial=old.getJSONObject("config")
        val cfg=JSONObject(initial.toString())
        cfg.getJSONObject("dictionary").put("system_table",table.path).put("user_table",user.path)
        NativeHandle(old.getLong("version")).use { NativeHandle(store.saveConfig(cfg,it.value).getLong("version")).close() }
        val empty=File(root,"empty.toml").apply { writeText("[dictionary]\nsystem_table='test.dict'\nuser_table='empty.dict'\n") }
        val file=File(root,"空调频.mwb")
        val req=JSONObject().put("op","Backup").put("config",empty.path).put("request",
            JSONObject().put("action","Export").put("file",file.path).put("selected",JSONArray(listOf("manual"))))
        val reply=JSONObject(NativeBridge.personalManage(req.toString().toByteArray()).decodeToString())
        check(reply.getBoolean("ok")){reply.toString()}
        try {
            ActivityScenario.launch(MainActivity::class.java).use { activity ->
                fun reveal(text:String) = findSettingsControl(device,By.text(text))
                selectSettingsTab(device,"备份与恢复")
                clickSetting(device,"选择本机备份项目")
                var loaded=false
                val deadline=android.os.SystemClock.elapsedRealtime()+25000
                while(!loaded && android.os.SystemClock.elapsedRealtime()<deadline){
                    activity.onActivity { val m=ViewModelProvider(it)[SettingsModel::class.java]; loaded=!m.busy && m.backup.items.isNotEmpty() }
                    if(!loaded) Thread.sleep(100)
                }
                assertTrue("本机清单未就绪",loaded)
                activity.onActivity {
                    val model=ViewModelProvider(it)[SettingsModel::class.java]
                    assertTrue(model.backup.selected.isEmpty())
                    // Deliver the URI at the same callback boundary as Android's document picker.
                    model.backup.load(Uri.fromFile(file))
                }
                reveal("备份包 · 空调频.mwb")
                val manual = findSettingsControl(device,By.textStartsWith("手工调频（")).text
                clickSetting(device,manual)
                clickSetting(device,"融合")
                clickSetting(device,"覆盖")
                clickSetting(device,"预览恢复")
                val before=user.readText()
                reveal("确认清空本机手工调频")
                clickSetting(device,"取消")
                assertEquals(before,user.readText())
                clickSetting(device,"预览恢复")
                clickSetting(device,"确认清空本机手工调频")
                val limit=android.os.SystemClock.elapsedRealtime()+8000
                while(user.readText()==before && android.os.SystemClock.elapsedRealtime()<limit) Thread.sleep(60)
                assertFalse(user.readText().contains("a\t甲\t-4"))
                assertTrue(user.readText().contains("z\t原词\t0"))
            }
        } finally {
            val current=store.readConfig()
            NativeHandle(current.getLong("version")).use { NativeHandle(store.saveConfig(initial,it.value).getLong("version")).close() }
        }
    }
}
