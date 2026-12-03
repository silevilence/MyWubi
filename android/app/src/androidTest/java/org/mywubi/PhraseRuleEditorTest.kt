package org.mywubi

import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.*
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.File

class PhraseRuleEditorTest {
    @Test fun fourthCharacterAndLastCharacterSurviveSavingInTheTableEditor() {
        val app=InstrumentationRegistry.getInstrumentation().targetContext
        val device=UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
        val store=EngineStore(app)
        val initial=store.readConfig()
        val old=initial.getJSONObject("config")
        val root=java.nio.file.Files.createTempDirectory(store.configFile.parentFile!!.toPath(),"phrase-editor-").toFile()
        val table=File(root,"scheme.dict")
        table.writeText("---\nphrase:\n  mode: custom\n  rules:\n    - {min: 4, max: 0, segments: [{character: 4, first: 1, last: 2}]}\n---\naaaa\t甲\nbbbb\t乙\ncccc\t丙\ndddd\t丁\nefee\t戊\n")
        val cfg=JSONObject(old.toString())
        cfg.getJSONObject("dictionary").put("system_table",table.path)
        NativeHandle(initial.getLong("version")).use { version ->
            NativeHandle(store.saveConfig(cfg,version.value).getLong("version")).close()
        }
        fun reveal(selector:UiSelector) {
            val scroll=UiSelector().packageName(app.packageName).scrollable(true)
            val container=device.findObject(scroll)
            for (forward in listOf(true,false)) {
                for (step in 0 until 24) {
                    if(device.findObject(selector).exists()) return
                    if(!container.exists()) break
                    val bounds=container.visibleBounds
                    val x=bounds.left+bounds.width()*4/5
                    val top=bounds.top+bounds.height()/3
                    val bottom=bounds.top+bounds.height()*2/3
                    device.swipe(x,if(forward) bottom else top,x,if(forward) top else bottom,25)
                    android.os.SystemClock.sleep(160)
                }
            }
            if (!device.findObject(selector).exists()) {
                device.dumpWindowHierarchy(File(app.filesDir,"phrase-test.xml"))
                error("找不到 $selector")
            }
        }
        fun showText(text:String) = reveal(UiSelector().text(text))
        fun clickControl(label:String) {
            fun click(node:android.view.accessibility.AccessibilityNodeInfo):Boolean {
                if(node.contentDescription==label || node.text?.toString()==label) {
                    var action:android.view.accessibility.AccessibilityNodeInfo?=node
                    while(action!=null && !action.isClickable) action=action.parent
                    if(action?.performAction(android.view.accessibility.AccessibilityNodeInfo.ACTION_CLICK)==true) return true
                }
                return (0 until node.childCount).any { i -> node.getChild(i)?.let(::click)==true }
            }
            assertTrue(label,click(InstrumentationRegistry.getInstrumentation().uiAutomation.rootInActiveWindow))
        }
        fun sample(expected:String) {
            val selector=UiSelector().description("试算示例词")
            reveal(selector)
            val field=device.findObject(By.desc("试算示例词"))
            val box=field.visibleBounds
            val input=device.findObjects(By.clazz("android.widget.EditText")).first {
                android.graphics.Rect.intersects(it.visibleBounds,box)
            }
            input.click()
            val focused=device.wait(Until.findObject(By.clazz("android.widget.EditText").focused(true)),5000) ?: input
            focused.text="甲乙丙丁戊"
            device.waitForIdle()
            if(device.hasObject(By.desc("收起键盘"))) device.pressBack()
            showText("推荐编码　$expected")
        }
        fun open() {
            device.wait(Until.findObject(By.desc("选择要编辑的码表或词库").enabled(true)),15000)!!.click()
            device.wait(Until.findObject(By.textStartsWith("当前码表：")),5000)!!.click()
            device.wait(Until.hasObject(By.text("码表元数据")),10000)
            showText("造词规则与试算"); clickControl("造词规则与试算")
            assertTrue(device.wait(Until.hasObject(By.text("收起造词规则")),5000))
        }
        try {
            ActivityScenario.launch(LibraryActivity::class.java).use {
                open();sample("dd")
                reveal(UiSelector().description("取末字"))
                clickControl("取末字")
                showText("推荐编码　ef")
                showText("保存更改"); clickControl("保存更改")
                device.wait(Until.hasObject(By.textContains("已保存")),10000)
                it.onActivity { activity ->
                    val model=androidx.lifecycle.ViewModelProvider(activity)[LibraryModel::class.java]
                    assertFalse(model.message,model.dirty)
                }
            }
            ActivityScenario.launch(LibraryActivity::class.java).use { open();sample("ef") }
        } catch (failure: Throwable) {
            device.dumpWindowHierarchy(File(app.filesDir,"rule-failure.xml"))
            throw failure
        } finally {
            val current=store.readConfig()
            NativeHandle(current.getLong("version")).use { version ->
                NativeHandle(store.saveConfig(old,version.value).getLong("version")).close()
            }
        }
    }
}
