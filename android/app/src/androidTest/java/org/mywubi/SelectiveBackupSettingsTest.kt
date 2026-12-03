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
