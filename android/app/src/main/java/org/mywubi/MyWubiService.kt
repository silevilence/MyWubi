package org.mywubi

import android.inputmethodservice.InputMethodService
import android.os.Handler
import android.os.Looper
import android.view.View
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.ViewCompositionStrategy
import androidx.lifecycle.setViewTreeLifecycleOwner
import androidx.savedstate.setViewTreeSavedStateRegistryOwner
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.Executors
import kotlinx.coroutines.*
import kotlinx.coroutines.channels.Channel

private const val COMPACT_CANDIDATE_WINDOW = 12
private const val FULL_CANDIDATE_WINDOW = 256

class MyWubiService : InputMethodService() {
    private val loader = Executors.newSingleThreadExecutor()
    private val main = Handler(Looper.getMainLooper())
    private lateinit var predictionController: PredictionController
    private var destroyed = false
    private var runtime: NativeHandle? = null
    private var session: NativeHandle? = null
    private var trial: SkinPreview? = null
    private var dailySession: NativeHandle? = null
    private var dailyRuntimeChanged = false
    private var quickWord by mutableStateOf<QuickWordDraft?>(null)
    private var editorEpoch = 0L
    private var active = false
    private var inputPolicy = InputPolicy.from(0, 0)
    private var hasSelection = false
    private val editor = EditorAdapter()
    private val personalCapture = PersonalCapture()
    private val inputQueue = InputQueue()
    private val clipboardSuggestion = ClipboardSuggestion()
    private var connection: android.view.inputmethod.InputConnection? = null
    private var editorInfo: EditorInfo? = null
    private var supportsPreedit = true
    private var projectedSelection = 0
    private var projectedSelectionEnd = 0
    private var projectedPreedit: Int? = null
    private val ownSelections = ArrayDeque<Int>()
    private var writingHost = false
    private var keyboardView: ComposeView? = null
    private var viewOwner: ImeViewOwner? = null
    private var viewVisible = false
    private val updateScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val rankingUpdates = Channel<Unit>(Channel.CONFLATED)
    private val idle = KeyboardIdle()
    private var updateAvailable = false
    private val idleRefresh = Runnable { render(); predictionController.learning(false,viewVisible) }
    private var fullWindowFor: Pair<Long, Long>? = null
    private var compactWindow = false
    private var candidateOffset = 0
    private val keyboardState = mutableStateOf(KeyboardModel())
    private var keyboard by keyboardState
    private val keyboardModes = mutableMapOf<String,KeyboardCombination?>()
    private var mainKeyboards: List<MainKeyboardOption> = emptyList()
    private var switchingKeyboard = false
    private var activeKeyboardMode = "Main"
    private var combination: KeyboardCombination? = null
    private var pendingCombination: KeyboardCombination? = null
    private var hasPendingCombination = false
    private var keyTouches = 0
    private var boundMapping: String? = null
    private var skinAppearance: JSONObject? = null
    private var lastConfig: JSONObject? = null
    private var checkDictionaryResult = false
    private var error: String? = null
    private var state = JSONObject()
    private var candidates = JSONObject()
    private var displayedCandidates = emptyList<CandidateItem>()
    private var tableLabel = ""
    private var pinyinMode = KeyMode.Off
    private val loads = LoadGeneration()
    private val updates by lazy { EngineUpdates.preferences(this) }
    private val updateListener = android.content.SharedPreferences.OnSharedPreferenceChangeListener { _, key ->
        if (key == "requested") loadRuntime()
    }

    override fun onCreate() {
        super.onCreate()
        predictionController = PredictionController(this, modelConfigured = { ok ->
            loader.execute {
                DiagnosticLog.record(this, DiagnosticSource.MODEL, if (ok) DiagnosticLevel.INFO else DiagnosticLevel.ERROR,
                    if (ok) "键盘预测模型配置完成" else "键盘预测模型配置失败")
            }
        }) { refresh() }
        updateScope.launch {
            for (event in rankingUpdates) {
                val target = runtime ?: continue
                val start = android.os.SystemClock.elapsedRealtime()
                try {
                    withContext(Dispatchers.Default) {
                        NativeBridge.call("RefreshRankedPrefixes", "runtime" to target.value)
                    }
                } catch (error: ProtocolException) {
                    if (target === runtime && !destroyed) {
                        android.util.Log.w("MyWubi", "刷新词频索引失败", error)
                    }
                }
                // Coalesce writes during continuous typing. A large table gets
                // a longer rest between builds, and an idle keyboard does no polling.
                delay((android.os.SystemClock.elapsedRealtime() - start).coerceAtMost(30_000L))
            }
        }
        updates.registerOnSharedPreferenceChangeListener(updateListener)
        updateScope.launch {
            AppUpdates.get(this@MyWubiService).state.collect {
                updateAvailable = it.available != null
                render()
            }
        }
        loadRuntime()
    }

    private fun loadRuntime() {
        // A preference notification can already be queued when the service unregisters.
        if (destroyed) return
        val ticket = loads.next()
        val previousConfig = lastConfig?.let { JSONObject(it.toString()) }
        val savedWord = quickWord?.waitingForReload == true
        val hasRuntime = runtime != null
        val requested = updates.getString("requested", "initial")
        loader.execute {
            var loaded: NativeHandle? = null
            try {
                val path = Resources.prepare(this)
                val config = NativeBridge.objectCall("ReadConfig", "path" to path.path)
                NativeHandle(config.getLong("version")).close()
                val nextConfig = config.getJSONObject("config")
                val skin = runCatching { loadSkinAppearance(path, nextConfig) }
                val nextKeyboard = listOf("Main","Pinyin","English").associateWith {mode -> runCatching { restoreKeyboard(path, nextConfig,mode) } }
                val nextChoices = runCatching { mainKeyboardChoices(path, nextConfig) }.getOrDefault(emptyList())
                val appearanceOnly = !savedWord && hasRuntime && previousConfig != null && previousConfig.toString() != nextConfig.toString() && NativeBridge.objectCall(
                    "SameInputConfiguration", "previous" to previousConfig, "current" to nextConfig).getBoolean("same")
                if (appearanceOnly) {
                    main.post {
                        if (!destroyed && loads.accepts(ticket)) {
                            lastConfig = nextConfig
                            skin.onSuccess {
                                skinAppearance = it
                                updates.edit().putString("applied", requested).putString("error", null).apply()
                            }.onFailure {
                                updates.edit().putString("error", "皮肤加载失败，保留原外观：${it.message}").apply()
                            }
                            queueKeyboard(nextKeyboard)
                            mainKeyboards = nextChoices
                            switchingKeyboard = false
                            refresh()
                        }
                    }
                    return@execute
                }
                loaded = DiagnosticLog.measure(this, DiagnosticSource.ENGINE, "加载码表与输入引擎") {
                    NativeHandle(NativeBridge.objectCall("BuildRuntime", "path" to path.path).getLong("handle"))
                }
                val label = TableCatalog(this).label(config.getJSONObject("config").getJSONObject("dictionary").getString("system_table"))
                val result = loaded
                main.post {
                    if (destroyed || !loads.accepts(ticket)) result.close() else {
                        personalCapture.configure(path, config.getJSONObject("config").optJSONObject("personal") ?: JSONObject(),config.getJSONObject("config").optJSONObject("prediction") ?: JSONObject())
                        predictionController.configurePersonal(path, nextConfig.optJSONObject("personal")?.optBoolean("learn") == true)
                        val previous = runtime
                        if (dailySession != null) dailyRuntimeChanged = true
                        runtime = result
                        rankingUpdates.trySend(Unit)
                        lastConfig = nextConfig
                        boundMapping = null
                        queueKeyboard(nextKeyboard)
                        mainKeyboards = nextChoices
                        switchingKeyboard = false
                        skin.onSuccess { skinAppearance = it }
                        try {
                            val s = session
                            if (s != null && active) {
                                val plan = NativeBridge.call("ApplyRuntime", "session" to s.value, "runtime" to result.value) as? JSONObject
                                if (plan != null) applyPlan(plan)
                            } else {
                                session?.close(); session = null; attachEditor()
                            }
                            updates.edit().putString("applied", requested).putString("error", null).apply()
                            skin.exceptionOrNull()?.let { updates.edit().putString("error", "皮肤加载失败，保留原外观：${it.message}").apply() }
                            LastPredictionDevice.activePath = predictionPath(nextConfig)
                            finishQuickReload()
                            tableLabel = label
                            pinyinMode = KeyMode.Off
                            error = null
                        } catch (_: RuntimeException) {
                            finishQuickReload("已保存，输入会话更新失败，请重试")
                            error = "配置已保存，输入会话更新失败；请重新进入输入框"
                            updates.edit().putString("error", error).apply()
                            session?.close(); session = null; attachEditor()
                        } finally { previous?.close(); refresh() }
                    }
                }
                // The loader thread can warm the shared index after posting the
                // keyboard. Failure here must not undo an otherwise valid runtime.
                if (nextConfig.optJSONObject("personal")?.optBoolean("predict") == true) {
                    runCatching {
                        if (!predictionLimited(this)) PredictionWorkers().personal("Warm", "config" to path.absolutePath)
                    }
                }
            } catch (_: Exception) {
                loaded?.close()
                main.post {
                    if (!destroyed && loads.accepts(ticket)) {
                        switchingKeyboard = false
                        finishQuickReload("已保存，码表载入失败，请重试")
                        error = if (runtime == null) "输入资源加载失败，请在设置中修复" else "配置已保存但未应用，继续使用原码表"
                        updates.edit().putString("error", error).apply(); render()
                    }
                }
            }
        }
    }

    private fun hostContext() = JSONObject().put("editor", editorEpoch).put("epoch", editorEpoch)
        .put("supports_preedit", supportsPreedit && inputPolicy.purpose == "Text").put("supports_insert", true).put("owns_preedit", false)
        .put("purpose", inputPolicy.purpose).put("selection_available", true).put("surrounding_available", true)
        .put("allows_assistance", inputPolicy.allowsAssistance)
        .put("enter_action", inputPolicy.action)

    private fun setTrial(next: SkinPreview?) {
        if (trial === next) return
        if (trial == null) {
            dailySession = session
            session = null
        } else {
            session?.close()
            session = if (next == null) dailySession else null
            if (next == null) dailySession = null
        }
        trial = next
        combination = null
        boundMapping = null
        pendingCombination = effectiveKeyboard(activeKeyboardMode)
        hasPendingCombination = true
        keyTouches = 0
    }

    private fun effectiveKeyboard(mode: String): KeyboardCombination? {
        val preview = trial ?: return keyboardModes[mode]
        return preview.combination?.takeIf { it.mode == mode }
    }

    private fun attachEditor() {
        personalCapture.gate(active && inputPolicy.allowsAssistance, editorEpoch.toString())
        pinyinMode = KeyMode.Off
        val r = runtime ?: return
        if (!active) return
        editor.abandon()
        boundMapping = null
        ownSelections.clear(); projectedPreedit = null
        val s = session
        if (s == null) session = NativeHandle(NativeBridge.objectCall("CreateSession", "runtime" to r.value, "context" to hostContext()).getLong("handle"))
        else NativeBridge.call("Context", "session" to s.value, "context" to hostContext(), "preserve_base" to true)
        val attached = requireNotNull(session)
        if (trial == null && dailyRuntimeChanged) {
            dailyRuntimeChanged = false
            (NativeBridge.call("ApplyRuntime", "session" to attached.value, "runtime" to r.value) as? JSONObject)?.let(::applyPlan)
        }
        val mode = trial?.keyboard?.mode ?: return
        if (inputPolicy.purpose == "Text") {
            val action = if (mode == "Pinyin") JSONObject().put("BeginTemporary", "Pinyin")
                else JSONObject().put("SetBaseMode", mode)
            val plan = NativeBridge.objectCall("Prepare", "session" to attached.value, "action" to action)
            if (applyPlan(plan) && mode == "Pinyin" && plan.optString("disposition") != "Rejected") pinyinMode = KeyMode.Locked
            else if (plan.optString("disposition") == "Rejected") error = "当前码表配置不支持所选输入模式"
        }
    }

    override fun onStartInput(attribute: EditorInfo?, restarting: Boolean) {
        super.onStartInput(attribute, restarting)
        val nextConnection = currentInputConnection
        val nextTrial = SkinTrials.forEditor(attribute, packageName)
        val restartingEditor = restarting && active && trial === nextTrial && attribute != null &&
            editorInfo?.packageName == attribute.packageName && editorInfo?.fieldId == attribute.fieldId &&
            editorInfo?.privateImeOptions == attribute.privateImeOptions &&
            editorInfo?.inputType == attribute.inputType && editorInfo?.imeOptions == attribute.imeOptions
        if (restartingEditor) {
            // A host replacing the document may retain the cursor offset but hand
            // Android a new connection wrapper. Observe the old session's last change
            // before invalidating its handles. PersonalCapture enforces collection gates.
            personalCapture.observe(nextConnection, attribute!!.initialSelStart, attribute.initialSelEnd, true)
            if (connection === nextConnection) { refresh(); return }
        }
        closeQuickWord()
        clipboardSuggestion.dismiss()
        inputQueue.invalidate()
        connection = nextConnection
        editorInfo = attribute
        setTrial(nextTrial)
        supportsPreedit = attribute?.inputType != android.text.InputType.TYPE_NULL &&
            !getSharedPreferences("android-ui", 0).getBoolean("local_preedit", false)
        inputPolicy = InputPolicy.from(attribute?.inputType ?: 0, attribute?.imeOptions ?: 0)
        if (attribute?.packageName == packageName && attribute.privateImeOptions == PREDICTION_SAMPLE_FIELD) {
            inputPolicy = inputPolicy.copy(allowsAssistance = false)
        }
        hasSelection = attribute != null && attribute.initialSelStart >= 0 && attribute.initialSelStart != attribute.initialSelEnd
        projectedSelection = minOf(attribute?.initialSelStart ?: 0, attribute?.initialSelEnd ?: 0).coerceAtLeast(0)
        projectedSelectionEnd = maxOf(attribute?.initialSelStart ?: -1, attribute?.initialSelEnd ?: -1)
        editorEpoch++; active = true
        keyboardActivity()
        attachEditor(); refresh()
    }

    override fun onFinishInput() {
        closeQuickWord()
        personalCapture.gate(false, "inactive")
        clipboardSuggestion.dismiss()
        inputQueue.invalidate(); connection = null; editorInfo = null
        active = false; editorEpoch++; editor.abandon()
        pinyinMode = KeyMode.Off
        session?.let { NativeBridge.call("Context", "session" to it.value, "context" to hostContext(), "preserve_base" to true) }
        setTrial(null)
        refresh(); super.onFinishInput()
    }

    override fun onEvaluateFullscreenMode() = false

    private fun observeFrequency(start: Int, end: Int) {
        val current = session ?: return
        if (!active || trial != null || !inputPolicy.allowsAssistance || lastConfig?.optJSONObject("frequency")?.optBoolean("record") != true) return
        val changed = NativeBridge.call("FrequencyContext", "session" to current.value,
            "context" to personalCapture.readContext(connection, start, end), "report_change" to true)
        if (changed == true) rankingUpdates.trySend(Unit)
    }

    override fun onUpdateSelection(oldSelStart: Int, oldSelEnd: Int, newSelStart: Int, newSelEnd: Int, candidatesStart: Int, candidatesEnd: Int) {
        super.onUpdateSelection(oldSelStart, oldSelEnd, newSelStart, newSelEnd, candidatesStart, candidatesEnd)
        hasSelection = newSelStart >= 0 && newSelStart != newSelEnd
        val ownIndex = if (!hasSelection) ownSelections.indexOf(newSelEnd) else -1
        val own = writingHost || ownIndex >= 0
        if (ownIndex >= 0) repeat(ownIndex + 1) { ownSelections.removeFirst() }
        if (active && !own && (oldSelStart != newSelStart || oldSelEnd != newSelEnd)) {
            if (!editor.ownsPreedit) observeFrequency(newSelStart, newSelEnd)
            personalCapture.observe(connection, newSelStart, newSelEnd, true)
            ownSelections.clear(); projectedSelection = minOf(newSelStart,newSelEnd).coerceAtLeast(0)
            projectedSelectionEnd = maxOf(newSelStart,newSelEnd)
            projectedPreedit = candidatesStart.takeIf { it >= 0 }
            invalidatePrediction(); refresh()
        }
        if (active && editor.ownsPreedit && (candidatesStart < 0 || newSelStart != newSelEnd || newSelEnd != candidatesEnd)) {
            // The host moved its selection. Preserve text and release our old range before
            // the next action; never use stale composition state to delete the new selection.
            try { currentInputConnection?.finishComposingText() } catch (_: RuntimeException) {
                error = "输入连接暂不可用"
            }
            inputQueue.invalidate()
            editor.abandon()
            editorEpoch++
            attachEditor()
            refresh()
        }
    }
    override fun onCreateInputView(): View {
        viewOwner?.destroy()
        val owner = ImeViewOwner().also { viewOwner = it; it.visible(viewVisible) }
        window?.window?.decorView?.let {
            it.setViewTreeLifecycleOwner(owner)
            it.setViewTreeSavedStateRegistryOwner(owner)
        }
        return ComposeView(this).apply {
            keyboardView = this
            setViewTreeLifecycleOwner(owner)
            setViewTreeSavedStateRegistryOwner(owner)
            setViewCompositionStrategy(ViewCompositionStrategy.DisposeOnViewTreeLifecycleDestroyed)
            setContent {
                val draft=quickWord
                if(draft!=null) {
                    MyWubiTheme { QuickWordPanel(draft, paste={
                        val clip=getSystemService(android.content.ClipboardManager::class.java).primaryClip
                        if(clip!=null && clip.itemCount>0) clip.getItemAt(0).text?.toString().orEmpty() else ""
                    },save={saveQuickWord(draft)},cancel=::closeQuickWord) }
                } else Keyboard(keyboardState, ::dispatch, { keyboardActivity(); candidateOffset = it; refresh() }, onTouch = { pressed ->
                keyTouches = (keyTouches + if(pressed) 1 else -1).coerceAtLeast(0)
                idle.touch(pressed, android.os.SystemClock.elapsedRealtime())
                if (keyTouches == 0 && hasPendingCombination) main.post { if (hasPendingCombination) refresh() }
                keyboardActivity()
            }, hideKeyboard = { requestHideSelf(0) }, openSettings = {
                startActivity(android.content.Intent(this@MyWubiService, MainActivity::class.java)
                    .addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK))
            }) {
                getSystemService(InputMethodManager::class.java).showInputMethodPicker()
            } }
        }
    }

    override fun onStartInputView(info: EditorInfo?, restarting: Boolean) {
        super.onStartInputView(info,restarting)
        if (!viewVisible) {
            val allowed = inputPolicy.purpose != "Password" &&
                (editorInfo?.imeOptions ?: 0) and EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING == 0 &&
                getSharedPreferences("android-ui", 0).getBoolean("clipboard_suggestion", true)
            val clip = if (allowed) runCatching {
                getSystemService(android.content.ClipboardManager::class.java).primaryClip
            }.getOrNull() else null
            clipboardSuggestion.offer(clip, allowed)
        }
        viewVisible = true
        viewOwner?.visible(true)
        keyboardView?.takeIf { it.isAttachedToWindow }?.createComposition()
        keyboardActivity(); refresh()
        AppUpdates.get(this).check()
    }

    override fun onFinishInputView(finishingInput: Boolean) {
        closeQuickWord()
        predictionController.learning(true,false)
        clipboardSuggestion.dismiss()
        predictionController.pause()
        invalidatePrediction()
        inputQueue.invalidate()
        // Returning to the same editor can skip onFinishInput on newer Android.
        // A hidden private query must still be cancelled without touching host text.
        session?.let { current ->
            if (NativeBridge.objectCall("State", "session" to current.value)
                    .optJSONObject("view")?.optJSONObject("expression") != null) {
                applyPlan(NativeBridge.objectCall("Prepare", "session" to current.value, "action" to "EndTemporary"))
            }
        }
        keyTouches = 0
        viewVisible = false; idle.touch(false, android.os.SystemClock.elapsedRealtime())
        // Remove any popup window synchronously while the editor is leaving. A paused
        // composition can otherwise keep the popup focused throughout a secure lock.
        keyboardView?.disposeComposition()
        main.removeCallbacks(idleRefresh); refresh(); viewOwner?.visible(false)
        super.onFinishInputView(finishingInput)
    }

    private fun render() {
        if (destroyed) return
        val spelling = state.optJSONObject("view")?.optString("spelling") ?: ""
        val shortcutError = state.optJSONObject("view")?.optString("shortcut_error")?.takeIf { it.isNotBlank() && it != "null" }?.let { "日期时间不可用：$it" }
        val temporary = state.optString("temporary").takeIf { it in (listOf("Pinyin", "English") + specialModes.map { it.first }) }
        val stableIdle = active && viewVisible && session != null && idle.isIdle(
            android.os.SystemClock.elapsedRealtime(), spelling, displayedCandidates.isNotEmpty() || state.optBoolean("prediction_waiting"), editor.ownsPreedit, temporary != null)
        keyboard = KeyboardModel(
            mainKeyboards = mainKeyboards,
            mainKeyboardSelection = combination?.takeIf { it.mode == "Main" }?.selection(),
            switchingKeyboard = switchingKeyboard,
            allowKeyboardSwitch = trial == null,
            skin = trial?.appearance ?: combination?.appearance ?: skinAppearance,
            customLayout = combination?.takeIf { customKeyboardAllowed(inputPolicy.purpose,inputPolicy.layout,state.optString("base","Main"),temporary,it.mode) }?.let {
                if(resources.configuration.orientation == android.content.res.Configuration.ORIENTATION_LANDSCAPE) it.landscape else it.portrait
            },
            mappingIdentity = combination?.identity,
            groupPositions = state.optJSONObject("groups")?.optJSONArray("positions")?.let { positions ->
                (0 until positions.length()).map {positions.getJSONObject(it).let {p -> p.getString("characters") to p.optString("selected").takeIf {it.isNotBlank() && it!="null"} }}
            } ?: emptyList(),
            expression = state.optJSONObject("view")?.optJSONObject("expression")?.let { query ->
                ExpressionQueryUi(query.getString("kind"), query.getString("phase"), query.getString("text"),
                    query.optString("message").takeIf { it.isNotBlank() && it != "null" }, query.optString("input", "Words"), query.optBoolean("browsing"))
            },
            specialCapabilities = specialModes.map { it.first }.associateWith { mode ->
                val capability = state.optJSONObject("special_capabilities")?.optJSONObject(specialKind(mode)) ?: state.optJSONObject(specialKind(mode))
                (capability?.optBoolean("available") == true) to capability?.optString("reason")?.takeIf { it != "null" }
            },
            emojiAvailable = state.optJSONObject("emoji")?.optBoolean("available") == true,
            kaomojiAvailable = state.optJSONObject("kaomoji")?.optBoolean("available") == true,
            emojiReason = state.optJSONObject("emoji")?.optString("reason")?.takeIf { it != "null" },
            kaomojiReason = state.optJSONObject("kaomoji")?.optString("reason")?.takeIf { it != "null" },
            clipboard = clipboardSuggestion.preview(),
            epoch = editorEpoch, enabled = active && viewVisible && session != null,
            spelling = spelling,
            idle = stableIdle, updateAvailable = updateAvailable,
            status = error ?: shortcutError ?: (if(state.optString("group_search_status")=="BudgetExceeded") "候选较多，请继续输入或明确字母" else null) ?: if(session == null) "正在加载码表…" else tableLabel,
            statusError = error != null || shortcutError != null,
            pinyinMode = pinyinMode,
            base = state.optString("base", "Main"),
            temporary = temporary,
            fullWidth = state.optString("width") == "full",
            editedPunctuation = state.optString("edited_punctuation"),
            punctuationLabels = state.optJSONObject("punctuation_labels")?.let { labels ->
                labels.keys().asSequence().associateWith { labels.getString(it) }
            },
            pinyinAvailable = state.optJSONObject("pinyin")?.optBoolean("available") == true,
            modesAvailable = inputPolicy.purpose == "Text",
            layout = inputPolicy.layout,
            enterLabel = inputPolicy.enterLabel,
            privateInput = inputPolicy.purpose == "Password",
            prediction = state.optJSONObject("view")?.optBoolean("prediction") == true,
            candidates = displayedCandidates,
            partialWindow = compactWindow && displayedCandidates.size < candidates.optInt("total") - candidateOffset,
            query = candidates.optJSONObject("query_revision")?.toString() ?: "{}",
            total = candidates.optInt("total"), offset = candidates.optInt("offset")
        )
    }

    private fun closeQuickWord() {
        quickWord?.close()
        quickWord=null
    }

    private fun startQuickWord() {
        if(!active || !viewVisible || inputPolicy.purpose=="Password" || trial!=null || quickWord!=null) return
        val selected=if(inputPolicy.allowsAssistance) runCatching { connection?.getSelectedText(0)?.toString() }.getOrNull().orEmpty() else ""
        val draft=QuickWordDraft(selected)
        quickWord=draft
        inputQueue.invalidate()
        loader.execute {
            val opened=runCatching { NativeBridge.objectCall("OpenQuickWord","path" to EngineStore(this).configFile.path) }
            main.post {
                opened.onSuccess { data ->
                    if(quickWord===draft) {draft.table=data; draft.recalculate()}
                    else NativeHandle(data.getLong("handle")).close()
                }.onFailure { if(quickWord===draft) draft.message=it.message ?: "码表读取失败" }
            }
        }
    }

    private fun saveQuickWord(draft:QuickWordDraft) {
        val table=draft.table ?: return
        if(draft.busy || draft.word.isBlank() || draft.code.isBlank() || draft.spelling.isNotEmpty()) return
        draft.busy=true
        val handle=table.getLong("handle")
        val code=draft.code
        val word=draft.word
        loader.execute {
            val saved=runCatching { NativeBridge.objectCall("SaveQuickWord","handle" to handle,"code" to code,"word" to word,"enable" to !table.getBoolean("enabled")) }
            main.post {
                saved.onSuccess {
                    if(quickWord===draft) {draft.waitingForReload=true;draft.message="已保存，正在更新候选…"}
                    EngineUpdates.request(this)
                }.onFailure { if(quickWord===draft){draft.busy=false;draft.message=it.message ?: "写入失败，请重试"} }
            }
        }
    }

    private fun finishQuickReload(problem:String?=null) {
        val draft=quickWord?.takeIf { it.waitingForReload } ?: return
        if(problem==null) closeQuickWord() else {
            draft.waitingForReload=false;draft.busy=false;draft.message=problem
        }
    }

    private fun dispatch(action: Any) {
        if(action=="QuickWord"){startQuickWord();return}
        if(quickWord!=null) return
        if (!active || !viewVisible) return
        if (action is RankOptions || action is MoveCandidate) {
            val current = session ?: return
            if (trial != null) return
            try {
                if (action is RankOptions) {
                    val options = NativeBridge.objectCall("CandidateRank", "session" to current.value, "query" to JSONObject(action.query), "id" to action.id)
                    action.show(options.getInt("count"), options.getBoolean("enabled"))
                } else if (action is MoveCandidate) {
                    NativeBridge.objectCall("CandidateRank", "session" to current.value, "query" to JSONObject(action.query),
                        "id" to action.id, "rank" to action.rank)
                    candidateOffset = 0
                    refresh()
                    EngineUpdates.request(this)
                }
            } catch (e: RuntimeException) { error = e.message; render() }
            return
        }
        if (action is LoadCandidateWindow) {
            val current = session ?: return
            if (keyboard.partialWindow && keyboard.query == action.query) {
                fetchCandidates(current.value, FULL_CANDIDATE_WINDOW)
                fullWindowFor = current.value to state.getLong("revision")
                render()
            }
            return
        }
        if (action is SwitchMainKeyboard) {
            switchMainKeyboard(action.selection)
            return
        }
        if(action == "RestoreKeyboard") {
            if (trial != null) return
            if (switchingKeyboard || state.optJSONObject("view")?.optString("spelling").orEmpty().isNotEmpty()) return
            val resetMode = activeKeyboardMode
            switchingKeyboard = true
            render()
            loader.execute {
                val result = runCatching { NativeBridge.objectCall("ManageKeyboard", "request" to
                    keyboardRequest(Resources.prepare(this), "Reset").put("mode", resetMode)) }
                main.post {
                    if (!destroyed) {
                        result.onSuccess { EngineUpdates.request(this) }.onFailure {
                            switchingKeyboard = false
                            error = "恢复失败：${it.message}"
                            render()
                        }
                    }
                }
            }
            return
        }
        val request = if (action == "PasteClipboard") clipboardSuggestion.text?.let(::PasteClipboard) ?: return else action
        clipboardSuggestion.dismiss()
        keyboardActivity()
        if (request == "DismissClipboard") return
        if (getSharedPreferences("android-ui", 0).getBoolean("vibration", false)) {
            window?.window?.decorView?.performHapticFeedback(android.view.HapticFeedbackConstants.KEYBOARD_TAP)
        }
        if (!inputQueue.submit { dispatchSerial(request) }) {
            error = "输入队列已满，请稍后重试"; render()
        }
    }

    private fun keyboardActivity() {
        if(::predictionController.isInitialized) predictionController.learning(true,viewVisible)
        idle.activity(android.os.SystemClock.elapsedRealtime())
        main.removeCallbacks(idleRefresh)
        main.postDelayed(idleRefresh, 1800)
        if (keyboard.idle || keyboard.clipboard != clipboardSuggestion.preview()) render()
    }

    override fun onKeyUp(keyCode:Int,event:android.view.KeyEvent?):Boolean =
        if(quickWord!=null) true else super.onKeyUp(keyCode,event)

    override fun onKeyDown(keyCode: Int, event: android.view.KeyEvent?): Boolean {
        quickWord?.let { draft ->
            if(!draft.busy) when(keyCode) {
                android.view.KeyEvent.KEYCODE_ESCAPE, android.view.KeyEvent.KEYCODE_BACK -> closeQuickWord()
                android.view.KeyEvent.KEYCODE_DEL -> draft.backspace()
                android.view.KeyEvent.KEYCODE_ENTER -> if(draft.spelling.isNotEmpty()) draft.addWord(draft.spelling) else saveQuickWord(draft)
                else -> event?.unicodeChar?.takeIf { it>0 && !Character.isISOControl(it) }?.let { draft.append(String(Character.toChars(it))) }
            }
            return true
        }
        clipboardSuggestion.dismiss()
        keyboardActivity()
        return super.onKeyDown(keyCode, event)
    }

    private fun dispatchSerial(request: Any) {
        personalCapture.method=if(request is JSONObject) request.keys().asSequence().firstOrNull() ?: "unknown" else if(request is String) request else "external"
        predictionController.cancel()
        val s = session ?: return
        val host = connection ?: run { error = "输入连接暂不可用"; render(); return }
        val epoch = editorEpoch
        if (!active || !viewVisible) return
        if(request is JSONObject && request.has("InputGroup")) {
            val current=NativeBridge.objectCall("State","session" to s.value)
            if(!customKeyboardAllowed(inputPolicy.purpose,inputPolicy.layout,current.optString("base","Main"),
                current.optString("temporary").takeIf {it.isNotBlank() && it!="null"},combination?.mode ?: "Main")) return
        }
        // Consecutive symbol selections stay at the same place in the palette.
        if (!(request is JSONObject && request.has("SelectCandidate") &&
                state.optJSONObject("view")?.optJSONObject("expression")?.optBoolean("browsing") == true)) {
            candidateOffset = 0
        }
        try {
            syncPredictionPrefix()
            val recovery = NativeBridge.call("Recover", "session" to s.value) as? JSONObject
            if (recovery != null && !applyPlan(recovery)) { refresh(); return }
            if (request == "ToggleWidth") {
                NativeBridge.call("ToggleWidth", "session" to s.value)
                refresh()
                return
            }
            if (request == "ClearEditor" || request is PasteClipboard) {
                val localQuery = NativeBridge.objectCall("State", "session" to s.value)
                    .optJSONObject("view")?.optJSONObject("expression") != null
                if(localQuery) {
                    if(request == "ClearEditor") applyPlan(NativeBridge.objectCall("Prepare", "session" to s.value, "action" to "EndTemporary"))
                    refresh(); return
                }
                fun current() = active && viewVisible && epoch == editorEpoch && connection === host
                // A stale paste button must never replace a newly started composition.
                if (request is PasteClipboard && (editor.ownsPreedit ||
                    NativeBridge.objectCall("State", "session" to s.value).optJSONObject("view")?.optString("spelling").orEmpty().isNotEmpty())) return
                invalidatePrediction()
                writingHost = true
                val applied = try {
                    if (request is PasteClipboard) EditorShortcuts.paste(host, request.text, ::current)
                    else EditorShortcuts.clear(host, ::current)
                } finally { writingHost = false }
                if (current()) {
                    editor.abandon()
                    editorEpoch++; inputQueue.invalidate(); attachEditor()
                    error = if (applied) null else "当前应用未确认编辑操作，请检查输入框后继续"
                    if (!applied) android.widget.Toast.makeText(this, error, android.widget.Toast.LENGTH_SHORT).show()
                }
                refresh()
                return
            }
            val cycling = request == "CyclePinyin"
            val nextPinyin = if (cycling) pinyinMode.next() else pinyinMode
            if (cycling && nextPinyin == KeyMode.Locked) {
                pinyinMode = nextPinyin; refresh(); return
            }
            val action = if (!cycling) request else if (nextPinyin == KeyMode.Off) "EndTemporary"
                else JSONObject().put("BeginTemporary", "Pinyin")
            val plan = NativeBridge.objectCall("Prepare", "session" to s.value, "action" to action)
            val applied = applyPlan(plan)
            if (applied && active && epoch == editorEpoch && connection === host &&
                plan.getString("disposition") == "NotHandled") when (action) {
                "Space" -> host.commitText(" ",1)
                "Enter" -> inputPolicy.enter(host)
                "Backspace" -> UnicodeEditor.backspace(host, hasSelection)
            }
            if (applied && active && epoch == editorEpoch && connection === host) {
                error = null
                if (cycling) pinyinMode = nextPinyin
                if (action is JSONObject && action.has("SetBaseMode")) pinyinMode = KeyMode.Off
                if (pinyinMode != KeyMode.Off) {
                    val current = NativeBridge.objectCall("State", "session" to s.value)
                    if (current.optString("temporary") != "Pinyin" &&
                        current.optJSONObject("view")?.optJSONObject("expression") == null) {
                        if (pinyinMode == KeyMode.Locked && current.optJSONObject("pinyin")?.optBoolean("available") == true) {
                            val resume = NativeBridge.objectCall("Prepare", "session" to s.value,
                                "action" to JSONObject().put("BeginTemporary", "Pinyin"))
                            if (!applyPlan(resume)) pinyinMode = KeyMode.Off
                        } else pinyinMode = KeyMode.Off
                    }
                }
            } else pinyinMode = KeyMode.Off
        } catch (_: ProtocolException) { error = "当前操作不可用" }
        catch (_: RuntimeException) {
            // Never retry an editor operation after an unknown connection failure.
            editor.abandon()
            editorEpoch++; inputQueue.invalidate(); attachEditor()
            error = "输入连接暂不可用"
        }
        refresh()
    }

    private fun applyPlan(initial: JSONObject): Boolean {
        val s = session ?: return false
        val host = connection ?: return false
        val epoch = editorEpoch
        var plan: JSONObject? = initial
        while (plan != null) {
            val token = plan.getJSONObject("token")
            fun current() = active && epoch == editorEpoch && connection === host &&
                NativeBridge.call("IsCurrent", "session" to s.value, "token" to token) == true
            if (!current()) return false
            val operation = plan.optJSONObject("op")
            if (!editor.ownsPreedit) observeFrequency(projectedSelection, projectedSelectionEnd)
            if (!editor.ownsPreedit) personalCapture.observe(host, projectedSelection, projectedSelectionEnd)
            val start = projectedPreedit ?: projectedSelection
            val expected = when {
                operation?.has("CompositionUpdate") == true -> (start + operation.getJSONObject("CompositionUpdate").getString("spelling").length).also { projectedPreedit = start }
                operation?.has("CommitAndReplace") == true -> (start + operation.getJSONObject("CommitAndReplace").getString("text").length).also { projectedPreedit = null }
                operation?.has("CommitThenUpdate") == true -> operation.getJSONObject("CommitThenUpdate").let { p ->
                    projectedPreedit = start + p.getString("text").length
                    projectedPreedit!! + p.getString("spelling").length
                }
                operation?.has("EndComposition") == true -> (if(operation.getJSONObject("EndComposition").getBoolean("delete_text")) start else projectedSelection).also { projectedPreedit = null }
                else -> null
            }
            if (expected != null) {
                projectedSelection = expected; ownSelections.addLast(expected)
                projectedSelectionEnd = expected
                while (ownSelections.size > 32) ownSelections.removeFirst()
            }
            writingHost = true
            val outcome = try { editor.execute(host, plan, ::current) } finally { writingHost = false }
            if (plan.optBoolean("learnable", true)) personalCapture.operation(host, operation, outcome, projectedSelection, projectedSelection)
            else personalCapture.nonLearningCommit(outcome)
            if (outcome != "Applied") { ownSelections.clear(); projectedPreedit = null }
            if (!current()) return false
            val ack = NativeBridge.objectCall("Ack", "session" to s.value, "token" to token, "outcome" to outcome, "owns_preedit" to editor.ownsPreedit)
            if (outcome == "Applied" && operation?.has("CommitAndReplace") == true) {
                observeFrequency(projectedSelection, projectedSelectionEnd)
                checkDictionaryResult = inputPolicy.allowsAssistance && plan.optBoolean("learnable", true)
            }
            if (outcome != "Applied") error = "编辑结果未确认，已停止本次输入；请检查正文后继续"
            plan = ack.optJSONObject("follow_up")
            if (outcome != "Applied" && plan == null) return false
        }
        return true
    }

    private fun queueKeyboard(results: Map<String,Result<KeyboardCombination?>>) {
        results.forEach { (mode,result) -> result.onSuccess { keyboardModes[mode]=it }
            .onFailure { updates.edit().putString("error","$mode 键盘加载失败，保留原组合：${it.message}").apply() } }
        pendingCombination=effectiveKeyboard(activeKeyboardMode);hasPendingCombination=true
    }

    private fun switchMainKeyboard(selection: KeyboardSelection) {
        if (trial != null || switchingKeyboard || keyTouches != 0 ||
            !customKeyboardAllowed(inputPolicy.purpose, inputPolicy.layout, state.optString("base", "Main"),
                state.optString("temporary").takeIf { it != "null" && it.isNotEmpty() }) ||
            state.optJSONObject("view")?.optString("spelling").orEmpty().isNotEmpty() ||
            mainKeyboards.none { it.selection == selection && it.reason == null }) return
        switchingKeyboard = true
        render()
        loader.execute {
            val result = runCatching {
                val path = Resources.prepare(this)
                val read = NativeBridge.objectCall("ReadConfig", "path" to path.path)
                NativeHandle(read.getLong("version")).close()
                val config = read.getJSONObject("config")
                // Recheck the package after any queued settings reload; stale menus cannot
                // select a layout from a skin that is no longer in use.
                require(mainKeyboardChoices(path, config).any { it.selection == selection && it.reason == null }) {
                    "皮肤已改变，请重新选择布局"
                }
                val choice = JSONObject().put("layout", selection.json()).put("mapping", JSONObject.NULL)
                    .put("appearance", config.getJSONObject("skins").getJSONObject("android"))
                val charset = keyboardCharset(path, config, "Main")
                val prepared = KeyboardCombination.decode(NativeBridge.objectCall("ManageKeyboard", "request" to
                    keyboardRequest(path, "Prepare").put("choice", choice).put("mode", "Main").put("charset", charset)))
                NativeBridge.objectCall("ManageKeyboard", "request" to keyboardRequest(path, "Save")
                    .put("choice", choice).put("mode", "Main").put("charset", charset).put("digest", prepared.digest))
            }
            main.post {
                if (!destroyed) {
                    result.onSuccess {
                        error = null
                        // Use the normal publication gate. Input may have started while
                        // preparing; never clear or reinterpret it to change geometry.
                        EngineUpdates.request(this)
                    }.onFailure {
                        switchingKeyboard = false
                        error = "键盘切换失败：${it.message}"
                        android.widget.Toast.makeText(this, error, android.widget.Toast.LENGTH_LONG).show()
                    }
                    render()
                }
            }
        }
    }

    private fun publishKeyboard(): Boolean {
        val base = state.optString("base", "Main")
        val temporary = state.optString("temporary").takeUnless { it.isBlank() || it == "null" }
        val mode = keyboardMode(base, temporary) ?: base
        if(mode!=activeKeyboardMode) {activeKeyboardMode=mode;pendingCombination=effectiveKeyboard(mode);hasPendingCombination=true}
        val spelling=state.optJSONObject("view")?.optString("spelling").orEmpty()
        if(hasPendingCombination) {
            val next=pendingCombination
            val sameInput=combination != null && next != null && combination?.portrait==next.portrait &&
                combination?.landscape==next.landscape && combination?.identity?.toString()==next.identity?.toString()
            if(canPublishKeyboard(keyTouches,spelling,sameInput)) {
                combination=next;pendingCombination=null;hasPendingCombination=false
                if(!sameInput) boundMapping=null
            }
        }
        val current=combination ?: return false
        val identity=current.identity ?: return false
        val s=session ?: return false
        if(spelling.isEmpty() && active && inputPolicy.purpose=="Text" && boundMapping!=identity.toString()) {
            val plan=NativeBridge.objectCall("Prepare","session" to s.value,"action" to JSONObject()
                .put("BindMapping",JSONArray().put(identity).put(current.definition)))
            if(applyPlan(plan) && plan.optString("disposition")!="Rejected") boundMapping=identity.toString()
            return true
        }
        return false
    }

    private fun decodeCandidates(page: JSONObject): List<CandidateItem> {
        val items = page.optJSONArray("candidates") ?: return emptyList()
        return (0 until items.length()).map { i ->
            val item = items.getJSONObject(i)
            val hints = item.getJSONArray("hints")
            var reverseCodes = emptyList<String>()
            val hint = (0 until hints.length()).joinToString(" ") { n ->
                val h = hints.getJSONObject(n)
                when {
                    h.has("CodeSuffix") -> h.getString("CodeSuffix")
                    h.has("ExpressionName") -> h.getString("ExpressionName")
                    h.has("ExpressionMatch") -> h.getString("ExpressionMatch")
                    h.has("DateTime") -> "日期时间"
                    h.has("ReverseCodes") -> {
                        val codes = h.getJSONArray("ReverseCodes")
                        reverseCodes = (0 until codes.length()).map { codes.getString(it) }
                        reverseCodes.joinToString("/")
                    }
                    else -> ""
                }
            }
            CandidateItem(item.getLong("id"),item.getString("text"),hint,
                item.optString("expression_kind").takeIf { it in specialKinds },
                (0 until hints.length()).any { hints.getJSONObject(it).has("DateTime") }, reverseCodes)
        }
    }

    private fun fetchCandidates(handle: Long, count: Int) {
        val page = NativeBridge.objectCall("Candidates", "session" to handle, "offset" to candidateOffset, "count" to count)
        val items = decodeCandidates(page)
        candidates = page
        displayedCandidates = items
        compactWindow = count < FULL_CANDIDATE_WINDOW
    }

    private fun refresh() {
        if (destroyed) return
        session?.let {
            state = NativeBridge.objectCall("State", "session" to it.value)
            if (publishKeyboard()) state = NativeBridge.objectCall("State", "session" to it.value)
            val full = candidateOffset != 0 || state.optJSONObject("view")?.optJSONObject("expression") != null ||
                personalCapture.enabled || fullWindowFor == (it.value to state.getLong("revision"))
            fetchCandidates(it.value, if (full) FULL_CANDIDATE_WINDOW else COMPACT_CANDIDATE_WINDOW)
        }
        render()
        val published = predictionController.published
        // Dictionary-only commits finish synchronously and have no worker callback.
        // Record misses too, so the last successful hit cannot mask an empty result.
        if (checkDictionaryResult) {
            checkDictionaryResult = false
            val config = lastConfig
            val general = config?.optJSONObject("prediction")
            if (general?.optBoolean("enabled") == true && general.isNull("model") &&
                config.optJSONObject("personal")?.optBoolean("predict") != true) {
                LastPredictionDevice.path = if (state.optJSONObject("view")?.optBoolean("prediction") == true)
                    "词典 · 命中" else dictionaryMiss(general)
            }
        }
        personalCapture.display(state, candidates, published?.personalVersion)
        session?.let { predictionController.update(it.value,active && viewVisible && inputPolicy.allowsAssistance) }
    }
    private fun invalidatePrediction() {
        if(::predictionController.isInitialized) predictionController.cancel()
        val s = session ?: return
        NativeBridge.call("PredictionContext", "session" to s.value, "editor" to editorEpoch,
            "epoch" to editorEpoch, "prefix" to null, "invalidate" to true)
    }
    private fun syncPredictionPrefix() {
        val s = session ?: return
        if ((!state.optBoolean("prediction_enabled") && !state.optBoolean("personal_prediction_enabled")) || editor.ownsPreedit) return
        if (!inputPolicy.allowsAssistance || hasSelection) { invalidatePrediction(); return }
        val before = try { connection?.getTextBeforeCursor(512, 0)?.toString()?.let(PredictionPrefix::bounded) } catch (_: RuntimeException) { null }
        // A proposal is at most 16 code points, or 32 UTF-16 units.
        val rightLimit = if (state.optBoolean("personal_prediction_enabled")) 512 else 32
        val right = try {
            connection?.getTextAfterCursor(rightLimit, 0)?.toString()
        } catch (_: RuntimeException) { null }
        NativeBridge.call("PredictionContext", "session" to s.value, "editor" to editorEpoch,
            "epoch" to editorEpoch, "prefix" to before, "right" to right, "invalidate" to false)
    }

    override fun onDestroy() {
        closeQuickWord()
        personalCapture.close()
        if(::predictionController.isInitialized) predictionController.close()
        destroyed = true; active = false; connection = null; inputQueue.invalidate()
        main.removeCallbacks(idleRefresh); updateScope.cancel()
        loads.next(); updates.unregisterOnSharedPreferenceChangeListener(updateListener)
        session?.let { NativeBridge.call("Close", "session" to it.value); it.close() }
        session = null
        dailySession?.close(); dailySession = null
        runtime?.close(); runtime = null; loader.shutdown(); viewOwner?.destroy(); viewOwner = null
        keyboardView = null
        super.onDestroy()
    }
    override fun onTrimMemory(level:Int) {
        super.onTrimMemory(level)
        if(level>=android.content.ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW && ::predictionController.isInitialized) predictionController.pause()
    }
    override fun onLowMemory() {
        super.onLowMemory()
        if(::predictionController.isInitialized) predictionController.pause()
    }
}
