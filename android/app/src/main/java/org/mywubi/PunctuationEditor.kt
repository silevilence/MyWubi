package org.mywubi

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.snapshots.SnapshotStateList
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import org.json.JSONArray
import org.json.JSONObject

private fun String.validOutput() = isNotEmpty() && none(Char::isISOControl)
private data class Output(val half: String, val full: String)

private fun JSONObject.output() = Output(getString("half"), getString("full"))

private data class SymbolRow(
    val name: String, val key: String, val second: Boolean, val default: Output, val paired: String?
)

private fun punctuationRows(): List<SymbolRow> {
    val items = NativeBridge.objectCall("PunctuationRows").getJSONArray("rows")
    return List(items.length()) { i ->
        val row = items.getJSONObject(i)
        SymbolRow(row.getString("name"), row.getString("key"), row.getBoolean("second"),
            row.output(), if (row.isNull("paired")) null else row.getString("paired"))
    }
}

@Composable
internal fun PunctuationSettings(model: SettingsModel, basic: JSONObject) {
    SettingToggle("数字后使用英文标点", basic.optBoolean("ascii_punctuation_after_digit"), !model.busy) {
        model.change("basic", "ascii_punctuation_after_digit", it)
    }
    var open by rememberSaveable { mutableStateOf(false) }
    OutlinedButton(onClick = { open = true }, enabled = !model.busy && model.pack == null) { Text("自定义标点") }
    if (!open) return
    val rows = remember { punctuationRows() }
    val initial = remember {
        val saved = basic.optJSONArray("punctuation") ?: JSONArray()
        val overrides = (0 until saved.length()).map(saved::getJSONObject).associate {
            (it.getString("key") to it.optBoolean("second")) to it.output()
        }
        rows.map { overrides[it.key to it.second] ?: it.default }
    }
    val draft = rememberSaveable(saver = listSaver<SnapshotStateList<Output>, String>(
        save = { entries -> entries.flatMap { listOf(it.half, it.full) } },
        restore = { values -> values.chunked(2).map { Output(it[0], it[1]) }.toMutableStateList() }
    )) { initial.toMutableStateList() }

    Dialog(onDismissRequest = { open = false }, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(Modifier.widthIn(max = 800.dp).fillMaxWidth(0.96f).fillMaxHeight(0.94f),
            shape = MaterialTheme.shapes.extraLarge) {
            Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
                Text("自定义标点", style = MaterialTheme.typography.titleLarge)
                BoxWithConstraints(Modifier.weight(1f)) {
                    val wide = maxWidth >= 600.dp && LocalDensity.current.fontScale <= 1.3f
                    LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        item {
                            Text("可填多个字符，如 …… 或 ——。要原样输出，请填按键本身。",
                                style = MaterialTheme.typography.bodySmall)
                            Row {
                                TextButton(onClick = { rows.forEachIndexed { i, row -> draft[i] = row.default } },
                                    modifier = Modifier.weight(1f)) { Text("恢复全部默认") }
                                TextButton(onClick = {
                                    rows.forEachIndexed { i, row -> row.paired?.let { draft[i] = Output(it, it) } }
                                }, modifier = Modifier.weight(1f)) { Text("使用成对引号") }
                            }
                        }
                        itemsIndexed(rows) { i, row ->
                            val value = draft[i]
                            val reset = { draft[i] = row.default }
                            val name = "${row.name}   键 ${row.key}"
                            val fields: @Composable RowScope.() -> Unit = {
                                for (half in listOf(true, false)) {
                                    val title = if (half) "中文半角" else "中文全角"
                                    val output = if (half) value.half else value.full
                                    OutlinedTextField(value = output, singleLine = true,
                                        onValueChange = { text ->
                                            draft[i] = if (half) draft[i].copy(half = text) else draft[i].copy(full = text)
                                        }, label = { Text(title) }, isError = !output.validOutput(),
                                        modifier = Modifier.weight(1f).semantics { contentDescription = "${row.name} $title" })
                                }
                            }
                            Column {
                                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                    Text(name, Modifier.weight(1.2f))
                                    if (wide) fields()
                                    TextButton(onClick = reset, enabled = value != row.default) { Text("恢复本项") }
                                }
                                if (!wide) Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp), content = fields)
                                Spacer(Modifier.height(8.dp))
                                HorizontalDivider()
                            }
                        }
                    }
                }
                val hasChanges = draft.toList() != initial
                val valid = draft.all { it.half.validOutput() && it.full.validOutput() }
                if (!valid) Text("请填入标点，不可留空或使用控制字符。", color = MaterialTheme.colorScheme.error)
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                    TextButton(onClick = { open = false }) { Text("取消") }
                    Button(enabled = valid && !model.busy, onClick = {
                        if (hasChanges) {
                            val changed = JSONArray()
                            rows.forEachIndexed { i, row ->
                                val output = draft[i]
                                if (output != row.default) changed.put(JSONObject().put("key", row.key)
                                    .put("second", row.second).put("half", output.half).put("full", output.full))
                            }
                            model.change("basic", "punctuation", changed)
                            model.save()
                        }
                        open = false
                    }) { Text(when {
                        !hasChanges -> "确定"
                        model.dirty -> "确定并保存全部更改"
                        else -> "确定并保存"
                    }) }
                }
            }
        }
    }
}
