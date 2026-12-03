package org.mywubi

import android.os.Bundle
import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.*
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.File

class QuickWordHostTest {
    private val ins = InstrumentationRegistry.getInstrumentation()
    private val device = UiDevice.getInstance(ins)
    private val host = "org.mywubi.acceptancehost"
    private fun editor() = ins.uiAutomation.rootInActiveWindow?.let { root ->
        fun find(node:AccessibilityNodeInfo):AccessibilityNodeInfo? {
            if(node.isEditable && node.packageName==host) return node
            for(i in 0 until node.childCount) node.getChild(i)?.let { find(it)?.let { found -> return found } }
            return null
        }
        find(root)
    } ?: error("外部编辑框未获得焦点")
    private fun select(start:Int,end:Int) {
        assertTrue(editor().performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, Bundle().apply {
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT,start)
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT,end)
        }))
        device.waitForIdle()
    }
    private fun button(text:String) = device.wait(Until.findObject(By.text(text)),8000) ?: error("缺少按钮 $text")
    private fun clickLabel(label:String) {
        button(label)
        val windows=ins.uiAutomation.windows
        for (window in windows) {
            for (node in window.root?.findAccessibilityNodeInfosByText(label).orEmpty()) {
                if (node.text?.toString() != label) continue
                var target:AccessibilityNodeInfo?=node
                while (target != null && !target.isClickable) target=target.parent
                if (target?.performAction(AccessibilityNodeInfo.ACTION_CLICK)==true) return
            }
        }
        button(label).click()
    }
    private fun tool() {
        device.wait(Until.findObject(By.desc("特殊输入").enabled(true)),12000)?.click() ?: error("缺少键盘工具栏")
        button("快速造词").click()
        assertNotNull(device.wait(Until.findObject(By.text("退格").hasAncestor(By.clickable(true).enabled(true), 3)),10000))
    }
    private fun original(text:String,start:Int,end:Int) {
        val e=editor()
        assertEquals(text,e.text.toString())
        assertEquals(start,e.textSelectionStart)
        assertEquals(end,e.textSelectionEnd)
    }

    @Test fun selectedWordLivesOnlyInPanelAndSavedCodeCommitsInExternalEditor() {
        val store=EngineStore(ins.targetContext)
        val configPath=store.configFile
        val directory=java.nio.file.Files.createTempDirectory(configPath.parentFile!!.toPath(),"quick-word-").toFile()
        val table=File(directory,"fixture.dict")
        table.writeText("---\nphrase: { mode: wubi }\n---\naaaa\t甲\t90\nbbbb\t乙\t80\naabb\t原词\t20\n")
        val user=File(directory,"user.dict")
        val initial=store.readConfig()
        val old=initial.getJSONObject("config")
        val cfg=JSONObject(old.toString())
        cfg.getJSONObject("dictionary").put("system_table",table.path).put("user_table",user.path).put("enable_user_dict",true)
        cfg.getJSONObject("basic").put("auto_commit_unique",false)
        NativeHandle(initial.getLong("version")).use { version ->
            NativeHandle(store.saveConfig(cfg,version.value).getLong("version")).close()
        }
        try {
            device.executeShellCommand("am start -S -n $host/.EditorActivity")
            val field=device.wait(Until.findObject(By.pkg(host).clazz("android.widget.EditText")),12000)!!
            field.text="前甲乙后"
            field.click()
            select(1,3)
            tool()
            assertTrue(button("编码　aabb").isEnabled)
            assertNotNull(button("同码候选　原词"))
            clickLabel("退格")
            button("取消").click()
            original("前甲乙后",1,3)
            tool()
            button("编码　aabb")
            clickLabel("退格")
            button("编码　aab")
            assertTrue(user.mkdir())
            button("保存").click()
            assertNotNull(device.wait(Until.findObject(By.textContains("user.dict")),5000))
            assertTrue(user.delete())
            button("保存").click()
            assertNotNull(device.wait(Until.findObject(By.desc("特殊输入")),15000))
            original("前甲乙后",1,3)
            assertEquals(1,user.readLines().count { it.startsWith("aab\t甲乙\t") })
            select(4,4)
            for (key in listOf("a","a","b")) device.wait(Until.findObject(By.desc(key).enabled(true)),5000)!!.click()
            device.wait(Until.findObject(By.desc("空格")),5000)!!.click()
            device.waitForIdle()
            original("前甲乙后甲乙",6,6)
            tool()
            assertNotNull(button("词语　待输入"))
            button("a").click()
            button("加入原文　a").click()
            assertNotNull(button("词语　a"))
            device.executeShellCommand("am start -S -n $host/.EditorActivity")
            assertNotNull(device.wait(Until.findObject(By.desc("特殊输入")),15000))
            assertFalse(device.hasObject(By.text("词语　a")))
            device.executeShellCommand("am start -S -n $host/.EditorActivity --ez denySelection true")
            val restricted=device.wait(Until.findObject(By.pkg(host).clazz("android.widget.EditText")),12000)!!
            restricted.text="前甲乙后"
            restricted.click()
            select(1,3)
            tool()
            assertNotNull(button("词语　待输入"))
            button("a").click()
            button("加入原文　a").click()
            button("取消").click()
            original("前甲乙后",1,3)
        } catch (failure: Throwable) {
            device.dumpWindowHierarchy(File(ins.targetContext.filesDir,"quick-failure.xml"))
            throw failure
        } finally {
            val current=store.readConfig()
            NativeHandle(current.getLong("version")).use { version ->
                NativeHandle(store.saveConfig(old,version.value).getLong("version")).close()
            }
        }
    }
}
