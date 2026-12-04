package org.mywubi

import android.app.Application
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.selection.toggleable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

// The phone presents one settings choice while retaining the original archive categories.
private val generalSettingsIds = setOf("settings-basic", "settings-hotkey", "settings-appearance")

class BackupSession(private val app: Application, private val model: SettingsModel,
                    private val call: (JSONObject) -> JSONObject) {
    var items by mutableStateOf(emptyList<JSONObject>()); private set
    var selected by mutableStateOf(emptySet<String>()); private set
    var sourceName by mutableStateOf(""); private set
    var choicesChanged by mutableStateOf(false); private set
    var source by mutableStateOf<File?>(null); private set
    var activate by mutableStateOf<String?>(null); private set
    var replace by mutableStateOf(emptySet<String>()); private set
    var preview by mutableStateOf<JSONObject?>(null); private set
    var modes by mutableStateOf(emptyMap<String,String>()); private set
    var choices by mutableStateOf(emptyMap<String,Boolean>()); private set
    fun strategy(id: String, value: String) { modes = modes + (id to value); cancel() }
    fun choose(key: String, backup: Boolean) { choices = choices + (key to backup); choicesChanged = true }
    fun cancel() { preview = null }
    fun activateTable(id: String) { activate = if (activate == id) null else id; cancel() }
    fun replaceTable(id: String) { replace = if (id in replace) replace - id else replace + id; cancel() }
    fun restore(apply: Boolean) = model.work {
        val options = JSONObject().put("selected", JSONArray(selected.toList()))
            .put("modes", JSONObject(modes)).put("choices", JSONObject(choices))
            .put("replace_tables", JSONArray(replace.toList())).put("activate", activate)
        val request = JSONObject().put("action", "Restore").put("file", checkNotNull(source).path).put("options", options)
        if (apply) request.put("revision", checkNotNull(preview).getString("revision"))
        val result = call(request)
        if (apply) EngineUpdates.request(app)
        val publish: () -> Unit = {
            if (apply) {
                preview = null
                model.afterRestore(result.lines())
            } else { preview = result; choicesChanged = false }
        }
        publish
    }
    fun toggle(ids: Set<String>) {
        cancel()
        if (activate in ids) activate = null
        replace = replace - ids
        selected = if (selected.containsAll(ids)) selected - ids else selected + ids
    }

    fun load(uri: Uri? = null) = model.work {
        val name = uri?.let {
            app.contentResolver.query(it,arrayOf(android.provider.OpenableColumns.DISPLAY_NAME),null,null,null)?.use { cursor ->
                if (cursor.moveToFirst()) cursor.getString(0) else null
            } ?: it.lastPathSegment
        }.orEmpty()
        val file = uri?.let { File.createTempFile("restore-", ".mwb", app.cacheDir) }
        try {
            if (uri != null && file != null) {
                app.contentResolver.openInputStream(uri)?.use { input ->
                    file.outputStream().use { out ->
                        val buffer = ByteArray(65536)
                        var total = 0L
                        while (true) {
                            val n = input.read(buffer)
                            if (n < 0) break
                            total += n
                            require(total <= 514L * 1024 * 1024) { "备份包超过大小限制" }
                            out.write(buffer, 0, n)
                        }
                    }
                } ?: error("无法读取备份包")
            }
            val result = call(JSONObject().put("action", if (file == null) "List" else "Inspect").put("file", file?.path))
            val rows = result.getJSONArray("items")
            val publish: () -> Unit = {
                source?.delete()
                sourceName = name
                source = file
                items = (0 until rows.length()).map(rows::getJSONObject)
                selected = emptySet()
                activate = null; replace = emptySet(); modes = emptyMap(); choices = emptyMap(); cancel()
                model.backupMessage("")
            }
            publish
        } catch (e: Exception) { file?.delete(); throw e }
    }

    fun export(uri: Uri, ids:Set<String> = selected) = model.work {
        val file = File.createTempFile("export-", ".mwb", app.cacheDir)
        try {
            call(JSONObject().put("action", "Export").put("file", file.path).put("selected", JSONArray(ids.toList())))
            app.contentResolver.openOutputStream(uri, "wt")?.use { out -> file.inputStream().use { it.copyTo(out) } }
                ?: error("无法写入备份目标")
        } finally { file.delete() }
        val publish: () -> Unit = { model.backupMessage("备份已导出") }
        publish
    }
    fun close() { source?.delete() }
}

private fun JSONObject.lines(): String = getJSONArray("lines").let { a -> (0 until a.length()).joinToString("\n") { a.getString(it) } }

@Composable
fun BackupSettings(model: SettingsModel) {
    val session = model.backup
    val open = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { it?.let(session::load) }
    val save = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri -> uri?.let { session.export(it) } }
    val backupLocal = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri ->
        val warnings = session.preview?.getJSONArray("warnings")
        if (uri != null && warnings != null) session.export(uri, (0 until warnings.length()).map { warnings.getJSONObject(it).getString("id") }.toSet())
    }
    OutlinedButton(onClick = { session.load() }, enabled = !model.busy) { Text("选择本机备份项目") }
    OutlinedButton(onClick = { open.launch(arrayOf("*/*")) }, enabled = !model.busy) { Text("打开备份包") }
    if (session.source != null) Text("备份包 · ${session.sourceName}")
    val groups = remember(session.items) {
        session.items.groupBy { item ->
            val id = item.getString("id")
            if (id in generalSettingsIds) "general" else id
        }
    }
    groups.forEach { (group, members) ->
        val item = members.first()
        val id = item.getString("id")
        val ids = members.map { it.getString("id") }.toSet()
        val selected = session.selected.containsAll(ids)
        Row(Modifier.toggleable(selected, enabled = !model.busy, role = Role.Checkbox) { session.toggle(ids) },
            verticalAlignment = Alignment.CenterVertically) {
            Checkbox(selected, onCheckedChange = null)
            if (group == "general") Text("常规设置（${members.sumOf { it.getLong("bytes") }} 字节）")
            else Text("${item.getString("label")}（${item.getInt("count")} 项，${item.getLong("bytes")} 字节） · ${item.getString("platform")}")
        }
        if (session.source != null && selected && id in listOf("manual","learning","prediction")) {
            val strategies = listOf("不导入" to "skip","融合" to "merge","覆盖" to "replace")
            TableChoice("导入方式", strategies.first { it.second == (session.modes[id] ?: "merge") }.first,
                strategies, !model.busy) { session.strategy(id,it) }
        }
        if (session.source != null && selected && item.getString("kind") == "table") {
            SettingToggle("导入后启用这张码表", session.activate == id, !model.busy) { session.activateTable(id) }
            SettingToggle("允许替换同名码表（默认另存）", id in session.replace, !model.busy) { session.replaceTable(id) }
        }
    }
    if (session.items.isNotEmpty()) {
        val bytes = session.items.filter { it.getString("id") in session.selected }.sumOf { it.getLong("bytes") }
        val count = groups.values.count { it.first().getString("id") in session.selected }
        Text("已选 $count 项，预计 $bytes 字节")
        val enabled = !model.busy && session.selected.isNotEmpty()
        if (session.source == null) {
            Button(onClick = { save.launch("MyWubi.mwb") }, enabled = enabled) { Text("导出已保存版本") }
            if (model.dirty) OutlinedButton(onClick = { model.saveThen { save.launch("MyWubi.mwb") } },
                enabled = enabled && model.pack == null) { Text("先保存再导出") }
        } else {
            Button(onClick = { session.restore(false) }, enabled = enabled) { Text("预览恢复") }
            session.preview?.let { result ->
                Text(result.lines())
                val conflicts = result.getJSONArray("conflicts")
                var ready = true
                for (i in 0 until conflicts.length()) {
                    val conflict = conflicts.getJSONObject(i)
                    val key = conflict.getString("key")
                    val chosen = session.choices[key] ?: if (conflict.getBoolean("required")) null else false
                    if (chosen == null) ready = false
                    val options = listOf("本机 ${conflict.getString("local")}" to "local",
                        "备份 ${conflict.getString("remote")}" to "remote")
                    TableChoice(conflict.getString("label"), chosen?.let { options[if(it) 1 else 0].first } ?: "请选择",
                        options, !model.busy) { session.choose(key,it == "remote") }
                }
                if (session.choicesChanged) OutlinedButton(onClick = { session.restore(false) }, enabled = !model.busy) { Text("更新冲突预览") }
                if (result.getJSONArray("warnings").length() > 0) OutlinedButton(onClick = { backupLocal.launch("MyWubi-local.mwb") }, enabled = !model.busy) { Text("先备份本机数据") }
                if (model.dirty) Text("请先保存设置草稿，再应用恢复。")
                Button(onClick = { session.restore(true) }, enabled = enabled && ready && !session.choicesChanged && !model.dirty) { Text(result.getString("confirmation")) }
                OutlinedButton(onClick = session::cancel, enabled = !model.busy) { Text("取消") }
            }
        }
    }
}
