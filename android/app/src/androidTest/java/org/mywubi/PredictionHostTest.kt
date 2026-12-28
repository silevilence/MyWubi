package org.mywubi

import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.util.regex.Pattern

class PredictionHostTest {
    @Test fun generatedDictionaryExternalWordsAppendInTheRealHost() = runHost(true, generated=true)
    @Test fun coldQwenDeadlineIsReportedInRealHost() = runHost(true, generated=true, coldDeadline=true)
    @Test fun qwenPublishesASelectableWordAndReportsTheDevice() = runHost(true, generated=true, verifyDevice=true)
    @Test fun preloadedModelRecoversAfterImeHideAndMemoryTrim() = runHost(true, lifecycle=true)
    @Test fun confirmedWordsPredictAndNewCodesOrExternalEditsDiscardSuggestions() = runHost(false)
    @Test fun modelScoredPredictionsUseTheConfirmedHostCommitPath() = runHost(true)
    @Test fun lowConfidenceModelFallsBackToDictionary() = runHost(true,true)
    @Test fun missingPersonalAndGeneralModelsFallBackToSelectableDictionary() = runHost(false, missing = true)
    @Test fun automaticDeviceFallbackCommitsAndDiscardsStalePredictions() = runHost(true, deviceFallback=true)
    private fun runHost(withModel:Boolean,rejectModel:Boolean=false,generated:Boolean=false,lifecycle:Boolean=false,deviceFallback:Boolean=false,coldDeadline:Boolean=false,verifyDevice:Boolean=false,missing:Boolean=false) {
        val instrumentation=InstrumentationRegistry.getInstrumentation()
        val context=instrumentation.targetContext
        if (deviceFallback) org.junit.Assume.assumeTrue(context.packageName == "org.mywubi.npuaccept")
        val device=UiDevice.getInstance(instrumentation)
        val store=EngineStore(context)
        val loaded=store.readConfig()
        val original=JSONObject(loaded.getJSONObject("config").toString())
        val fixture=File(context.filesDir,"mi-prediction-test.dict")
        // Use a normal dictionary with both a single character and its complete word.
        fixture.writeText("---\ndisplay_name: 预测验收\n---\nb\t北\t100\nbj\t北京\t50\nt\t天气\t100\np\t预报\t100\nf\t五一\t100\nm\t分钟\t100\nw\t明天去\t100\n")
        val config=JSONObject(original.toString())
        if(generated) fixture.appendText("v\t北京\t100\nz\t工作结束了。\t100\nd\t图书\t100\n")
        config.getJSONObject("dictionary").put("system_table",fixture.absolutePath).put("enable_user_dict",false)
        config.getJSONObject("basic").put("auto_commit_unique",false)
        config.put("prediction",JSONObject().put("enabled",true))
        if (!withModel && !missing) {
            config.put("expressions", JSONObject().put("greek", JSONObject().put("search", true)))
        }
        config.getJSONObject("personal").put("predict", missing || verifyDevice)
        if (missing) config.getJSONObject("prediction")
            .put("model", JSONObject().put("id","absent-test-model").put("version","v1"))
            .put("wait_ms",1000).put("display_limit",1)
        var selection: JSONObject? = null
        var imported = false
        if(withModel) {
            val features=JSONObject(NativeBridge.inference("{\"op\":\"Features\"}".toByteArray()).toString(Charsets.UTF_8)).getJSONObject("value")
            org.junit.Assume.assumeTrue(features.getBoolean(if(generated) "llama" else "onnx"))
            if (!generated) org.junit.Assume.assumeTrue("install the pinned ONNX component first", OnnxComponent.location(context).isFile)
            val source=if(generated) File(context.filesDir,"mi-generation-package") else ModelBackendTest().fixture(if(rejectModel) 0.0 else -100.0)
            org.junit.Assume.assumeTrue("provision licensed generation package",File(source,"manifest.json").isFile)
            val manifest = JSONObject(File(source,"manifest.json").readText())
            selection = JSONObject().put("id", manifest.getString("id")).put("version", manifest.getString("version"))
            val installed = File(store.configFile.parentFile, "models/${manifest.getString("id")}--${manifest.getString("version")}/manifest.json")
            if (installed.isFile) {
                assertEquals("fixture manifest must match the existing package", manifest.getJSONArray("files").toString(),
                    JSONObject(installed.readText()).getJSONArray("files").toString())
            } else {
                ModelCatalog(context).call("Import","source" to source.absolutePath)
                imported = true
            }
            config.getJSONObject("prediction").put("wait_ms",if(coldDeadline) 200 else 1000).put("max_candidates",if(generated) 1 else 8)
                .put("threads",if(generated) InstrumentationRegistry.getArguments().getString("model_threads","2").toInt().also {require(it in 1..4)} else 2)
                .put("loading",if((generated && !coldDeadline) || lifecycle) "preload_keep" else "on_demand")
                .put("model",selection)
        }
        var fallbackReason: String? = null
        if (deviceFallback) {
            val prediction = config.getJSONObject("prediction").put("device","auto")
            val installed = File(store.configFile.parentFile,"models/instrumented-counts--v1")
            val deadline = android.os.SystemClock.elapsedRealtime() + 15000
            while (OnnxRuntime.status.value != OnnxRuntime.State.Ready && android.os.SystemClock.elapsedRealtime() < deadline)
                android.os.SystemClock.sleep(25)
            assertEquals(OnnxRuntime.State.Ready, OnnxRuntime.status.value)
            val detection = NpuDetection.detect(context, OnnxRuntime.State.Ready)
            val realDevice = InstrumentationRegistry.getArguments().getString("npu_real_fallback") == "true"
            // The injected case leaves the real CPU component available.
            if (!realDevice) detection.put("backend", false)
            val report = NpuValidation.run(context, installed, prediction, detection)
            fallbackReason = report.getString("reason")
            if (realDevice) assertTrue(report.toString(), fallbackReason.startsWith("NNAPI_LOAD"))
            else assertEquals("NNAPI_UNAVAILABLE", fallbackReason)
        }
        fun save(value:JSONObject,version:Long) {
            NativeHandle(version).use { v -> NativeHandle(store.saveConfig(value,v.value).getLong("version")).close() }
        }
        fun key(label:String) {
            requireNotNull(findFresh(device,By.desc(label).pkg(context.packageName).clickable(true),10000)) { "Missing key $label" }.click()
        }
        fun candidate(text:String) {
            val selector=By.desc(Pattern.compile("候选 ${Pattern.quote(text)}(?:，.*)?")).pkg(context.packageName)
            val item=findFresh(device,selector,10000)
            if (item==null) {
                val visible=device.findObjects(By.pkg(context.packageName).descStartsWith("候选 ")).map { it.contentDescription }
                error("Missing candidate $text. Visible candidates: $visible, editor: ${device.findObject(By.clazz("android.widget.EditText"))?.text}")
            }
            item.click()
        }
        val externalHost=InstrumentationRegistry.getArguments().getString("prediction_host")=="editor"
        val editorSelector=By.clazz("android.widget.EditText").apply { if(externalHost) pkg("org.mywubi.acceptancehost") }
        fun resetEditor(text:String="") {
            requireNotNull(findFresh(device,editorSelector,10000)).text=text
            if(externalHost) focusExternalEditor(device) else requireNotNull(findFresh(device,editorSelector,10000)).click()
        }
        fun expect(text:String) {
            assertTrue("host text $text",awaitHostText(device,editorSelector,text,10000))
        }
        fun expectPrediction(visible:Boolean) {
            val end=android.os.SystemClock.uptimeMillis()+10000
            var actual=false
            do {
                instrumentation.uiAutomation.clearCache()
                actual=device.hasObject(By.desc("字词预测"))
                if(actual==visible) return
                android.os.SystemClock.sleep(100)
            } while(android.os.SystemClock.uptimeMillis()<end)
            device.takeScreenshot(File(context.filesDir,"prediction-failed-${if(withModel) "model" else "lexicon"}.png"))
            device.dumpWindowHierarchy(File(context.filesDir,"prediction-failed-${if(withModel) "model" else "lexicon"}.xml"))
            val status=if(withModel) NativeBridge.inference("{\"op\":\"Status\"}".toByteArray()).toString(Charsets.UTF_8) else "lexicon"
            assertEquals("prediction visibility; worker=$status; last=${LastPredictionDevice.entry}",visible,actual)
        }
        try {
            save(config,loaded.getLong("version"))
            val ime = android.content.ComponentName(context, MyWubiService::class.java).flattenToShortString()
            device.executeShellCommand("ime enable $ime")
            device.executeShellCommand("ime set $ime")
            if(externalHost) {
                device.executeShellCommand("am force-stop org.mywubi.acceptancehost")
                device.executeShellCommand("am start -n org.mywubi.acceptancehost/.EditorActivity")
            } else {
                device.executeShellCommand("am force-stop com.android.settings")
                device.executeShellCommand("am force-stop com.google.android.settings.intelligence")
                device.executeShellCommand("am start -a android.settings.SETTINGS")
                val search=device.wait(Until.findObject(By.res("com.android.settings","search_action_bar")),15000)
                assertNotNull("Settings search must be available before IME acceptance",search)
                search.click()
            }
            val field=requireNotNull(findFresh(device,editorSelector,15000))
            resetEditor()
            assertNotNull(findFresh(device,By.desc("b").pkg(context.packageName).enabled(true),15000))
            if(device.hasObject(By.desc("英 → 中"))) key("英 → 中")
            if(coldDeadline) {
                key("v");candidate("北京");expect("北京")
                val end = android.os.SystemClock.uptimeMillis() + 3000
                while (LastPredictionDevice.entry == null && android.os.SystemClock.uptimeMillis() < end)
                    android.os.SystemClock.sleep(25)
                assertTrue(LastPredictionDevice.entry.toString(),
                    LastPredictionDevice.entry?.optString("outcome")?.contains("超过 200 毫秒") == true)
                expectPrediction(true)
                assertTrue(LastPredictionDevice.path.orEmpty().contains("词典 · 命中"))
                candidate("市");expect("北京市")
                return
            }
            if(generated) {
                val readyDeadline=android.os.SystemClock.uptimeMillis()+30000
                var ready=false
                while(android.os.SystemClock.uptimeMillis()<readyDeadline) {
                    val status=JSONObject(NativeBridge.inference("{\"op\":\"Status\"}".toByteArray()).toString(Charsets.UTF_8))
                    if(status.optString("value")=="Ready") {ready=true;break}
                    android.os.SystemClock.sleep(50)
                }
                assertTrue("generation preload must finish before measuring prediction",ready)
                // A dictionary fallback has the same UI and can even show
                // the same word. Verify who produced each visible result.
                val trace = File(context.filesDir, if (verifyDevice) "generation-device.txt" else "generation-chain.txt")
                trace.writeText("")
                fun generatedAnswer(): Boolean {
                    val last = LastPredictionDevice.entry
                    trace.appendText("${LastPredictionDevice.path} · $last\n")
                    return last?.optString("outcome") == "已显示预测候选"
                }
                // Each attempt is a fresh acknowledged commit; late responses
                // from a cold load must not be used to pass this assertion.
                for(attempt in 0..2) {
                    resetEditor();key("v");candidate("北京");expect("北京")
                    expectPrediction(true)
                    if (generatedAnswer()) break
                }
                val last = requireNotNull(LastPredictionDevice.entry)
                assertEquals(trace.readText(), "已显示预测候选", last.getString("outcome"))
                if (verifyDevice) {
                    assertTrue(LastPredictionDevice.path.orEmpty().contains("个人预测"))
                    assertEquals(trace.readText(), "CPU", last.optString("actual"))
                    candidate("市");expect("北京市")
                    return
                }
                candidate("市");expect("北京市")
                key("b");expect("北京市b")
                expectPrediction(false)
                candidate("北");expect("北京市北")
                field.text="外部编辑";device.pressKeyCode(android.view.KeyEvent.KEYCODE_MOVE_END)
                expectPrediction(false)
                // Quantized decoding differs between CPU backends. Both fixtures require
                // two model-only selections and exact readback from the independent editor.
                val books = InstrumentationRegistry.getArguments().getString("generation_chain") == "books"
                val seed = if (books) "图书" else "天气"
                val first = if (books) "作者" else "晴朗"
                val second = if (books) "出版社" else "多云"
                resetEditor();key(if (books) "d" else "t");candidate(seed);expect(seed)
                for ((word, expected) in listOf(first to seed + first, second to seed + first + second)) {
                    expectPrediction(true)
                    if (!generatedAnswer()) fail(trace.readText())
                    candidate(word)
                    expect(expected)
                }
                device.takeScreenshot(File(context.filesDir,"generation-chain-host.png"))
                resetEditor();key("z");candidate("工作结束了。");expect("工作结束了。")
                android.os.SystemClock.sleep(1100);expectPrediction(false)
                key("空格");key("b");expect("工作结束了。 b")
                candidate("北");expect("工作结束了。 北")
                device.takeScreenshot(File(context.filesDir,"generation-host.png"))
                return
            }
            key("b"); candidate("北"); expect("北")
            if (rejectModel || missing) {
                expectPrediction(true)
                val path = LastPredictionDevice.path.orEmpty()
                assertTrue(path, path.endsWith("词典 · 命中"))
                if (missing) {
                    assertTrue(path, path.contains("个人预测") && path.contains("absent-test-model"))
                    assertEquals(1, device.findObjects(By.descStartsWith("候选 ").pkg(context.packageName)).size)
                }
                if (rejectModel) assertTrue(path, path.contains("置信度不足"))
                key("空格");expect("北京")
                val editor = requireNotNull(findFresh(device, editorSelector, 5000))
                assertTrue(editor.isFocused)
                if (externalHost) {
                    instrumentation.uiAutomation.clearCache()
                    val focused = requireNotNull(instrumentation.uiAutomation.rootInActiveWindow
                        ?.findFocus(android.view.accessibility.AccessibilityNodeInfo.FOCUS_INPUT))
                    assertEquals("北京", focused.text.toString())
                    assertEquals(2, focused.textSelectionStart)
                    assertEquals(2, focused.textSelectionEnd)
                    device.takeScreenshot(File(context.filesDir, "prediction-fallback.png"))
                }
                expectPrediction(true)
                if (missing) {
                    val next = requireNotNull(findFresh(device, By.descStartsWith("候选 ").pkg(context.packageName), 5000))
                    val text = next.contentDescription.removePrefix("候选 ").substringBefore("，")
                    next.click()
                    expect("北京$text")
                } else {
                    candidate("天气");expect("北京天气")
                }
                return
            }
            // Cold loading can exceed the input budget. A later fresh commit can
            // use the loaded worker; a late result must never be displayed.
            if(withModel && !device.wait(Until.hasObject(By.desc("字词预测")),1500)) {
                field.text="";field.click();key("b");candidate("北");expect("北")
            }
            expectPrediction(true)
            assertFalse(device.hasObject(By.text("续接")))
            assertFalse(device.hasObject(By.text("联想")))
            if (!withModel && externalHost) {
                device.takeScreenshot(File(context.filesDir, "prediction-strip.png"))
                device.dumpWindowHierarchy(File(context.filesDir, "prediction-strip.xml"))
                key("关闭本次预测")
                expectPrediction(false)
                expect("北")
                key("特殊输入")
                requireNotNull(findFresh(device, By.text("希腊字母").pkg(context.packageName), 5000)).click()
                candidate("α")
                expect("北α")
                requireNotNull(findFresh(device, By.text("返回键盘").pkg(context.packageName), 5000)).click()
                instrumentation.uiAutomation.clearCache()
                val afterSymbol = requireNotNull(instrumentation.uiAutomation.rootInActiveWindow
                    ?.findFocus(android.view.accessibility.AccessibilityNodeInfo.FOCUS_INPUT))
                assertEquals("北α", afterSymbol.text.toString())
                assertEquals(2, afterSymbol.textSelectionStart)
                assertEquals(2, afterSymbol.textSelectionEnd)
                resetEditor()
                key("b"); candidate("北"); expect("北"); expectPrediction(true)
                key("123"); expectPrediction(true)
                key("1"); expect("北1"); expectPrediction(false)
                key("2"); key("0"); expect("北120")
                instrumentation.uiAutomation.clearCache()
                val focused = requireNotNull(instrumentation.uiAutomation.rootInActiveWindow
                    ?.findFocus(android.view.accessibility.AccessibilityNodeInfo.FOCUS_INPUT))
                assertEquals("北120", focused.text.toString())
                assertEquals(4, focused.textSelectionStart)
                assertEquals(4, focused.textSelectionEnd)
                device.takeScreenshot(File(context.filesDir, "prediction-digits.png"))
                key("ABC")
                resetEditor("京")
                device.pressKeyCode(android.view.KeyEvent.KEYCODE_MOVE_HOME)
                key("b"); candidate("北"); expect("北京"); expectPrediction(true)
                instrumentation.uiAutomation.clearCache()
                val middle = requireNotNull(instrumentation.uiAutomation.rootInActiveWindow
                    ?.findFocus(android.view.accessibility.AccessibilityNodeInfo.FOCUS_INPUT))
                assertEquals("北京", middle.text.toString())
                assertEquals(1, middle.textSelectionStart)
                assertEquals(1, middle.textSelectionEnd)
                assertFalse(device.hasObject(By.desc(Pattern.compile("候选 京(?:，.*)?")).pkg(context.packageName)))
                device.takeScreenshot(File(context.filesDir, "prediction-middle.png"))
                key("展开")
                assertNotNull(findFresh(device, By.desc("收起").pkg(context.packageName), 5000))
                key("关闭本次预测")
                assertNotNull(findFresh(device, By.desc("特殊输入").pkg(context.packageName).enabled(true), 5000))
                expectPrediction(false)
                expect("北京")
                resetEditor()
                key("b"); candidate("北"); expect("北"); expectPrediction(true)
                assertTrue(device.hasObject(By.desc(Pattern.compile("候选 京(?:，.*)?")).pkg(context.packageName)))
            }
            key("空格"); expect("北京")
            candidate("天气"); expect("北京天气")
            if(deviceFallback) {
                val last = requireNotNull(LastPredictionDevice.entry)
                assertEquals("CPU",last.getString("actual"))
                assertEquals(fallbackReason,last.getString("reason"))
                key("退格");expect("北京天");expectPrediction(false)
                device.pressHome()
                device.executeShellCommand("am start -n org.mywubi.acceptancehost/.EditorActivity -f 0x20000000")
                focusExternalEditor(device)
                expect("北京天");expectPrediction(false)
                key("b");expect("北京天b");candidate("北");expect("北京天北")
                // NEW_TASK | MULTIPLE_TASK creates a second independent EditText.
                device.executeShellCommand("am start -W -f 0x18000000 -n org.mywubi.acceptancehost/.EditorActivity")
                focusExternalEditor(device)
                expect("");expectPrediction(false)
                key("b");candidate("北");expect("北")
                File(context.filesDir,"npu-host.json").writeText(last.toString())
                return
            }
            if(withModel) device.takeScreenshot(File(context.filesDir,"prediction-model-host.png"))
            expectPrediction(true)
            if(lifecycle) {
                device.pressBack()
                assertTrue(device.wait(Until.gone(By.desc("b").pkg(context.packageName)),5000))
                field.click()
                assertTrue(device.wait(Until.hasObject(By.desc("b").pkg(context.packageName)),5000))
                device.executeShellCommand("am send-trim-memory ${context.packageName} RUNNING_LOW")
                android.os.SystemClock.sleep(200)
            }
            key("b"); expect("北京天气b")
            expectPrediction(false)
            candidate("北"); expect("北京天气北")
            field.text="外部编辑";device.pressKeyCode(android.view.KeyEvent.KEYCODE_MOVE_END)
            expectPrediction(false)
            device.takeScreenshot(File(context.filesDir,"prediction-external-host.png"))
            if(!withModel) {
                field.text="";field.click()
                key("f");candidate("五一");candidate("期间");expect("五一期间")
                expectPrediction(false)
                key("空格");key("b");expect("五一期间 b")
                candidate("北");expect("五一期间 北")
                expectPrediction(true)
                device.setOrientationLeft()
                expectPrediction(false)
                expect("五一期间 北")
                device.setOrientationNatural()
                device.waitForIdle()
                val rotatedField=device.wait(Until.findObject(By.clazz("android.widget.EditText")),10000)
                rotatedField.text="";rotatedField.click()
                key("m");candidate("分钟");expect("分钟")
                expectPrediction(false)
                assertEquals("词典 · 未命中", LastPredictionDevice.path)
            }
        } finally {
            device.setOrientationNatural();device.unfreezeRotation()
            val current=store.readConfig();save(original,current.getLong("version"))
            if (imported) selection?.let { ModelCatalog(context).call("Remove","selection" to it) }
            device.pressBack();device.pressBack()
        }
    }
}
