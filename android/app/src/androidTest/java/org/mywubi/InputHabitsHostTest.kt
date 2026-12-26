package org.mywubi

import android.os.SystemClock
import android.text.InputType
import android.view.KeyEvent
import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.BySelector
import androidx.test.uiautomator.UiDevice
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Assume.assumeFalse
import org.junit.Test
import java.io.File

/** Runs with -PacceptanceHost=true and the external editor APK installed. */
class InputHabitsHostTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val app = instrumentation.targetContext
    private val device = UiDevice.getInstance(instrumentation)
    private val store = EngineStore(app)
    private val field = By.clazz("android.widget.EditText").pkg("org.mywubi.acceptancehost")
    private val report = File(app.filesDir, "input-habits.jsonl")

    private fun await(message: String, condition: () -> Boolean) {
        val limit = SystemClock.uptimeMillis() + 18_000
        do {
            instrumentation.uiAutomation.clearCache()
            if (condition()) return
            SystemClock.sleep(90)
        } while (SystemClock.uptimeMillis() < limit)
        device.dumpWindowHierarchy(File(app.filesDir, "input-habits-failure.xml"))
        fail(message + "，宿主内容 " + device.findObject(field)?.text)
    }

    private fun click(selector: BySelector, label: String) {
        await("未找到 $label") { device.hasObject(selector) }
        device.findObject(selector).actionNode().click()
    }

    private fun key(label: String) = click(By.desc(label).pkg("org.mywubi").clickable(true), label)
    private fun keys(vararg labels: String) = labels.forEach(::key)
    private fun button(label: String) = click(By.text(label).pkg("org.mywubi"), label)

    private fun host(text: String, selectionStart: Int = text.length) {
        // The keyboard and the external editor are separate accessibility windows.
        await("宿主正文、焦点或选区不符，预期 $text") {
            val node = instrumentation.uiAutomation.windows.asSequence()
                .mapNotNull { it.root?.findFocus(AccessibilityNodeInfo.FOCUS_INPUT) }
                .firstOrNull { it.packageName == "org.mywubi.acceptancehost" && it.isFocused }
                ?: return@await false
            val actual = node.text?.toString().orEmpty()
            val start = node.textSelectionStart
            val end = node.textSelectionEnd
            if (actual != text || start != selectionStart || end != text.length) return@await false
            report.appendText(JSONObject().put("text", actual).put("focused", node.isFocused)
                .put("start", start).put("end", end).toString() + "\n")
            true
        }
    }

    private fun config(): JSONObject {
        val result = store.readConfig()
        NativeHandle(result.getLong("version")).close()
        return result.getJSONObject("config")
    }

    private fun save(value: JSONObject) {
        NativeHandle(store.readConfig().getLong("version")).use {
            NativeHandle(store.saveConfig(value, it.value).getLong("version")).close()
        }
    }

    private fun openEditor(parameters: String = "") {
        device.executeShellCommand("am force-stop org.mywubi.acceptancehost")
        device.executeShellCommand("am start -W -n org.mywubi.acceptancehost/.EditorActivity $parameters")
        click(field, "独立宿主编辑框")
        await("新设置未生效") {
            EngineUpdates.preferences(app).let { it.getString("applied", null) == it.getString("requested", null) } &&
                (device.hasObject(By.desc("q")) || device.hasObject(By.desc("英 → 中")))
        }
        if (device.hasObject(By.desc("英 → 中"))) key("英 → 中")
        // An empty EditText may have no selection until the first edit.
        await("初始编辑框必须为空且有焦点") {
            device.findObject(field)?.let { it.isFocused && it.text.isNullOrEmpty() } == true
        }
    }

    @Test fun punctuationSettingsConfirmCancelAndRestore() {
        // A personal draft takes precedence over a UI acceptance run.
        assumeFalse(File(app.filesDir, "settings-draft.json").exists())
        val original = config()
        val landscape = InstrumentationRegistry.getArguments().getString("layout_orientation") == "landscape"
        val clean = JSONObject(original.toString())
        clean.getJSONObject("basic").put("punctuation", JSONArray())
        fun saved() = config().getJSONObject("basic").getJSONArray("punctuation")
        fun open() {
            clickSetting(device, "自定义标点")
            await("成对引号操作") { device.hasObject(By.text("使用成对引号")) }
        }
        try {
            save(clean)
            ActivityScenario.launch(MainActivity::class.java).use {
                if (landscape) {
                    device.setOrientationLeft()
                    await("设置页应为横屏") { device.displayWidth > device.displayHeight }
                }
                open()
                device.dumpWindowHierarchy(File(app.filesDir, "input-habits-settings.xml"))
                assertTrue("未修改标点时只应显示确定", device.hasObject(By.text("确定")))
                val edit = By.clazz("android.widget.EditText").pkg("org.mywubi")
                device.findObject(edit).text = "——"
                await("修改第一个半角输出") { device.hasObject(By.text("确定并保存")) }
                click(By.text("恢复本项").enabled(true), "恢复修改的标点")
                await("手动修改还原后不再提示保存") { device.hasObject(By.text("确定")) }
                button("使用成对引号")
                button("取消")
                await("取消后仍有保存操作") { !device.hasObject(By.text("使用成对引号")) }
                assertEquals(0, saved().length())
                open()
                button("使用成对引号")
                click(By.text("恢复本项").enabled(true), "恢复单引号")
                button("确定并保存")
                await("确认后自动保存") { saved().length() == 1 }
                val row = saved().getJSONObject(0)
                assertEquals("\"", row.getString("key"))
                assertEquals("“", row.getString("half"))
                assertEquals("“", row.getString("full"))
                open()
                button("恢复全部默认")
                button("确定并保存")
                await("恢复全部默认并保存") { saved().length() == 0 }
            }
        } finally {
            try {
                save(original)
            } finally {
                if (landscape) {
                    device.setOrientationNatural()
                    device.unfreezeRotation()
                }
            }
        }
    }

    @Test fun typedTextSelectionAndPunctuation() {
        val original = config()
        val previousIme = device.executeShellCommand("settings get secure default_input_method").trim()
        val enabled = device.executeShellCommand("ime list -s").lines()
        val ime = "org.mywubi/.MyWubiService"
        report.writeText("")
        try {
            device.wakeUp()
            device.executeShellCommand("wm dismiss-keyguard")
            device.executeShellCommand("ime enable $ime")
            device.executeShellCommand("ime set $ime")
            val current = JSONObject(original.toString())
            current.getJSONObject("dictionary").put("system_table", "tables/wubi86.dict")
                .put("enable_user_dict", false)
            val symbols = JSONArray()
            fun mapping(key: String, half: String, full: String, second: Boolean = false) {
                symbols.put(JSONObject().put("key", key).put("half", half).put("full", full).put("second", second))
            }
            mapping(",", "——", "※")
            mapping("/", "／", "∕")
            mapping("\"", "“", "「")
            mapping("\"", "”", "」", true)
            val basic = current.getJSONObject("basic")
            basic.put("auto_commit_unique", false).put("uppercase_english", "shift")
                .put("character_width", "half")
                .put("ascii_punctuation_after_digit", true).put("punctuation", symbols)
            current.put("prediction", JSONObject()).put("personal", JSONObject())
                .put("frequency", JSONObject()).put("shortcuts", JSONObject())
            save(current)
            openEditor()
            keys("小写", "M", "y", "小写", "W", "u", "b", "i")
            key("换行")
            host("MyWubi")
            keys("a", "空格")
            host("MyWubi工")
            keys("小写", "M", "取消临时英文")
            host("MyWubi工")
            key("拼音")
            for (c in "beijing") key(c.toString())
            click(By.descStartsWith("候选 北京").pkg("org.mywubi"), "北京")
            host("MyWubi工北京")
            key("——")
            host("MyWubi工北京——")
            keys("符号", "“", "”", "／", "ABC")
            host("MyWubi工北京——“”／")
            key("特殊输入")
            button("切换到全角")
            keys("※", "123", "1", "2", "3", "ABC", "空格")
            host("MyWubi工北京——“”／※１２３　")
            val beforeReplacement = "MyWubi工北京——“”／※１２３　工"
            keys("a", "空格")
            host(beforeReplacement)
            key("特殊输入")
            button("切换到半角")
            await("半角按键尚未恢复") { device.hasObject(By.desc("——")) }
            device.waitForIdle()
            assertTrue(device.pressKeyCode(KeyEvent.KEYCODE_A, KeyEvent.META_CTRL_ON))
            host(beforeReplacement, selectionStart = 0)
            keys("123", "3", "ABC", ".", "123", "1", "4", "ABC")
            host("3.14")
            symbols.getJSONObject(0).put("half", "；")
            save(current)
            key("；")
            host("3.14；")
            val url = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            openEditor("--ei inputType $url")
            keys("/", ".")
            host("/.")
        } finally {
            device.executeShellCommand("am force-stop org.mywubi.acceptancehost")
            if (previousIme.contains('/')) device.executeShellCommand("ime set $previousIme")
            if (ime !in enabled) device.executeShellCommand("ime disable $ime")
            save(original)
        }
    }
}
