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

class BackupSession(private val app: Application, private val model: SettingsModel,
                    private val call: (JSONObject) -> JSONObject) {
    var items by mutableStateOf(emptyList<JSONObject>()); private set
    var selected by mutableStateOf(emptySet<String>()); private set
    var source by mutableStateOf<File?>(null); private set
    fun toggle(id: String) {
        selected = if (id in selected) selected - id else selected + id
    }

    fun load(uri: Uri? = null) = model.work {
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
                source = file
                items = (0 until rows.length()).map(rows::getJSONObject)
                selected = emptySet()
                model.backupMessage("")
            }
            publish
        } catch (e: Exception) { file?.delete(); throw e }
    }

    fun export(uri: Uri) = model.work {
        val file = File.createTempFile("export-", ".mwb", app.cacheDir)
        try {
            call(JSONObject().put("action", "Export").put("file", file.path).put("selected", JSONArray(selected.toList())))
            app.contentResolver.openOutputStream(uri, "wt")?.use { out -> file.inputStream().use { it.copyTo(out) } }
                ?: error("无法写入备份目标")
        } finally { file.delete() }
        val publish: () -> Unit = { model.backupMessage("备份已导出") }
        publish
    }
    fun close() { source?.delete() }
}

@Composable
fun BackupSettings(model: SettingsModel) {
    val session = model.backup
    val open = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { it?.let(session::load) }
    val save = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { it?.let(session::export) }
    OutlinedButton(onClick = { session.load() }, enabled = !model.busy) { Text("选择本机备份项目") }
    OutlinedButton(onClick = { open.launch(arrayOf("*/*")) }, enabled = !model.busy) { Text("打开备份包") }
    session.items.forEach { item ->
        val id = item.getString("id")
        val selected = id in session.selected
        Row(Modifier.toggleable(selected, enabled = !model.busy, role = Role.Checkbox) { session.toggle(id) },
            verticalAlignment = Alignment.CenterVertically) {
            Checkbox(selected, onCheckedChange = null)
            Text("${item.getString("label")}（${item.getInt("count")} 项，${item.getLong("bytes")} 字节） · ${item.getString("platform")}")
        }
    }
    if (session.items.isNotEmpty()) {
        val bytes = session.items.filter { it.getString("id") in session.selected }.sumOf { it.getLong("bytes") }
        Text("已选 ${session.selected.size} 项，预计 $bytes 字节")
        val enabled = !model.busy && session.selected.isNotEmpty()
        if (session.source == null) {
            Button(onClick = { save.launch("MyWubi.mwb") }, enabled = enabled) { Text("导出已保存版本") }
            if (model.dirty) OutlinedButton(onClick = { model.saveThen { save.launch("MyWubi.mwb") } },
                enabled = enabled && model.pack == null) { Text("先保存再导出") }
        }
    }
}
