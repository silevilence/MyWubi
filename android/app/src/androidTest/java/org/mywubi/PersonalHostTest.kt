package org.mywubi

import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.*
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.util.regex.Pattern

/** Synthetic model + actual external Android editor; preserves pre-existing data. */
class PersonalHostTest {
    @Test fun personalCandidateCommitsAndCollectionCanBeStoppedIndependently() {
        val ins=InstrumentationRegistry.getInstrumentation();val app=ins.targetContext;val device=UiDevice.getInstance(ins)
        val store=EngineStore(app);val original=store.readConfig();val initial=JSONObject(original.getJSONObject("config").toString())
        val data=File(store.configFile.parentFile,"personal");val backup=File(store.configFile.parentFile,"personal-backup-${System.nanoTime()}")
        NativeBridge.personalCapture("{\"op\":\"Close\"}".toByteArray())
        if(data.exists())check(data.renameTo(backup))
        fun save(config:JSONObject,version:Long){NativeHandle(version).use{NativeHandle(store.saveConfig(config,it.value).getLong("version")).close()}}
        fun command(capture:Boolean,op:String,vararg fields:Pair<String,Any?>):JSONObject{
            val request=JSONObject().put("op",op).put("config",store.configFile.absolutePath);fields.forEach{(k,v)->request.put(k,v ?: JSONObject.NULL)}
            val bytes=if(capture)NativeBridge.personalCapture(request.toString().toByteArray())else NativeBridge.personalManage(request.toString().toByteArray())
            val reply=JSONObject(bytes.toString(Charsets.UTF_8));assertTrue(reply.toString(),reply.getBoolean("ok"));return reply.optJSONObject("value") ?: JSONObject()
        }
        fun fresh(selector:BySelector):UiObject2{
            val deadline=android.os.SystemClock.uptimeMillis()+10000
            do{ins.uiAutomation.clearCache();device.findObject(selector)?.let{return it};android.os.SystemClock.sleep(80)}while(android.os.SystemClock.uptimeMillis()<deadline)
            device.takeScreenshot(File(app.filesDir,"personal-host-failure.png"));device.dumpWindowHierarchy(File(app.filesDir,"personal-host-failure.xml"));error("missing $selector")
        }
        fun key(label:String){fresh(By.desc(label).pkg("org.mywubi").clickable(true)).click()}
        fun expectText(text:String){
            fresh(By.clazz("android.widget.EditText").pkg("org.mywubi.acceptancehost")
                .focused(true).text(text))
            ins.uiAutomation.clearCache()
            val focused=ins.uiAutomation.rootInActiveWindow.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            assertEquals("org.mywubi.acceptancehost", focused.packageName.toString())
            assertTrue(focused.isFocused)
            assertEquals(text,focused.text.toString())
            assertEquals(text.length,focused.textSelectionStart)
            assertEquals(text.length,focused.textSelectionEnd)
        }
        fun checkRotation(text: String) {
            device.waitForIdle()
            val field = fresh(By.clazz("android.widget.EditText")
                .pkg("org.mywubi.acceptancehost").text(text))
            assertFalse(device.hasObject(By.desc("字词预测")))
            // Android can recreate the activity with no focused view. Verify
            // the preserved text first, then request focus without tapping
            // or setting a selection so that we can inspect the original caret.
            if (!field.isFocused) {
                val root = ins.uiAutomation.rootInActiveWindow
                val editor = root.findAccessibilityNodeInfosByText(text).single {
                    it.packageName == "org.mywubi.acceptancehost" && it.isEditable
                }
                assertTrue(editor.performAction(AccessibilityNodeInfo.ACTION_FOCUS))
            }
            expectText(text)
            assertFalse(device.hasObject(By.desc("字词预测")))
        }
        fun waitApplied(){
            val prefs=EngineUpdates.preferences(app)
            val deadline=android.os.SystemClock.uptimeMillis()+10000
            while(prefs.getString("requested",null)!=prefs.getString("applied",null) && android.os.SystemClock.uptimeMillis()<deadline)android.os.SystemClock.sleep(50)
            assertEquals(prefs.getString("error",null),prefs.getString("requested",null),prefs.getString("applied",null))
        }
        val config=JSONObject(initial.toString())
        val table=File(app.cacheDir,"personal-host.dict").apply{writeText("---\nmax_code_len: 4\n---\nw\t明天去\ng\t图书馆\n")}
        config.getJSONObject("dictionary").put("system_table",table.absolutePath).put("enable_user_dict",false)
        config.getJSONObject("basic").put("auto_commit_unique",false)
        config.put("personal",JSONObject().put("collect",true).put("learn",true).put("predict",false).put("prediction_mode","both"))
        config.put("prediction",JSONObject().put("enabled",false).put("wait_ms",1000))
        config.put("expressions",JSONObject())
        try {
            save(config,original.getLong("version"))
            command(true,"Configure","settings" to config.getJSONObject("personal"),"allowed" to true,"session" to "synthetic-seed")
            command(true,"Context","context" to JSONObject("""{"revision":1,"left":"明天去","right":"","selected":"","selection":null,"truncated":false,"discontinuity":false}"""),"external" to false)
            repeat(40){command(true,"Operation","operation" to JSONObject("""{"CommitAndReplace":{"text":"图书馆","replace_len":0}}"""),"outcome" to "Confirmed","after" to null,"method" to "fixture")}
            fun awaitRecords(minimum: Int) {
                val deadline = android.os.SystemClock.uptimeMillis() + 10000
                while (command(false, "Status").getJSONObject("data").getInt("records") < minimum &&
                    android.os.SystemClock.uptimeMillis() < deadline) android.os.SystemClock.sleep(50)
                assertTrue(command(false, "Status").getJSONObject("data").getInt("records") >= minimum)
            }
            awaitRecords(42)
            val firstVersion = command(false, "Train").getString("version")
            command(true, "Context", "context" to JSONObject("""{"revision":2,"left":"明天去图书馆","right":"","selected":"","selection":null,"truncated":false,"discontinuity":false}"""), "external" to false)
            repeat(40) {
                command(true, "Operation", "operation" to JSONObject("""{"CommitAndReplace":{"text":"查资料","replace_len":0}}"""),
                    "outcome" to "Confirmed", "after" to null, "method" to "fixture")
            }
            awaitRecords(83)
            val updatedVersion = command(false, "Train").getString("version")
            assertNotEquals(firstVersion, updatedVersion)
            assertTrue(command(false,"Status").getJSONObject("model").getBoolean("network_ready"))
            command(true, "Close")
            config.getJSONObject("personal").put("predict",true).put("learn",false).put("prediction_mode","ngram")
            save(config,store.readConfig().getLong("version"))
            val preview = PredictionPreview.run(store.configFile, config, "明天去", "", false)
            // The next run starts fresh queue threads, while the read-only index stays warm.
            assertFalse(PredictionWorkers(preview = true).personal("Close").getBoolean("value"))
            assertTrue(preview, preview.contains("图书馆") && preview.contains("个人预测 · 命中"))
            val warm = PredictionPreview.run(store.configFile, config, "明天去", "", false)
            assertTrue(warm, warm.contains("复用内存索引") && warm.contains("查询与排序") && warm.contains("图书馆"))
            assertFalse(warm, warm.contains("记录读取与校验"))
            File(app.filesDir, "parallel-personal.txt").writeText(preview + "\n\n" + warm)
            val noMatch = PredictionPreview.run(store.configFile, config, "明天去", "出差", false)
            assertTrue(noMatch, noMatch.contains("候选　无") && !noMatch.contains("词典 · 命中"))
            config.getJSONObject("personal").put("prediction_mode","neural")
            val neural = PredictionPreview.run(store.configFile, config, "明天去", "", false)
            assertTrue(neural, neural.startsWith("候选　图书馆") && neural.contains("轻量网络 · 命中"))
            config.getJSONObject("personal").put("prediction_mode","both")
            val installed = File(store.configFile.parentFile, "models/qwen25-words--q4km-v1/manifest.json")
            if (installed.isFile) {
                config.getJSONObject("prediction").put("enabled", true)
                    .put("model", JSONObject().put("id","qwen25-words").put("version","q4km-v1"))
                    .put("loading", "preload_keep").put("max_candidates", 1).put("threads",4).put("device", "cpu")
                val parallel = PredictionPreview.run(store.configFile, config, "明天去", "", false)
                assertTrue(parallel, parallel.startsWith("候选　图书馆") && parallel.contains("个人词频 + 轻量网络"))
                for (label in listOf("qwen25-words","跳过通用模型","两条个人路径同时运行","总计","单路与融合对照","第 1 名"))
                    assertTrue(parallel,parallel.contains(label))
                File(app.filesDir, "parallel-both.txt").writeText(parallel)
                // A cold general worker cannot displace an already received personal answer.
                config.getJSONObject("prediction").put("loading","on_demand").put("wait_ms",200)
            }
            save(config,store.readConfig().getLong("version"))
            device.executeShellCommand("ime enable org.mywubi/.MyWubiService");device.executeShellCommand("ime set org.mywubi/.MyWubiService")
            device.executeShellCommand("am force-stop org.mywubi.acceptancehost")
            // Even with collection and both personal sources enabled, a password
            // field receives a literal synthetic key and must not enter capture.
            val beforePrivate = command(false, "Status").getJSONObject("data").getInt("records")
            val host = "org.mywubi.acceptancehost/.EditorActivity"
            device.executeShellCommand("am start -W -n $host --ei inputType 129")
            fresh(By.clazz("android.widget.EditText").pkg("org.mywubi.acceptancehost")).click()
            waitApplied()
            key("w")
            // A tap can return before the editor receives the commit. Wait
            // for the external field to contain one (possibly masked) glyph.
            fresh(By.clazz("android.widget.EditText").pkg("org.mywubi.acceptancehost")
                .focused(true).text(Pattern.compile(".")))
            ins.uiAutomation.clearCache()
            val password = requireNotNull(ins.uiAutomation.rootInActiveWindow
                .findFocus(AccessibilityNodeInfo.FOCUS_INPUT))
            assertTrue(password.isPassword)
            assertEquals(1, password.textSelectionStart)
            assertEquals(1, password.textSelectionEnd)
            assertFalse(device.wait(Until.hasObject(By.desc("字词预测")), 600))
            assertFalse(device.hasObject(By.descStartsWith("候选 ").pkg(app.packageName)))
            val edits = device.executeShellCommand("cat /sdcard/Android/data/org.mywubi.acceptancehost/files/edits.jsonl")
            val literal = JSONObject(edits.lineSequence().single { it.isNotBlank() })
            assertEquals("w", literal.getString("text"))
            assertEquals(-1, literal.getInt("composing_start"))
            assertEquals(-1, literal.getInt("composing_end"))
            assertEquals(beforePrivate, command(false, "Status").getJSONObject("data").getInt("records"))
            device.executeShellCommand("am start -W -f 0x10008000 -n $host")
            fresh(By.clazz("android.widget.EditText").pkg("org.mywubi.acceptancehost")).click()
            waitApplied()
            if(device.hasObject(By.desc("英 → 中")))key("英 → 中")
            key("w");key("空格")
            val firstCandidate=fresh(By.desc(Pattern.compile("候选 图书馆(?:，.*)?")).pkg("org.mywubi"))
            val path=LastPredictionDevice.path.orEmpty()
            assertTrue(path,path.contains("个人预测 · 命中") && path.contains("轻量网络 · 命中"))
            if (installed.isFile) assertTrue(path,path.contains("qwen25-words") && path.contains("跳过通用模型"))
            assertFalse(path,path.contains("图书馆"))
            File(app.filesDir,"fusion-keyboard.txt").writeText(path)
            firstCandidate.click()
            expectText("明天去图书馆")
            fresh(By.desc(Pattern.compile("候选 查资料(?:，.*)?")).pkg("org.mywubi")).click()
            expectText("明天去图书馆查资料")
            device.pressKeyCode(android.view.KeyEvent.KEYCODE_DEL)
            expectText("明天去图书馆查资")
            device.setOrientationLeft()
            checkRotation("明天去图书馆查资")
            device.setOrientationNatural()
            checkRotation("明天去图书馆查资")
            val field = fresh(By.clazz("android.widget.EditText").pkg("org.mywubi.acceptancehost"))
            field.click()
            assertTrue(field.isFocused)
            device.takeScreenshot(File(app.filesDir,"personal-host-commit.png"))
            config.getJSONObject("personal").put("collect",false).put("prediction_mode","ngram")
            config.getJSONObject("prediction").put("enabled",false)
            save(config,store.readConfig().getLong("version"))
            waitApplied()
            val records=command(false,"Status").getJSONObject("data").getInt("records")
            fresh(By.clazz("android.widget.EditText").pkg("org.mywubi.acceptancehost")).text=""
            key("w");key("空格")
            fresh(By.desc(Pattern.compile("候选 图书馆(?:，.*)?")).pkg("org.mywubi")).click()
            expectText("明天去图书馆")
            command(false, "Rollback")
            assertEquals(firstVersion, command(false, "Status").getJSONObject("model").getString("version"))
            // Trigger a fresh request after rollback in the same external editor.
            fresh(By.clazz("android.widget.EditText").pkg("org.mywubi.acceptancehost")).text = ""
            key("w"); key("空格")
            fresh(By.desc(Pattern.compile("候选 图书馆(?:，.*)?")).pkg("org.mywubi")).click()
            expectText("明天去图书馆")
            assertFalse(device.wait(Until.hasObject(By.desc(Pattern.compile("候选 查资料(?:，.*)?")).pkg("org.mywubi")), 1200))
            assertEquals(records,command(false,"Status").getJSONObject("data").getInt("records"))
        } finally {
            device.unfreezeRotation()
            command(true,"Close")
            save(initial,store.readConfig().getLong("version"))
            data.deleteRecursively();if(backup.exists())check(backup.renameTo(data));table.delete()
        }
    }
}
