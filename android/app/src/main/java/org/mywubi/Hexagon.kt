package org.mywubi

import android.content.Context
import android.os.Build
import java.io.File
import java.nio.file.Files
import java.nio.file.StandardCopyOption

internal object Hexagon {
    const val revision = "b11429"
    fun supportedChip(soc: String) = soc.equals("SM8845", ignoreCase = true)
    fun supported() = Build.VERSION.SDK_INT >= 31 && supportedChip(Build.SOC_MODEL) &&
        NativeBridge.runtimeAbi() == "arm64-v8a"

    // Runs on the component worker. Only the DSP reads this asset. The Android
    // executable and its host libraries stay in the installer-owned directory.
    fun configure(context: Context) {
        if (!supported()) return
        val lib = context.applicationInfo.nativeLibraryDir
        if (!File(lib, "libmywubi_hexagon_worker.so").isFile) return
        val dir = File(context.codeCacheDir, "hexagon/$revision")
        dir.mkdirs()
        val skel = File(dir, "libggml-htp-v81.so")
        if (!skel.isFile) {
            val temp = File.createTempFile("htp-", ".tmp", dir)
            try {
                context.assets.open("hexagon/$revision/htp-v81.bin").use { src ->
                    temp.outputStream().use { src.copyTo(it) }
                }
                Files.move(temp.toPath(), skel.toPath(), StandardCopyOption.ATOMIC_MOVE)
            } finally { temp.delete() }
        }
        NativeBridge.configureHexagon(lib, dir.absolutePath,
            listOf(Build.FINGERPRINT, revision, BuildConfig.VERSION_CODE, context.applicationInfo.sourceDir).joinToString("|"))
    }
}
