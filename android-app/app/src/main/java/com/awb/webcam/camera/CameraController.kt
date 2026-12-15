package com.awb.webcam.camera

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.ImageFormat
import android.graphics.Rect
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.params.OutputConfiguration
import android.hardware.camera2.params.SessionConfiguration
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.util.Log
import android.util.Range
import android.view.Surface
import com.awb.webcam.net.CameraDescriptor
import java.util.concurrent.Executors

// Wrangles Camera2 lenses, zoom, torch, EV, and focus without upsetting vendor HALs
class CameraController(
    private val context: Context,
    private val onEncodedFrame: (data: ByteArray, flags: Int, timestampUs: Long) -> Unit,
    private val onVideoConfigured: (cameraId: String, width: Int, height: Int, fps: Int, sensorOrientation: Int) -> Unit
) {
    private val cameraManager = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
    private var thread: HandlerThread? = null
    private var handler: Handler? = null

    private var cameraDevice: CameraDevice? = null
    private var captureSession: CameraCaptureSession? = null
    private var encoder: H264Encoder? = null

    private var previewSurface: Surface? = null

    var activeCameraId: String = "0"
        private set
    var width: Int = 1280
        private set
    var height: Int = 720
        private set
    var fps: Int = 30
        private set
    var bitrateBps: Int = 4_000_000
        private set

    private var zoomRatio: Float = 1.0f
    private var torchEnabled: Boolean = false
    private var exposureIndex: Int = 0
    private var manualFocus: Boolean = false
    private var focusDistance: Float = 0.0f
    private var paused: Boolean = false

    fun listCameras(): List<CameraDescriptor> {
        val out = mutableListOf<CameraDescriptor>()
        for (id in cameraManager.cameraIdList) {
            val ch = cameraManager.getCameraCharacteristics(id)
            val facing = when (ch.get(CameraCharacteristics.LENS_FACING)) {
                CameraCharacteristics.LENS_FACING_FRONT -> "front"
                CameraCharacteristics.LENS_FACING_EXTERNAL -> "external"
                else -> "back"
            }
            val orientation = ch.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0
            val map = ch.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
            val sizes = map?.getOutputSizes(SurfaceTexture::class.java)
                ?.filter { it.width >= 640 && it.height >= 480 && it.width <= 1920 && it.height <= 1080 }
                ?.distinctBy { it.width to it.height }
                ?.sortedByDescending { it.width * it.height }
                ?.take(8)
                ?.map { it.width to it.height }
                ?: listOf(1280 to 720, 1920 to 1080)

            val fpsRanges = ch.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
                ?.map { it.lower to it.upper }
                ?.distinct()
                ?: listOf(30 to 30)

            val (minZoom, maxZoom) = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                val zr = ch.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE)
                (zr?.lower ?: 1.0f) to (zr?.upper ?: 1.0f)
            } else {
                val maxDigital = ch.get(CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM) ?: 1.0f
                1.0f to maxDigital
            }

            val hasFlash = ch.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true
            val aeRange = ch.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_RANGE)
            val minFocusDist = ch.get(CameraCharacteristics.LENS_INFO_MINIMUM_FOCUS_DISTANCE) ?: 0f

            out.add(
                CameraDescriptor(
                    id = id,
                    facing = facing,
                    sensorOrientation = orientation,
                    resolutions = sizes,
                    fpsRanges = fpsRanges,
                    minZoom = minZoom,
                    maxZoom = maxZoom,
                    hasFlash = hasFlash,
                    exposureRange = (aeRange?.lower ?: 0) to (aeRange?.upper ?: 0),
                    supportsManualFocus = minFocusDist > 0f
                )
            )
        }
        return out
    }

    fun configureInitial(w: Int, h: Int, targetFps: Int, bitrate: Int) {
        width = w
        height = h
        fps = targetFps
        bitrateBps = bitrate
    }

    fun setPreviewSurface(surface: Surface?) {
        previewSurface = surface
        if (cameraDevice != null) {
            handler?.post { recreateSession() }
        }
    }

    @SuppressLint("MissingPermission")
    fun start(cameraId: String? = null) {
        stop()
        val t = HandlerThread("awb-camera").apply { start() }
        thread = t
        handler = Handler(t.looper)

        val cameras = cameraManager.cameraIdList
        activeCameraId = when {
            cameraId != null && cameras.contains(cameraId) -> cameraId
            cameras.isNotEmpty() -> cameras[0]
            else -> throw IllegalStateException("No cameras found on device")
        }

        openCamera(activeCameraId)
    }

    @SuppressLint("MissingPermission")
    private fun openCamera(camId: String) {
        val h = handler ?: return
        cameraManager.openCamera(camId, object : CameraDevice.StateCallback() {
            override fun onOpened(camera: CameraDevice) {
                cameraDevice = camera
                recreateSession()
            }

            override fun onDisconnected(camera: CameraDevice) {
                camera.close()
                if (cameraDevice === camera) cameraDevice = null
            }

            override fun onError(camera: CameraDevice, error: Int) {
                Log.e("CameraController", "Camera $camId error: $error")
                camera.close()
                if (cameraDevice === camera) cameraDevice = null
            }
        }, h)
    }

    private fun recreateSession() {
        val device = cameraDevice ?: return
        try {
            captureSession?.stopRepeating()
        } catch (_: Exception) {
        }
        try {
            captureSession?.close()
        } catch (_: Exception) {
        }
        captureSession = null
        encoder?.stop()

        try {
            val enc = H264Encoder(width, height, fps, bitrateBps, onEncodedFrame)
            val encSurface = enc.start()
            encoder = enc

            val surfaces = mutableListOf(encSurface)
            previewSurface?.takeIf { it.isValid }?.let { surfaces.add(it) }

            val ch = cameraManager.getCameraCharacteristics(activeCameraId)
            val sensorOrientation = ch.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0
            onVideoConfigured(activeCameraId, width, height, fps, sensorOrientation)

            val callback = object : CameraCaptureSession.StateCallback() {
                override fun onConfigured(session: CameraCaptureSession) {
                    captureSession = session
                    applyRepeatingRequest()
                }

                override fun onConfigureFailed(session: CameraCaptureSession) {
                    Log.e("CameraController", "Session configuration failed for ${width}x$height")
                }
            }

            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                val configs = surfaces.map { OutputConfiguration(it) }
                val sessionConfig = SessionConfiguration(
                    SessionConfiguration.SESSION_REGULAR,
                    configs,
                    Executors.newSingleThreadExecutor(),
                    callback
                )
                device.createCaptureSession(sessionConfig)
            } else {
                @Suppress("DEPRECATION")
                device.createCaptureSession(surfaces, callback, handler)
            }
        } catch (e: Exception) {
            Log.w("CameraController", "recreateSession failed", e)
        }
    }

    private fun applyRepeatingRequest() {
        val device = cameraDevice ?: return
        val session = captureSession ?: return
        val encSurface = encoder?.inputSurface ?: return
        if (paused) {
            try {
                session.stopRepeating()
            } catch (_: Exception) {
            }
            return
        }

        val builder = device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD).apply {
            addTarget(encSurface)
            previewSurface?.takeIf { it.isValid }?.let { addTarget(it) }

            set(CaptureRequest.CONTROL_MODE, CaptureRequest.CONTROL_MODE_AUTO)
            set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, Range(fps, fps))
            set(
                CaptureRequest.FLASH_MODE,
                if (torchEnabled) CaptureRequest.FLASH_MODE_TORCH else CaptureRequest.FLASH_MODE_OFF
            )
            set(CaptureRequest.CONTROL_AE_EXPOSURE_COMPENSATION, exposureIndex)

            if (manualFocus) {
                set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_OFF)
                set(CaptureRequest.LENS_FOCUS_DISTANCE, focusDistance)
            } else {
                set(
                    CaptureRequest.CONTROL_AF_MODE,
                    CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO
                )
            }

            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                set(CaptureRequest.CONTROL_ZOOM_RATIO, zoomRatio)
            } else if (zoomRatio > 1.0f) {
                val ch = cameraManager.getCameraCharacteristics(activeCameraId)
                val activeRect = ch.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE)
                if (activeRect != null) {
                    val cropW = (activeRect.width() / zoomRatio).toInt()
                    val cropH = (activeRect.height() / zoomRatio).toInt()
                    val left = (activeRect.width() - cropW) / 2
                    val top = (activeRect.height() - cropH) / 2
                    set(
                        CaptureRequest.SCALER_CROP_REGION,
                        Rect(left, top, left + cropW, top + cropH)
                    )
                }
            }
        }

        try {
            session.setRepeatingRequest(builder.build(), null, handler)
        } catch (e: Exception) {
            Log.w("CameraController", "setRepeatingRequest failed", e)
        }
    }

    fun switchCamera(cameraId: String) {
        if (!cameraManager.cameraIdList.contains(cameraId)) {
            throw IllegalArgumentException("Unknown camera id: $cameraId")
        }
        activeCameraId = cameraId
        zoomRatio = 1.0f
        torchEnabled = false
        exposureIndex = 0
        manualFocus = false
        handler?.post {
            captureSession?.close()
            captureSession = null
            cameraDevice?.close()
            cameraDevice = null
            openCamera(cameraId)
        }
    }

    fun flipCamera(): String {
        val cams = listCameras()
        val currentFacing = cams.firstOrNull { it.id == activeCameraId }?.facing
        val next = cams.firstOrNull { it.facing != currentFacing } ?: cams.first()
        switchCamera(next.id)
        return next.id
    }

    fun setVideo(newWidth: Int, newHeight: Int, newFps: Int, newBitrate: Int?) {
        width = newWidth
        height = newHeight
        fps = newFps
        if (newBitrate != null) bitrateBps = newBitrate
        handler?.post { recreateSession() }
    }

    fun setZoom(ratio: Float) {
        zoomRatio = ratio.coerceAtLeast(1.0f)
        handler?.post { applyRepeatingRequest() }
    }

    fun setTorch(enabled: Boolean) {
        torchEnabled = enabled
        handler?.post { applyRepeatingRequest() }
    }

    fun setExposure(evIndex: Int) {
        exposureIndex = evIndex
        handler?.post { applyRepeatingRequest() }
    }

    fun setFocus(manual: Boolean, distance: Float?) {
        manualFocus = manual
        if (distance != null) focusDistance = distance
        handler?.post { applyRepeatingRequest() }
    }

    fun setPaused(isPaused: Boolean) {
        paused = isPaused
        handler?.post { applyRepeatingRequest() }
    }

    fun requestKeyframe() {
        encoder?.requestSyncFrame()
    }

    fun stop() {
        captureSession?.close()
        captureSession = null
        cameraDevice?.close()
        cameraDevice = null
        encoder?.stop()
        encoder = null
        thread?.quitSafely()
        thread = null
        handler = null
    }
}
