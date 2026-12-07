package org.mywubi

import android.app.Application
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

internal class DiagnosticViewModel(private val app: Application) : AndroidViewModel(app) {
    var rows by mutableStateOf(emptyList<DiagnosticEntry>()); private set
    var loading by mutableStateOf(false); private set
    var status by mutableStateOf(""); private set
    var exporting by mutableStateOf(false); private set
    private var pending: List<DiagnosticEntry>? = null
    var snapshotTime by mutableLongStateOf(0L); private set

    fun refresh() {
        if (loading) return
        viewModelScope.launch {
            loading = true
            status = ""
            try {
                rows = withContext(Dispatchers.IO) { DiagnosticLog.file(app).snapshot() }
                snapshotTime = System.currentTimeMillis()
            } catch (e: Exception) {
                status = "读取失败，请刷新重试：${e.localizedMessage}"
            } finally { loading = false }
        }
    }

    fun prepare(rows: List<DiagnosticEntry>) { pending = rows }

    fun save(uri: Uri?) {
        val selected = pending
        pending = null
        if (uri == null) return
        if (selected == null) { status = "导出已中断，请重新选择要导出的记录"; return }
        viewModelScope.launch {
            exporting = true
            try {
                withContext(Dispatchers.IO) {
                    val output = app.contentResolver.openOutputStream(uri, "wt") ?: error("无法打开所选文件")
                    exportDiagnostics(selected, output)
                }
                status = "已导出 ${selected.size} 条记录"
            } catch (e: Exception) {
                status = "导出失败：${e.localizedMessage}"
            } finally { exporting = false }
        }
    }
}

@Composable
internal fun DiagnosticSettings(model: DiagnosticViewModel) {
    var query by rememberSaveable { mutableStateOf("") }
    var hours by rememberSaveable { mutableIntStateOf(0) }
    var level by rememberSaveable { mutableStateOf("全部级别") }
    var source by rememberSaveable { mutableStateOf("") }
    val filtered = remember(model.rows, model.snapshotTime, query, hours, level, source) {
        filterDiagnostics(model.rows, query, hours, level, DiagnosticSource.entries.find { it.name == source }, model.snapshotTime)
    }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("text/plain"), model::save)
    fun export(rows: List<DiagnosticEntry>) {
        model.prepare(rows)
        picker.launch("MyWubi-诊断日志.txt")
    }
    LaunchedEffect(model) { model.refresh() }
    LazyColumn(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        item {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                OutlinedTextField(query, { query = it }, label = { Text("搜索日志") }, singleLine = true, modifier = Modifier.weight(1f))
                TextButton(onClick = model::refresh, enabled = !model.loading) { Text("刷新") }
            }
        }
        item {
            val times = listOf("全部时间" to "0", "最近一小时" to "1", "最近一天" to "24")
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Box(Modifier.weight(1f)) { TableChoice("时间", times.first { it.second == hours.toString() }.first, times, true) { hours = it.toInt() } }
                val levels = listOf("全部级别", "警告及错误", "ERROR", "WARN", "INFO")
                Box(Modifier.weight(1f)) { TableChoice("级别", level, levels.map { it to it }, true) { level = it } }
            }
        }
        item {
            val sources = listOf("全部来源" to "") + DiagnosticSource.entries.map { it.title to it.name }
            TableChoice("来源", sources.first { it.second == source }.first, sources, true) { source = it }
        }
        item {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button({ export(filtered) }, Modifier.weight(1f), enabled = filtered.isNotEmpty() && !model.exporting) { Text("导出当前结果") }
                OutlinedButton({ export(model.rows) }, Modifier.weight(1f), enabled = model.rows.isNotEmpty() && !model.exporting) { Text("导出全部日志") }
            }
        }
        item {
            if (model.status.isNotEmpty()) Text(model.status)
            Text(when {
                model.loading -> "正在读取日志…"
                model.rows.isEmpty() -> "暂无日志，使用输入法后可刷新查看。"
                filtered.isEmpty() -> "没有匹配的记录，请调整搜索词或筛选条件。"
                else -> "匹配 ${filtered.size} / ${model.rows.size} 条"
            })
        }
        items(filtered) { row ->
            HorizontalDivider()
            SelectionContainer { Text(row.text, style = MaterialTheme.typography.bodyMedium) }
        }
    }
}
