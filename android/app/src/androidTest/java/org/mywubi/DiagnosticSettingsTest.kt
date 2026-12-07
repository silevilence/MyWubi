package org.mywubi

import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.*
import org.junit.Assert.*
import org.junit.Test

class DiagnosticSettingsTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val app = instrumentation.targetContext
    private val device = UiDevice.getInstance(instrumentation)
    private fun node(by: BySelector): UiObject2 {
        instrumentation.uiAutomation.clearCache()
        return device.wait(Until.findObject(by), 15000) ?: run {
            device.dumpWindowHierarchy(java.io.File(app.filesDir, "diagnostics-ui-failure.xml"))
            error("未找到 $by")
        }
    }

    @Test fun searchFilterRefreshAndExportFromSettings() {
        val key = "logtest" + System.currentTimeMillis()
        fun append(level: DiagnosticLevel, label: String) {
            DiagnosticLog.record(app, DiagnosticSource.ENGINE, level, "$key $label")
        }
        append(DiagnosticLevel.WARN, "warning")
        append(DiagnosticLevel.INFO, "info")
        device.executeShellCommand("am start -W -f 0x10008000 -n ${app.packageName}/org.mywubi.MainActivity")
        selectSettingsTab(device, "诊断日志")
        val field = node(By.clazz("android.widget.EditText").pkg(app.packageName))
        field.text = key
        node(By.textContains("匹配 2 /"))
        node(By.desc("级别")).click()
        node(By.text("警告及错误")).click()
        node(By.textContains("匹配 1 /"))
        node(By.desc("时间")).click()
        node(By.text("最近一小时")).click()
        node(By.desc("来源")).click()
        node(By.text("输入引擎")).click()
        append(DiagnosticLevel.ERROR, "new")
        node(By.text("刷新")).click()
        node(By.textContains("匹配 2 /"))
        node(By.text("导出当前结果")).click()
        fun saveAndRead(name: String): String {
            val confirm = node(By.res("android", "button1"))
            val title = node(By.clazz("android.widget.EditText").pkg(java.util.regex.Pattern.compile(".*documentsui")))
            title.text = "$name.txt"
            node(By.text("$name.txt"))
            confirm.click()
            node(By.textStartsWith("已导出 "))
            val path = "/sdcard/Download/$name.txt"
            return device.executeShellCommand("cat $path").also {
                assertTrue("未读到导出日志: $path", it.contains(key))
                device.executeShellCommand("rm $path")
            }
        }
        val text = saveAndRead(key)
        node(By.text("已导出 2 条记录"))
        assertTrue(text.contains("$key warning"))
        assertTrue(text.contains("$key new"))
        assertFalse(text.contains("$key info"))
        fieldFromPage().text = key + "none"
        node(By.textContains("没有匹配的记录"))
        node(By.text("导出当前结果")).click()
        device.waitForIdle()
        node(By.textContains("没有匹配的记录"))
        node(By.text("导出全部日志")).click()
        val all = saveAndRead(key + "all")
        assertTrue(all.contains("$key info"))
        assertTrue(all.contains("$key new"))
        node(By.text("导出全部日志")).click()
        node(By.res("android", "button1"))
        device.pressBack()
        node(By.textContains("没有匹配的记录"))
    }

    private fun fieldFromPage() = node(By.clazz("android.widget.EditText").pkg(app.packageName))
}
