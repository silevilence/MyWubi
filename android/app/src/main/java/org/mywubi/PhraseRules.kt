package org.mywubi

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

@Composable
internal fun PhraseTable(path: File, content: @Composable (JSONObject) -> Unit) {
    var table by remember(path) { mutableStateOf<JSONObject?>(null) }
    var error by remember(path) { mutableStateOf("") }
    LaunchedEffect(path) {
        var handle: NativeHandle? = null
        try {
            table = withContext(Dispatchers.IO) {
                NativeBridge.objectCall("OpenPhraseTable", "path" to path.path).also {
                    handle = NativeHandle(it.getLong("handle"))
                }
            }
            awaitCancellation()
        } catch (e: ProtocolException) {
            error = e.message.orEmpty()
        } finally { handle?.close() }
    }
    val loaded = table
    if (loaded != null) content(loaded) else Text(error.ifEmpty { "正在读取单字全码…" })
}

internal fun phrasePreview(table: JSONObject, scheme: JSONObject, length: Int, word: String, choices: Map<Int,String>): JSONObject =
    NativeBridge.objectCall("PreviewPhrase", "handle" to table.getLong("handle"), "scheme" to scheme,
        "max_len" to length, "word" to word, "choices" to JSONObject(choices.mapKeys { it.key.toString() }))

@Composable
internal fun PhraseResult(result: JSONObject, choose: (Int,String) -> Unit) {
    val rows = result.optJSONArray("characters") ?: JSONArray()
    for (i in 0 until rows.length()) {
        val row = rows.getJSONObject(i)
        val spans = row.getJSONArray("spans")
        val emphasis = SpanStyle(color = MaterialTheme.colorScheme.primary, fontWeight = FontWeight.Bold, textDecoration = TextDecoration.Underline)
        Text(buildAnnotatedString {
            append("第 ${i+1} 字　${row.getString("ch")}　")
            val letters = row.getString("code").codePoints().toArray()
            letters.forEachIndexed { j, c ->
                val used = (0 until spans.length()).any { n ->
                    val range = spans.getJSONArray(n)
                    j+1 in range.getInt(0)..range.getInt(1)
                }
                val letter = String(Character.toChars(c))
                if (used) withStyle(emphasis) { append(letter) } else append(letter)
            }
        })
        val options = row.getJSONArray("options")
        if (options.length() > 0) {
            TableChoice("选择全码", row.optString("code").ifEmpty { "请选择" },
                (0 until options.length()).map { options.getString(it).let { code -> code to code } }, true) { choose(i+1,it) }
        }
    }
    result.optString("message").takeIf { it.isNotEmpty() }?.let { Text(it) }
    result.optString("code").takeIf { it.isNotEmpty() }?.let { Text("推荐编码　$it", fontWeight = FontWeight.Bold) }
}

@Composable
private fun NumberField(label: String, value: Int, min: Int, enabled: Boolean, change: (Int) -> Unit) {
    Row {
        Text(label, Modifier.weight(1f).padding(top = 12.dp))
        TextButton(modifier=Modifier.semantics { contentDescription="减少$label" },onClick = { change(value-1) }, enabled = enabled && value > min) { Text("−") }
        Text(value.toString(), Modifier.padding(top = 12.dp))
        TextButton(modifier=Modifier.semantics { contentDescription="增加$label" },onClick = { change(value+1) }, enabled = enabled && value < 255) { Text("+") }
    }
}

@Composable
internal fun PhraseRuleEditor(path: File, header: JSONObject, enabled: Boolean, change: (JSONObject) -> Unit) {
    var expanded by androidx.compose.runtime.saveable.rememberSaveable(path) { mutableStateOf(false) }
    OutlinedButton(onClick = { expanded = !expanded }) { Text(if (expanded) "收起造词规则" else "造词规则与试算") }
    if (!expanded) return
    PhraseTable(path) { table ->
        val scheme = header.optJSONObject("phrase") ?: table.getJSONObject("scheme")
        val rules = scheme.optJSONArray("rules") ?: JSONArray()
        fun edit(action: (JSONObject, JSONArray) -> Unit) {
            val copy = JSONObject(scheme.toString())
            val list = copy.optJSONArray("rules") ?: JSONArray().also { copy.put("rules", it) }
            action(copy,list)
            change(copy)
        }
        val modes = listOf("手填编码" to "manual","五笔常用规则" to "wubi","自定义规则" to "custom")
        val mode = scheme.optString("mode","manual")
        TableChoice("造词方式", modes.first { it.second == mode }.first, modes, enabled) { selected ->
            edit { copy,list ->
                copy.put("mode", selected)
                if (selected == "custom" && list.length() == 0) copy.put("rules", table.getJSONArray("preset"))
            }
        }
        if (mode != "manual") {
            NumberField("单字全码长度（0 按每字最长码）",scheme.optInt("full_length"),0,enabled) { n -> edit { copy,_ -> copy.put("full_length",n) } }
            if (mode == "custom") {
                for (i in 0 until rules.length()) {
                    val rule = rules.getJSONObject(i)
                    HorizontalDivider()
                    for ((key,label) in listOf("min" to "词长从","max" to "至（0 不限）")) {
                        NumberField(label,rule.getInt(key),if (key=="min") 1 else 0,enabled) { n -> edit { _,list -> list.getJSONObject(i).put(key,n) } }
                    }
                    val segments = rule.getJSONArray("segments")
                    for (j in 0 until segments.length()) {
                        Text("取码段 ${j+1}",fontWeight=FontWeight.Bold)
                        val last = segments.getJSONObject(j).getInt("character") == 0
                        SettingToggle("取末字", last, enabled) { value ->
                            edit { _,list -> list.getJSONObject(i).getJSONArray("segments").getJSONObject(j).put("character", if(value) 0 else 1) }
                        }
                        for ((key,label) in listOf("character" to "取第几个字","first" to "从第几码","last" to "至第几码")) {
                            if (key == "character" && last) continue
                            NumberField(label,segments.getJSONObject(j).getInt(key),1,enabled) { n ->
                                edit { _,list -> list.getJSONObject(i).getJSONArray("segments").getJSONObject(j).put(key,n) }
                            }
                        }
                        TextButton(onClick={edit { _,list -> list.getJSONObject(i).getJSONArray("segments").remove(j) }},enabled=enabled) { Text("移除段") }
                    }
                    Row {
                        TextButton(onClick={edit { _,list -> list.getJSONObject(i).getJSONArray("segments").put(segment()) }},enabled=enabled) { Text("添加取码段") }
                        TextButton(onClick={edit { _,list -> list.remove(i) }},enabled=enabled) { Text("删除规则") }
                    }
                }
                OutlinedButton(onClick={edit { _,list -> list.put(JSONObject().put("min",2).put("max",2).put("segments",JSONArray().put(segment()))) }},enabled=enabled) { Text("添加词长规则") }
            }
            var word by androidx.compose.runtime.saveable.rememberSaveable(path) { mutableStateOf("") }
            var choices by remember(path,word) { mutableStateOf(emptyMap<Int,String>()) }
            OutlinedTextField(word,{word=it},modifier=Modifier.semantics { contentDescription="试算示例词" },singleLine=true,label={Text("示例词")})
            val max = header.optInt("max_code_len")
            if (max in 1..255 && word.isNotEmpty()) {
                val rulesJson = scheme.toString()
                key(rulesJson, max, word, choices) {
                    val result = remember(table) { phrasePreview(table, scheme, max, word, choices) }
                    PhraseResult(result) { i,c -> choices=choices+(i to c) }
                }
            }
        }
    }
}

private fun segment() = JSONObject().put("character",0).put("first",1).put("last",1)
