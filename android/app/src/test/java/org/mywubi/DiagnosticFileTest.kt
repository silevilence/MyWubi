package org.mywubi

import java.io.ByteArrayOutputStream
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class DiagnosticFileTest {
    @get:Rule val temporary = TemporaryFolder()
    @Test fun rotatedFilesReopenAndExportOnlyCombinedMatches() {
        val dir = temporary.newFolder()
        val log = DiagnosticFile(dir, 96)
        val row = DiagnosticEntry(8_000_000, DiagnosticSource.ENGINE, DiagnosticLevel.WARN, "码表 Load")
        repeat(10) { log.append(row.copy(time = row.time + it)) }
        val reopened = DiagnosticFile(dir, 96)
        val rows = reopened.snapshot()
        assertEquals(row.time + 9, rows.first().time)
        assertTrue(rows.size in 2..9)
        assertTrue(dir.listFiles()!!.sumOf { it.length() } <= 192)
        val now = row.time + 10
        val other = listOf(row.copy(time = 0), row.copy(source = DiagnosticSource.MODEL),
            row.copy(level = DiagnosticLevel.INFO), row.copy(message = "模型"))
        val selected = filterDiagnostics(rows + other, " load ", 1, "警告及错误", row.source, now)
        assertEquals(rows, selected)
        val bytes = ByteArrayOutputStream()
        exportDiagnostics(selected, bytes)
        assertEquals(rows.map { it.text }, bytes.toString("UTF-8").lineSequence().filter { it.isNotEmpty() }.toList())
        assertTrue(filterDiagnostics(rows, "不存在", 0, "全部级别", null, now).isEmpty())
    }
}
