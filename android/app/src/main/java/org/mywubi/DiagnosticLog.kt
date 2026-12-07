package org.mywubi

import android.content.Context
import android.util.Log
import java.io.File
import java.io.OutputStream
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

internal enum class DiagnosticSource(val title: String) {
    SETTINGS("设置程序"), ENGINE("输入引擎"), MODEL("预测模型")
}

internal enum class DiagnosticLevel { INFO, WARN, ERROR }

internal data class DiagnosticEntry(
    val time: Long, val source: DiagnosticSource, val level: DiagnosticLevel, val message: String
) {
    val text = "${formatter.format(Instant.ofEpochMilli(time))} · ${source.title} · [$level] $message"

    private companion object {
        val formatter: DateTimeFormatter = DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm:ss.SSS XXX")
            .withZone(ZoneId.systemDefault())
    }
}

// The settings activity and IME share the application's default process.
internal class DiagnosticFile(private val directory: File, private val segmentBytes: Long = 512 * 1024) {
    private val current = File(directory, "events.log")
    private val previous = File(directory, "events.log.1")

    @Synchronized fun append(entry: DiagnosticEntry) {
        Files.createDirectories(directory.toPath())
        val line = "${entry.time}\t${entry.source}\t${entry.level}\t${entry.message}\n".toByteArray(Charsets.UTF_8)
        require(line.size <= segmentBytes)
        if (current.length() + line.size > segmentBytes) {
            Files.move(current.toPath(), previous.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
        }
        current.appendBytes(line)
    }

    @Synchronized fun snapshot(): List<DiagnosticEntry> = buildList {
        for (file in listOf(previous, current)) {
            if (!file.exists()) continue
            file.forEachLine(Charsets.UTF_8) { line ->
                val fields = line.split('\t', limit = 4)
                if (fields.size == 4) {
                    val time = fields[0].toLongOrNull()
                    val source = DiagnosticSource.entries.find { it.name == fields[1] }
                    val level = DiagnosticLevel.entries.find { it.name == fields[2] }
                    if (time != null && source != null && level != null) add(DiagnosticEntry(time, source, level, fields[3]))
                }
            }
        }
    }.asReversed().sortedByDescending { it.time }
}

internal object DiagnosticLog {
    @Volatile private var store: DiagnosticFile? = null

    fun file(context: Context): DiagnosticFile = store ?: synchronized(this) {
        store ?: DiagnosticFile(File(context.filesDir, "diagnostics")).also { store = it }
    }

    // Only fixed event names and numeric/native error categories go into the log.
    // Caller performs these operations on a worker, outside typing and rendering.
    fun record(context: Context, source: DiagnosticSource, level: DiagnosticLevel, message: String) {
        try {
            file(context).append(DiagnosticEntry(System.currentTimeMillis(), source, level, message))
        } catch (e: Exception) {
            Log.w("MyWubi", "诊断日志写入失败", e)
        }
    }

    fun <T> measure(context: Context, source: DiagnosticSource, action: String, operation: () -> T): T {
        val start = System.nanoTime()
        try {
            val result = operation()
            record(context, source, DiagnosticLevel.INFO, "${action}完成 · ${(System.nanoTime() - start) / 1_000_000} ms")
            return result
        } catch (e: Exception) {
            val reason = if (e is ProtocolException) "引擎错误 ${e.code}" else e.javaClass.simpleName
            record(context, source, DiagnosticLevel.ERROR, "${action}失败 · $reason")
            throw e
        }
    }
}

internal fun filterDiagnostics(
    entries: List<DiagnosticEntry>, query: String, periodHours: Int, level: String,
    source: DiagnosticSource?, now: Long
): List<DiagnosticEntry> {
    val keyword = query.trim()
    return entries.filter {
        (periodHours == 0 || it.time in (now - periodHours * 3_600_000L)..now) &&
            (source == null || it.source == source) &&
            when (level) {
                "全部级别" -> true
                "警告及错误" -> it.level == DiagnosticLevel.ERROR || it.level == DiagnosticLevel.WARN
                else -> it.level.name == level
            } && (keyword.isEmpty() || it.text.contains(keyword, ignoreCase = true))
    }
}

internal fun exportDiagnostics(rows: List<DiagnosticEntry>, destination: OutputStream) {
    destination.bufferedWriter(Charsets.UTF_8).use { writer ->
        for (row in rows) {
            writer.write(row.text)
            writer.newLine()
        }
    }
}
