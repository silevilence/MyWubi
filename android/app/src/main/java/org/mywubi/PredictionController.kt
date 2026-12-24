package org.mywubi

import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import org.json.JSONObject

/** Rust owns the bounded workers. This controller only exchanges small messages
 * and polls on the main looper; no model I/O or inference runs on that looper. */
class PredictionController(
    private val context: Context,
    private val modelConfigured: (Boolean) -> Unit = {},
    private val changed: () -> Unit
) {
    private var reportedConfiguration: Pair<String, Boolean>? = null
    private val main=Handler(Looper.getMainLooper())
    private val workers = PredictionWorkers()
    private var route: PredictionRoute? = null
    internal var published: PredictionOutcome? = null
        private set
    private var currentSession:Long?=null
    private var configured=false
    private var configuredFor=""
    private var pressureChecked=0L
    private var pressure=false
    private var lifecycleAllowed=false
    private var personalConfig:java.io.File?=null
    private var learningVisible=false
    private val learningPoll=Runnable { if(learningVisible)learning(false,true) }
    fun configurePersonal(file:java.io.File, learningEnabled:Boolean) {
        if (!learningEnabled && personalConfig != null) learning(false, false)
        personalConfig = file.takeIf { learningEnabled }
    }
    fun learning(busy:Boolean,visible:Boolean) {
        learningVisible=visible
        main.removeCallbacks(learningPoll)
        val file=personalConfig ?: return
        // Only an idle, visible keyboard can start work. Keep battery and memory
        // service calls off the touch path while still notifying the worker to stop.
        val allowed = visible && !busy && !resourcePressure() &&
            context.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
                ?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0)?.let { it != 0 } == true
        runCatching{workers.personal("Learning","config" to file.absolutePath,"allowed" to allowed,"busy" to busy)}
        if(visible)main.postDelayed(learningPoll,1000)
    }
    private val poll=Runnable { currentSession?.let { update(it,lifecycleAllowed) } }
    private fun resourcePressure():Boolean {
        val now=android.os.SystemClock.elapsedRealtime()
        if(now-pressureChecked<1000) return pressure
        pressureChecked=now
        pressure=predictionLimited(context)
        return pressure
    }
    fun cancel() {
        if (route != null) workers.invalidate()
        route = null
        published = null
        main.removeCallbacks(poll)
    }
    fun pause() {
        learning(false,false)
        lifecycleAllowed=false
        cancel()
        if(configured) runCatching { workers.model("Pause","paused" to true) }
    }
    fun update(session:Long,allowed:Boolean) {
        lifecycleAllowed=allowed
        try { updateChecked(session,allowed) }
        catch (_:RuntimeException) {
            cancel()
            // Keep checking the core's deadline even when a device service or
            // native endpoint is unavailable; ordinary input stays usable.
            if(allowed) main.postDelayed(poll,16)
        }
    }
    private fun updateChecked(session:Long,allowed:Boolean) {
        if(currentSession!=null && currentSession!=session) cancel()
        currentSession=session
        if(!allowed) {pause();return}
        val work = predictionWork(session)
        val config = work.getJSONObject("config")
        val request = work.optJSONObject("request")
        val hasModel = config.optBoolean("enabled") && !config.isNull("model")
        val preload = hasModel && config.optString("loading") == "preload_keep"
        main.removeCallbacks(poll)
        val needsModel = preload || (hasModel && work.requestsGeneral())
        val modelIdentity = if (hasModel && (configured || needsModel)) {
            work.getString("root") + config.toString() + OnnxRuntime.status.value.name + NpuValidation.revision.get()
        } else null
        // A fast personal result may never request general inference. Retire
        // a previous resident model even when this round needs no worker.
        if (configured && configuredFor != modelIdentity) closeModel()
        if (request == null && route != null) cancel()
        if (request == null && !preload) return

        val limited = resourcePressure()
        if (limited && configured) runCatching { workers.model("Pause", "paused" to true) }
        fun prepareGeneral() = needsModel && !limited && modelIdentity != null &&
            runCatching { configure(work.getString("root"), config, modelIdentity) }.getOrDefault(false)
        val prepared = preload && prepareGeneral()
        if (request == null) {
            main.postDelayed(poll, 1000)
            return
        }
        val identity = request.getJSONObject("key").toString()
        val current = route?.takeIf { it.identity == identity } ?: run {
            if (route != null) cancel()
            PredictionRoute(session, work, workers).also { route = it }
        }
        val outcome = current.poll(work, limited) { if (preload) prepared else prepareGeneral() }
        if (outcome == null) {
            main.postDelayed(poll, current.nextPollMs)
            return
        }
        route = null
        // Per-word diagnostics belong to an explicit preview, never the keyboard history.
        published = outcome.copy(report = null)
        if (outcome.source != "Stale") {
            LastPredictionDevice.path = outcome.path
            current.model?.let { model ->
                outcome.modelOutcome?.let { LastPredictionDevice.record(model, it, outcome.execution) }
            }
        }
        changed()
    }

    private fun configure(root: String, config: JSONObject, identity: String): Boolean {
        if (!configured) {
            val ok = workers.model("Configure", "root" to root, "config" to config.forRecall()).getBoolean("ok")
            if (reportedConfiguration != (identity to ok)) {
                reportedConfiguration = identity to ok
                modelConfigured(ok)
            }
            if (!ok) return false
            configured = true
            configuredFor = identity
        }
        return workers.model("Pause", "paused" to false).getBoolean("ok")
    }

    private fun closeModel() {
        if (configured) runCatching { workers.model("Close") }
        configured = false
        configuredFor = ""
    }

    fun close() {
        pause()
        runCatching { workers.personal("Close") }
        closeModel()
        currentSession = null
    }
}

internal fun predictionLimited(context: Context):Boolean {
    val memory=ActivityManager.MemoryInfo()
    context.getSystemService(ActivityManager::class.java).getMemoryInfo(memory)
    if(memory.lowMemory) return true
    val power=context.getSystemService(PowerManager::class.java)
    if(power.isPowerSaveMode || (Build.VERSION.SDK_INT>=29 && power.currentThermalStatus>=PowerManager.THERMAL_STATUS_SEVERE)) return true
    val battery=context.registerReceiver(null,IntentFilter(Intent.ACTION_BATTERY_CHANGED)) ?: return false
    val level=battery.getIntExtra(BatteryManager.EXTRA_LEVEL,-1)
    val scale=battery.getIntExtra(BatteryManager.EXTRA_SCALE,100)
    return battery.getIntExtra(BatteryManager.EXTRA_PLUGGED,0)==0 && level>=0 && scale>0 && level*100/scale<=15
}
