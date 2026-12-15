package com.awb.webcam.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.IntentFilter
import android.content.SharedPreferences
import android.os.BatteryManager
import android.os.Binder
import android.os.IBinder
import android.os.PowerManager
import android.view.Surface
import androidx.core.app.NotificationCompat
import com.awb.webcam.camera.CameraController
import com.awb.webcam.net.CameraDescriptor
import com.awb.webcam.net.MdnsAdvertiser
import com.awb.webcam.net.Protocol
import com.awb.webcam.net.StreamServer
import com.awb.webcam.ui.MainActivity
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import org.json.JSONArray
import org.json.JSONObject
import java.net.Inet4Address
import java.net.NetworkInterface
import java.security.SecureRandom

data class WebcamUiState(
    val running: Boolean = false,
    val connected: Boolean = false,
    val peerAddress: String? = null,
    val localIp: String = "0.0.0.0",
    val port: Int = Protocol.DEFAULT_PORT,
    val pin: String = "000000",
    val activeCameraId: String = "0",
    val cameras: List<CameraDescriptor> = emptyList(),
    val width: Int = 1280,
    val height: Int = 720,
    val fps: Int = 30,
    val bitrateBps: Int = 4_000_000,
    val zoomRatio: Float = 1.0f,
    val torchOn: Boolean = false,
    val exposureIndex: Int = 0,
    val manualFocus: Boolean = false,
    val focusDistance: Float = 0.0f,
    val keepScreenOn: Boolean = false
)

// Foreground service so Android doesn't murder the camera stream the second you lock the screen
class WebcamService : Service() {

    inner class LocalBinder : Binder() {
        fun getService(): WebcamService = this@WebcamService
    }

    private val binder = LocalBinder()
    private val _uiState = MutableStateFlow(WebcamUiState(pin = generatePin()))
    val uiState: StateFlow<WebcamUiState> = _uiState.asStateFlow()

    private lateinit var prefs: SharedPreferences
    private lateinit var cameraController: CameraController
    private lateinit var streamServer: StreamServer
    private lateinit var mdnsAdvertiser: MdnsAdvertiser
    private var wakeLock: PowerManager.WakeLock? = null

    override fun onCreate() {
        super.onCreate()
        createNotificationChannel()

        prefs = getSharedPreferences("awb_prefs", MODE_PRIVATE)
        val savedCamId = prefs.getString("camera_id", "0") ?: "0"
        val savedW = prefs.getInt("width", 1280)
        val savedH = prefs.getInt("height", 720)
        val savedFps = prefs.getInt("fps", 30)
        val savedBitrate = prefs.getInt("bitrate_bps", 4_000_000)
        val savedKeepScreenOn = prefs.getBoolean("keep_screen_on", false)

        cameraController = CameraController(
            context = this,
            onEncodedFrame = { data, flags, ts ->
                streamServer.sendVideoFrame(data, flags, ts)
            },
            onVideoConfigured = { camId, w, h, fps, orientation ->
                _uiState.value = _uiState.value.copy(
                    activeCameraId = camId,
                    width = w,
                    height = h,
                    fps = fps
                )
                val vc = JSONObject().apply {
                    put("camera_id", camId)
                    put("width", w)
                    put("height", h)
                    put("fps", fps)
                    put("sensor_orientation", orientation)
                }
                streamServer.sendVideoConfig(vc)
            }
        )
        cameraController.configureInitial(savedW, savedH, savedFps, savedBitrate)

        val cameras = try {
            cameraController.listCameras()
        } catch (_: Exception) {
            emptyList()
        }

        _uiState.value = _uiState.value.copy(
            activeCameraId = savedCamId,
            cameras = cameras,
            width = savedW,
            height = savedH,
            fps = savedFps,
            bitrateBps = savedBitrate,
            keepScreenOn = savedKeepScreenOn
        )

        mdnsAdvertiser = MdnsAdvertiser(this)

        streamServer = StreamServer(
            port = Protocol.DEFAULT_PORT,
            pinProvider = { _uiState.value.pin },
            capabilitiesProvider = { buildCapabilitiesJson() },
            videoConfigProvider = { buildVideoConfigJson() },
            telemetryProvider = { readBatteryTelemetry() },
            onControlCommand = { cmd -> handleControlCommand(cmd) },
            onClientChanged = { connected, peer ->
                _uiState.value = _uiState.value.copy(
                    connected = connected,
                    peerAddress = peer
                )
                updateNotification()
            },
            onRequestKeyframe = { cameraController.requestKeyframe() }
        )
    }

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        startBridge()
        return START_STICKY
    }

    fun startBridge() {
        if (_uiState.value.running) return

        val pm = getSystemService(POWER_SERVICE) as PowerManager
        wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "awb:stream").apply {
            acquire(12 * 60 * 60 * 1000L)
        }

        val cur = _uiState.value
        val cameras = try {
            cameraController.listCameras()
        } catch (_: Exception) {
            cur.cameras
        }
        cameraController.configureInitial(cur.width, cur.height, cur.fps, cur.bitrateBps)

        startForeground(NOTIFICATION_ID, buildNotification())
        cameraController.start(cur.activeCameraId)
        streamServer.start()
        mdnsAdvertiser.start(Protocol.DEFAULT_PORT)

        _uiState.value = _uiState.value.copy(
            running = true,
            cameras = cameras,
            localIp = findLocalIpv4()
        )
    }

    fun stopBridge() {
        if (!_uiState.value.running) return
        mdnsAdvertiser.stop()
        streamServer.stop()
        cameraController.stop()
        try {
            wakeLock?.release()
        } catch (_: Exception) {
        }
        wakeLock = null

        _uiState.value = _uiState.value.copy(
            running = false,
            connected = false,
            peerAddress = null,
            torchOn = false
        )
        stopForeground(STOP_FOREGROUND_REMOVE)
    }

    fun setPreviewSurface(surface: Surface?) {
        cameraController.setPreviewSurface(surface)
    }

    fun regeneratePin() {
        _uiState.value = _uiState.value.copy(pin = generatePin())
    }

    fun flipCamera() {
        if (!_uiState.value.running) return
        val nextId = cameraController.flipCamera()
        prefs.edit().putString("camera_id", nextId).apply()
        _uiState.value = _uiState.value.copy(
            activeCameraId = nextId,
            torchOn = false,
            zoomRatio = 1.0f,
            exposureIndex = 0,
            manualFocus = false
        )
    }

    fun selectCamera(cameraId: String) {
        prefs.edit().putString("camera_id", cameraId).apply()
        if (_uiState.value.running) {
            cameraController.switchCamera(cameraId)
        }
        _uiState.value = _uiState.value.copy(
            activeCameraId = cameraId,
            torchOn = false,
            zoomRatio = 1.0f,
            exposureIndex = 0,
            manualFocus = false
        )
    }

    fun setVideoConfig(width: Int, height: Int, fps: Int, bitrateBps: Int) {
        prefs.edit()
            .putInt("width", width)
            .putInt("height", height)
            .putInt("fps", fps)
            .putInt("bitrate_bps", bitrateBps)
            .apply()
        if (_uiState.value.running) {
            cameraController.setVideo(width, height, fps, bitrateBps)
        } else {
            cameraController.configureInitial(width, height, fps, bitrateBps)
        }
        _uiState.value = _uiState.value.copy(
            width = width,
            height = height,
            fps = fps,
            bitrateBps = bitrateBps
        )
    }

    fun setZoom(ratio: Float) {
        val clamped = ratio.coerceAtLeast(1.0f)
        if (_uiState.value.running) {
            cameraController.setZoom(clamped)
        }
        _uiState.value = _uiState.value.copy(zoomRatio = clamped)
    }

    fun setExposure(evIndex: Int) {
        if (_uiState.value.running) {
            cameraController.setExposure(evIndex)
        }
        _uiState.value = _uiState.value.copy(exposureIndex = evIndex)
    }

    fun setFocus(manual: Boolean, distance: Float?) {
        if (_uiState.value.running) {
            cameraController.setFocus(manual, distance)
        }
        _uiState.value = _uiState.value.copy(
            manualFocus = manual,
            focusDistance = distance ?: _uiState.value.focusDistance
        )
    }

    fun setKeepScreenOn(enabled: Boolean) {
        prefs.edit().putBoolean("keep_screen_on", enabled).apply()
        _uiState.value = _uiState.value.copy(keepScreenOn = enabled)
    }

    fun toggleTorch() {
        if (!_uiState.value.running) return
        val next = !_uiState.value.torchOn
        cameraController.setTorch(next)
        _uiState.value = _uiState.value.copy(torchOn = next)
    }

    private fun handleControlCommand(cmd: JSONObject): String? {
        return when (val type = cmd.optString("type")) {
            "switch_camera" -> {
                val id = cmd.getString("camera_id")
                selectCamera(id)
                null
            }
            "set_video" -> {
                val w = cmd.getInt("width")
                val h = cmd.getInt("height")
                val f = cmd.getInt("fps")
                val br = if (cmd.has("bitrate_bps") && !cmd.isNull("bitrate_bps")) {
                    cmd.getInt("bitrate_bps")
                } else {
                    _uiState.value.bitrateBps
                }
                setVideoConfig(w, h, f, br)
                null
            }
            "set_zoom" -> {
                setZoom(cmd.getDouble("ratio").toFloat())
                null
            }
            "set_torch" -> {
                val en = cmd.getBoolean("enabled")
                cameraController.setTorch(en)
                _uiState.value = _uiState.value.copy(torchOn = en)
                null
            }
            "set_exposure" -> {
                setExposure(cmd.getInt("ev_index"))
                null
            }
            "set_focus" -> {
                val manual = cmd.optString("mode") == "manual"
                val dist = if (cmd.has("distance") && !cmd.isNull("distance")) {
                    cmd.getDouble("distance").toFloat()
                } else null
                setFocus(manual, dist)
                null
            }
            "set_paused" -> {
                cameraController.setPaused(cmd.getBoolean("paused"))
                null
            }
            "request_keyframe" -> {
                cameraController.requestKeyframe()
                null
            }
            else -> "Unsupported command: $type"
        }
    }

    private fun buildCapabilitiesJson(): JSONObject {
        val cams = cameraController.listCameras()
        return JSONObject().apply {
            put("cameras", JSONArray().apply { cams.forEach { put(it.toJson()) } })
            put("active_camera_id", cameraController.activeCameraId)
            put("width", cameraController.width)
            put("height", cameraController.height)
            put("fps", cameraController.fps)
        }
    }

    private fun buildVideoConfigJson(): JSONObject = JSONObject().apply {
        put("camera_id", cameraController.activeCameraId)
        put("width", cameraController.width)
        put("height", cameraController.height)
        put("fps", cameraController.fps)
        put("sensor_orientation", 0)
    }

    private fun readBatteryTelemetry(): Pair<Int?, Float?> {
        val intent = registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        val level = intent?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: -1
        val scale = intent?.getIntExtra(BatteryManager.EXTRA_SCALE, -1) ?: -1
        val pct = if (level >= 0 && scale > 0) ((level * 100) / scale) else null
        val tempTenths = intent?.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, -1) ?: -1
        val tempC = if (tempTenths > 0) tempTenths / 10f else null
        return pct to tempC
    }

    private fun findLocalIpv4(): String {
        try {
            val interfaces = NetworkInterface.getNetworkInterfaces() ?: return "0.0.0.0"
            for (iface in interfaces) {
                if (!iface.isUp || iface.isLoopback) continue
                for (addr in iface.inetAddresses) {
                    if (addr is Inet4Address && !addr.isLoopbackAddress) {
                        return addr.hostAddress ?: continue
                    }
                }
            }
        } catch (_: Exception) {
        }
        return "0.0.0.0"
    }

    private fun generatePin(): String {
        val n = SecureRandom().nextInt(1_000_000)
        return "%06d".format(n)
    }

    private fun createNotificationChannel() {
        val mgr = getSystemService(NotificationManager::class.java)
        val ch = NotificationChannel(
            CHANNEL_ID,
            "Webcam Bridge",
            NotificationManager.IMPORTANCE_LOW
        )
        mgr.createNotificationChannel(ch)
    }

    private fun buildNotification(): Notification {
        val pendingIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE
        )
        val statusText = if (_uiState.value.connected) {
            "Streaming to ${_uiState.value.peerAddress}"
        } else {
            "Waiting for Linux host on port ${Protocol.DEFAULT_PORT}"
        }
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setContentTitle("Android Webcam Bridge")
            .setContentText(statusText)
            .setSmallIcon(android.R.drawable.presence_video_online)
            .setContentIntent(pendingIntent)
            .setOngoing(true)
            .build()
    }

    private fun updateNotification() {
        val mgr = getSystemService(NotificationManager::class.java)
        mgr.notify(NOTIFICATION_ID, buildNotification())
    }

    override fun onDestroy() {
        stopBridge()
        streamServer.destroy()
        super.onDestroy()
    }

    companion object {
        private const val CHANNEL_ID = "awb_webcam"
        private const val NOTIFICATION_ID = 1001
    }
}
