package org.mywubi

import android.content.ComponentName
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.File

class RepeatKeyHostTest {
    @Test fun sharedKeySwitchesBetweenRecentCommitsAndWildcardInAnEditor() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val app = instrumentation.targetContext
        val device = UiDevice.getInstance(instrumentation)
        val previousIme = device.executeShellCommand("settings get secure default_input_method").trim()
        val store = EngineStore(app)
        val original = store.readConfig()
        NativeHandle(original.getLong("version")).close()
        val table = File.createTempFile("repeat-key-", ".dict", app.cacheDir)
        table.writeText("---\nrepeat_key: z\nwildcard_key: z\n---\na\t甲\nb\t乙\nba\t丙\n")
        val config = JSONObject(original.getJSONObject("config").toString())
        config.getJSONObject("dictionary").put("system_table", table.path).put("enable_user_dict", false)
        config.getJSONObject("basic").put("candidate_count", 2).put("auto_commit_unique", false)
        fun save(value: JSONObject) {
            NativeHandle(store.readConfig().getLong("version")).use { current ->
                NativeHandle(store.saveConfig(value, current.value).getLong("version")).close()
            }
        }
        fun key(label: String) {
            requireNotNull(findFresh(device, By.pkg(app.packageName).desc(label).enabled(true), 6000)) { label }.click()
        }
        val restoreLayout = useBuiltInLayoutForTest(store.configFile)
        try {
            save(config)
            val ime = ComponentName(app, MyWubiService::class.java).flattenToShortString()
            device.executeShellCommand("ime enable $ime")
            device.executeShellCommand("ime set $ime")
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                lateinit var editor: EditText
                scenario.onActivity { activity ->
                    editor = EditText(activity)
                    activity.setContentView(editor)
                    editor.requestFocus()
                    editor.post { activity.getSystemService(InputMethodManager::class.java).showSoftInput(editor, 0) }
                }
                fun expect(value: String) {
                    assertTrue("Editor should contain $value", awaitHostText(device, By.clazz(EditText::class.java).focused(true), value, 5000))
                }
                requireNotNull(findFresh(device, By.pkg(app.packageName).desc("a"), 10000))
                device.findObject(By.pkg(app.packageName).desc("英 → 中"))?.click()
                for ((letter, word) in listOf("a" to "甲", "b" to "乙", "a" to "甲")) {
                    key(letter)
                    key("候选 $word")
                }
                expect("甲乙甲")
                key("a")
                key("，")
                key("。")
                val written = "甲乙甲甲，。"
                expect(written)
                key("z")
                expect(written + "z")
                fun history() = device.findObjects(By.pkg(app.packageName).descStartsWith("候选 "))
                    .sortedBy { it.visibleBounds.left }.map { it.contentDescription }
                assertEquals(listOf("候选 甲", "候选 乙"), history())
                key("a")
                expect(written + "za")
                assertEquals(listOf("候选 丙"), history())
                key("退格")
                expect(written + "z")
                key("候选 乙")
                val result = written + "乙"
                expect(result)
                scenario.onActivity {
                    assertTrue(editor.hasFocus())
                    assertEquals(result.length, editor.selectionStart)
                    assertEquals(result.length, editor.selectionEnd)
                }
            }
        } finally {
            device.executeShellCommand("ime set $previousIme")
            restoreLayout()
            save(original.getJSONObject("config"))
            table.delete()
        }
    }
}
