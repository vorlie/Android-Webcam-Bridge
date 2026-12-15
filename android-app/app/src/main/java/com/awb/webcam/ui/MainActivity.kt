package com.awb.webcam.ui

import android.Manifest
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.SurfaceTexture
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.view.Surface
import android.view.TextureView
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface as ComposeSurface
import androidx.compose.material3.Switch
import androidx.compose.material3.Tab
import androidx.compose.material3.TabRow
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import com.awb.webcam.net.CameraDescriptor
import com.awb.webcam.service.WebcamService
import com.awb.webcam.service.WebcamUiState
import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import kotlinx.coroutines.flow.MutableStateFlow
import kotlin.math.roundToInt

// Compose UI: live preview, QR/PIN pairing, OLED dim mode, and on-device camera settings
class MainActivity : ComponentActivity() {

    private var service: WebcamService? = null
    private var bound = false
    private val serviceState = MutableStateFlow(WebcamUiState())
    private var previewSurface: Surface? = null
    private var hasCameraPermission by mutableStateOf(false)

    private val permissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { results ->
        hasCameraPermission = results[Manifest.permission.CAMERA] == true
        if (hasCameraPermission) {
            startAndBindService()
        }
    }

    private val connection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName?, binder: IBinder?) {
            val svc = (binder as WebcamService.LocalBinder).getService()
            service = svc
            bound = true
            svc.setPreviewSurface(previewSurface)
            lifecycleScopeMirror(svc)
        }

        override fun onServiceDisconnected(name: ComponentName?) {
            service = null
            bound = false
        }
    }

    private fun lifecycleScopeMirror(svc: WebcamService) {
        Thread {
            try {
                kotlinx.coroutines.runBlocking {
                    svc.uiState.collect { st ->
                        serviceState.value = st
                    }
                }
            } catch (_: Exception) {
            }
        }.start()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        hasCameraPermission = ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.CAMERA
        ) == PackageManager.PERMISSION_GRANTED

        if (hasCameraPermission) {
            startAndBindService()
        } else {
            val perms = mutableListOf(Manifest.permission.CAMERA)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                perms.add(Manifest.permission.POST_NOTIFICATIONS)
            }
            permissionLauncher.launch(perms.toTypedArray())
        }

        setContent {
            MaterialTheme(colorScheme = darkColorScheme()) {
                val state by serviceState.collectAsState()

                LaunchedEffect(state.keepScreenOn) {
                    if (state.keepScreenOn) {
                        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    } else {
                        window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    }
                }

                WebcamScreen(
                    state = state,
                    hasPermission = hasCameraPermission,
                    onRequestPermission = {
                        permissionLauncher.launch(arrayOf(Manifest.permission.CAMERA))
                    },
                    onToggleRunning = {
                        val svc = service ?: return@WebcamScreen
                        if (state.running) svc.stopBridge() else svc.startBridge()
                    },
                    onFlipCamera = { service?.flipCamera() },
                    onToggleTorch = { service?.toggleTorch() },
                    onRegeneratePin = { service?.regeneratePin() },
                    onSelectCamera = { service?.selectCamera(it) },
                    onSetVideoConfig = { w, h, fps, br -> service?.setVideoConfig(w, h, fps, br) },
                    onSetZoom = { service?.setZoom(it) },
                    onSetExposure = { service?.setExposure(it) },
                    onSetFocus = { manual, dist -> service?.setFocus(manual, dist) },
                    onSetKeepScreenOn = { service?.setKeepScreenOn(it) },
                    onPreviewSurfaceReady = { surf ->
                        previewSurface = surf
                        service?.setPreviewSurface(surf)
                    }
                )
            }
        }
    }

    private fun startAndBindService() {
        val intent = Intent(this, WebcamService::class.java)
        ContextCompat.startForegroundService(this, intent)
        bindService(intent, connection, Context.BIND_AUTO_CREATE)
    }

    override fun onDestroy() {
        if (bound) {
            service?.setPreviewSurface(null)
            unbindService(connection)
            bound = false
        }
        previewSurface?.release()
        previewSurface = null
        super.onDestroy()
    }
}

@Composable
private fun WebcamScreen(
    state: WebcamUiState,
    hasPermission: Boolean,
    onRequestPermission: () -> Unit,
    onToggleRunning: () -> Unit,
    onFlipCamera: () -> Unit,
    onToggleTorch: () -> Unit,
    onRegeneratePin: () -> Unit,
    onSelectCamera: (String) -> Unit,
    onSetVideoConfig: (Int, Int, Int, Int) -> Unit,
    onSetZoom: (Float) -> Unit,
    onSetExposure: (Int) -> Unit,
    onSetFocus: (Boolean, Float?) -> Unit,
    onSetKeepScreenOn: (Boolean) -> Unit,
    onPreviewSurfaceReady: (Surface?) -> Unit
) {
    var oledDim by remember { mutableStateOf(false) }
    var selectedTab by remember { mutableIntStateOf(0) }

    if (oledDim) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(androidx.compose.ui.graphics.Color.Black)
                .clickable { oledDim = false },
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = "OLED Dim Mode - Tap anywhere to wake\n${if (state.connected) "Streaming (${state.peerAddress})" else "Waiting for host..."}",
                color = androidx.compose.ui.graphics.Color(0xFF444444),
                style = MaterialTheme.typography.bodyMedium
            )
        }
        return
    }

    ComposeSurface(modifier = Modifier.fillMaxSize()) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Text(
                text = "Android Webcam Bridge",
                style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.Bold
            )

            if (!hasPermission) {
                Card {
                    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text("Camera permission is required to stream video to Linux.")
                        Button(onClick = onRequestPermission) {
                            Text("Grant Camera Permission")
                        }
                    }
                }
                return@Column
            }

            // Camera Preview
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(210.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(androidx.compose.ui.graphics.Color.Black)
            ) {
                AndroidView(
                    modifier = Modifier.fillMaxSize(),
                    factory = { ctx ->
                        TextureView(ctx).apply {
                            surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                                override fun onSurfaceTextureAvailable(
                                    st: SurfaceTexture,
                                    w: Int,
                                    h: Int
                                ) {
                                    onPreviewSurfaceReady(Surface(st))
                                }

                                override fun onSurfaceTextureSizeChanged(
                                    st: SurfaceTexture,
                                    w: Int,
                                    h: Int
                                ) {}

                                override fun onSurfaceTextureDestroyed(st: SurfaceTexture): Boolean {
                                    onPreviewSurfaceReady(null)
                                    return true
                                }

                                override fun onSurfaceTextureUpdated(st: SurfaceTexture) {}
                            }
                        }
                    }
                )
            }

            // Status Card
            Card(
                colors = CardDefaults.cardColors(
                    containerColor = MaterialTheme.colorScheme.surfaceVariant
                )
            ) {
                Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(
                        text = when {
                            !state.running -> "Stopped"
                            state.connected -> "Connected: ${state.peerAddress}"
                            else -> "Listening on ${state.localIp}:${state.port}"
                        },
                        fontWeight = FontWeight.SemiBold
                    )
                    Text(
                        text = "Cam ${state.activeCameraId} • ${state.width}x${state.height} @ ${state.fps} fps • ${state.bitrateBps / 1_000_000} Mbps",
                        style = MaterialTheme.typography.bodySmall
                    )
                }
            }

            // Controls Row
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                Button(
                    modifier = Modifier.weight(1f),
                    onClick = onToggleRunning,
                    colors = ButtonDefaults.buttonColors(
                        containerColor = if (state.running) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.primary
                    )
                ) {
                    Text(if (state.running) "Stop" else "Start")
                }
                OutlinedButton(
                    modifier = Modifier.weight(1f),
                    onClick = onFlipCamera,
                    enabled = state.running
                ) {
                    Text("Flip")
                }
                OutlinedButton(
                    modifier = Modifier.weight(1f),
                    onClick = onToggleTorch,
                    enabled = state.running
                ) {
                    Text(if (state.torchOn) "Torch Off" else "Torch On")
                }
            }

            TabRow(selectedTabIndex = selectedTab) {
                Tab(
                    selected = selectedTab == 0,
                    onClick = { selectedTab = 0 },
                    text = { Text("Pairing") }
                )
                Tab(
                    selected = selectedTab == 1,
                    onClick = { selectedTab = 1 },
                    text = { Text("Settings") }
                )
            }

            if (selectedTab == 0) {
                OutlinedButton(
                    modifier = Modifier.fillMaxWidth(),
                    onClick = { oledDim = true }
                ) {
                    Text("OLED Dim Mode (Save Battery)")
                }

                // Wi-Fi PIN & QR Card
                Card {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(14.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Column(
                            modifier = Modifier.weight(1f),
                            verticalArrangement = Arrangement.spacedBy(6.dp)
                        ) {
                            Text("Wi-Fi Pairing", fontWeight = FontWeight.SemiBold)
                            Text(
                                text = "awb connect wifi ${state.localIp}:${state.port} --pin ${state.pin}",
                                fontFamily = FontFamily.Monospace,
                                style = MaterialTheme.typography.bodySmall
                            )
                            Text(
                                text = "PIN: ${state.pin}",
                                style = MaterialTheme.typography.titleLarge,
                                fontFamily = FontFamily.Monospace,
                                fontWeight = FontWeight.Bold
                            )
                            OutlinedButton(onClick = onRegeneratePin) {
                                Text("New PIN")
                            }
                        }
                        Spacer(Modifier.size(12.dp))
                        val qrUri = "awb://wifi?host=${state.localIp}&port=${state.port}&pin=${state.pin}"
                        val qrBitmap = remember(qrUri) { renderQrBitmap(qrUri, 260) }
                        if (qrBitmap != null) {
                            Image(
                                bitmap = qrBitmap.asImageBitmap(),
                                contentDescription = "Pairing QR Code",
                                modifier = Modifier
                                    .size(120.dp)
                                    .clip(RoundedCornerShape(8.dp))
                            )
                        }
                    }
                }
            } else {
                SettingsPanel(
                    state = state,
                    onSelectCamera = onSelectCamera,
                    onSetVideoConfig = onSetVideoConfig,
                    onSetZoom = onSetZoom,
                    onSetExposure = onSetExposure,
                    onSetFocus = onSetFocus,
                    onSetKeepScreenOn = onSetKeepScreenOn
                )
            }
        }
    }
}

@Composable
private fun SettingsPanel(
    state: WebcamUiState,
    onSelectCamera: (String) -> Unit,
    onSetVideoConfig: (Int, Int, Int, Int) -> Unit,
    onSetZoom: (Float) -> Unit,
    onSetExposure: (Int) -> Unit,
    onSetFocus: (Boolean, Float?) -> Unit,
    onSetKeepScreenOn: (Boolean) -> Unit
) {
    val activeCam = state.cameras.firstOrNull { it.id == state.activeCameraId }

    Card {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            // Camera / Lens
            if (state.cameras.isNotEmpty()) {
                Text("Camera / Lens", fontWeight = FontWeight.SemiBold)
                Row(
                    modifier = Modifier.horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    state.cameras.forEach { cam ->
                        FilterChip(
                            selected = cam.id == state.activeCameraId,
                            onClick = { onSelectCamera(cam.id) },
                            label = { Text(cameraLabel(cam)) }
                        )
                    }
                }
            }

            // Resolution
            Text("Resolution", fontWeight = FontWeight.SemiBold)
            val resolutions = listOf(
                640 to 480,
                1280 to 720,
                1920 to 1080
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                resolutions.forEach { (w, h) ->
                    FilterChip(
                        selected = state.width == w && state.height == h,
                        onClick = { onSetVideoConfig(w, h, state.fps, state.bitrateBps) },
                        label = { Text("${w}x$h") }
                    )
                }
            }

            // FPS
            Text("Frame Rate", fontWeight = FontWeight.SemiBold)
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                listOf(15, 24, 30).forEach { targetFps ->
                    FilterChip(
                        selected = state.fps == targetFps,
                        onClick = { onSetVideoConfig(state.width, state.height, targetFps, state.bitrateBps) },
                        label = { Text("$targetFps fps") }
                    )
                }
            }

            // Bitrate
            Text("Video Bitrate", fontWeight = FontWeight.SemiBold)
            Row(
                modifier = Modifier.horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                listOf(2, 4, 6, 8).forEach { mbps ->
                    val bps = mbps * 1_000_000
                    FilterChip(
                        selected = state.bitrateBps == bps,
                        onClick = { onSetVideoConfig(state.width, state.height, state.fps, bps) },
                        label = { Text("$mbps Mbps") }
                    )
                }
            }

            // Zoom
            val minZ = activeCam?.minZoom ?: 1.0f
            val maxZ = (activeCam?.maxZoom ?: 4.0f).coerceAtLeast(minZ + 0.1f)
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text("Zoom (${"%.1f".format(state.zoomRatio)}x)", fontWeight = FontWeight.SemiBold)
                OutlinedButton(onClick = { onSetZoom(1.0f) }) { Text("1x") }
            }
            Slider(
                value = state.zoomRatio.coerceIn(minZ, maxZ),
                onValueChange = onSetZoom,
                valueRange = minZ..maxZ
            )

            // Exposure
            val evMin = (activeCam?.exposureRange?.first ?: -12).toFloat()
            val evMax = (activeCam?.exposureRange?.second ?: 12).toFloat().coerceAtLeast(evMin + 1f)
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text("Exposure (${state.exposureIndex} EV)", fontWeight = FontWeight.SemiBold)
                OutlinedButton(onClick = { onSetExposure(0) }) { Text("Reset") }
            }
            Slider(
                value = state.exposureIndex.toFloat().coerceIn(evMin, evMax),
                onValueChange = { onSetExposure(it.roundToInt()) },
                valueRange = evMin..evMax
            )

            // Manual focus (when supported)
            if (activeCam?.supportsManualFocus == true) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Manual Focus", fontWeight = FontWeight.SemiBold)
                    Switch(
                        checked = state.manualFocus,
                        onCheckedChange = { onSetFocus(it, state.focusDistance) }
                    )
                }
                if (state.manualFocus) {
                    Slider(
                        value = state.focusDistance.coerceIn(0f, 10f),
                        onValueChange = { onSetFocus(true, it) },
                        valueRange = 0f..10f
                    )
                }
            }

            // Keep screen on
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text("Keep Screen On", fontWeight = FontWeight.SemiBold)
                Switch(
                    checked = state.keepScreenOn,
                    onCheckedChange = onSetKeepScreenOn
                )
            }
        }
    }
}

private fun cameraLabel(cam: CameraDescriptor): String {
    val role = when (cam.facing) {
        "back" -> if (cam.hasFlash || cam.supportsManualFocus) "Back Main" else "Back Wide"
        "front" -> if (cam.id == "1") "Front" else "Front Alt"
        else -> "External"
    }
    return "${cam.id} · $role"
}

private fun renderQrBitmap(content: String, sizePx: Int): Bitmap? {
    return try {
        val matrix = QRCodeWriter().encode(content, BarcodeFormat.QR_CODE, sizePx, sizePx)
        val bmp = Bitmap.createBitmap(sizePx, sizePx, Bitmap.Config.RGB_565)
        for (x in 0 until sizePx) {
            for (y in 0 until sizePx) {
                bmp.setPixel(x, y, if (matrix[x, y]) Color.BLACK else Color.WHITE)
            }
        }
        bmp
    } catch (_: Exception) {
        null
    }
}
