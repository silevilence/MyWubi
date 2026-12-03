package org.mywubi

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.unit.dp
import org.json.JSONObject

/** Local text only. No method on this draft has access to the host InputConnection. */
internal class QuickWordDraft(initial: String) {
    var word by mutableStateOf(initial)
    var code by mutableStateOf("")
    var editingCode by mutableStateOf(initial.isNotEmpty())
    var spelling by mutableStateOf("")
    var table by mutableStateOf<JSONObject?>(null)
    var message by mutableStateOf("")
    var busy by mutableStateOf(false)
    var waitingForReload = false
    var choices by mutableStateOf(emptyMap<Int,String>())
    var preview by mutableStateOf(JSONObject())

    fun recalculate() {
        val loaded = table ?: return
        preview = phrasePreview(loaded,loaded.getJSONObject("scheme"),loaded.getInt("max_len"),word,choices)
        code = preview.optString("code")
    }
    fun matches(value: String): List<String> {
        if(value.isEmpty()) return emptyList()
        val loaded = table ?: return emptyList()
        val rows = NativeBridge.objectCall("QuickWordMatches","handle" to loaded.getLong("handle"),"code" to value).getJSONArray("words")
        return (0 until rows.length()).map { rows.getString(it) }
    }
    fun append(value: String) {
        if (busy) return
        if (editingCode) code += value else spelling += value
    }
    fun addWord(value: String) {
        word += value
        spelling = ""
        choices = emptyMap()
        recalculate()
    }
    fun paste(value: String) {
        if (value.isEmpty()) { message="剪贴板中没有文字"; return }
        if (editingCode) code = value else { word = ""; addWord(value) }
    }
    fun backspace() {
        fun removeLast(s: String) = if(s.isEmpty()) s else s.substring(0,s.offsetByCodePoints(s.length,-1))
        if (editingCode) code = removeLast(code)
        else if (spelling.isNotEmpty()) spelling = removeLast(spelling)
        else { word = removeLast(word); choices = emptyMap(); recalculate() }
    }
    fun close() { table?.let { NativeHandle(it.getLong("handle")).close() }; table=null }
}

@Composable
internal fun QuickWordPanel(draft: QuickWordDraft, paste: () -> String, save: () -> Unit, cancel: () -> Unit) {
    val loaded = draft.table
    val ready = loaded != null && !draft.busy
    val height = (LocalConfiguration.current.screenHeightDp * 0.48f).coerceIn(160f,400f).dp
    Surface {
        Column(Modifier.fillMaxWidth().heightIn(max=height).verticalScroll(rememberScrollState()).padding(horizontal=8.dp)) {
            Text("快速造词",style=MaterialTheme.typography.titleMedium)
            Row {
                FilterChip(selected=!draft.editingCode,onClick={draft.editingCode=false},enabled=ready,label={Text("词语　${draft.word.ifEmpty { "待输入" }}")},modifier=Modifier.weight(1f))
                FilterChip(selected=draft.editingCode,onClick={draft.editingCode=true},enabled=ready && draft.spelling.isEmpty(),label={Text("编码　${draft.code.ifEmpty { "待输入" }}")},modifier=Modifier.weight(1f))
            }
            if(loaded==null && draft.message.isEmpty()) Text("正在读取码表…")
            if(draft.message.isNotEmpty()) Text(draft.message)
            if(draft.spelling.isNotEmpty()) {
                val words=remember(loaded,draft.spelling){draft.matches(draft.spelling)}
                Row(Modifier.horizontalScroll(rememberScrollState())) {
                    TextButton(onClick={draft.addWord(draft.spelling)},enabled=ready){Text("加入原文　${draft.spelling}")}
                    words.forEach { value -> TextButton(onClick={draft.addWord(value)},enabled=ready){Text(value)} }
                }
            } else if(draft.code.isNotEmpty()) {
                val words=remember(loaded,draft.code){draft.matches(draft.code)}
                if(words.isNotEmpty()) Text("同码候选　${words.joinToString("、")}")
            }
            Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.SpaceBetween) {
                TextButton(onClick={draft.paste(paste())},enabled=ready){Text("粘贴")}
                TextButton(onClick=draft::backspace,enabled=ready){Text("退格")}
                TextButton(onClick=cancel,enabled=!draft.busy){Text("取消")}
                Button(onClick=save,enabled=ready && draft.word.isNotBlank() && draft.code.isNotBlank() && draft.spelling.isEmpty()){
                    Text(if(loaded?.optBoolean("enabled")==false) "启用词库并保存" else "保存")
                }
            }
            if(loaded!=null) {
                val keys=remember(loaded) {
                    val charset=loaded.getString("charset")
                    ("qwertyuiopasdfghjklzxcvbnm".filter { it in charset } + charset.filter { it !in 'a'..'z' }).codePoints().toArray().map { String(Character.toChars(it)) }
                }
                keys.chunked(10).forEach { row ->
                    Row(Modifier.fillMaxWidth()) {
                        row.forEach { key ->
                            TextButton(onClick={draft.append(key)},enabled=ready,modifier=Modifier.weight(1f),contentPadding=PaddingValues(0.dp)) { Text(key) }
                        }
                    }
                }
                PhraseResult(draft.preview) { i,c -> if(ready){draft.choices=draft.choices+(i to c); draft.recalculate()} }
            }
        }
    }
}
