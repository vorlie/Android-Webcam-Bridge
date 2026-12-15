package com.awb.webcam.camera

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.util.Log
import android.view.Surface
import com.awb.webcam.net.Protocol
import java.util.concurrent.atomic.AtomicBoolean

// Hardware MediaCodec H.264 encoder with low-latency flags cranked up so Discord feels snappy
class H264Encoder(
    val width: Int,
    val height: Int,
    val fps: Int,
    val bitrateBps: Int,
    private val onEncodedFrame: (data: ByteArray, flags: Int, timestampUs: Long) -> Unit
) {
    private var codec: MediaCodec? = null
    var inputSurface: Surface? = null
        private set

    private val running = AtomicBoolean(false)
    private var drainThread: Thread? = null
    @Volatile
    private var cachedConfig: ByteArray? = null

    fun start(): Surface {
        val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height).apply {
            setInteger(
                MediaFormat.KEY_COLOR_FORMAT,
                MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface
            )
            setInteger(MediaFormat.KEY_BIT_RATE, bitrateBps)
            setInteger(MediaFormat.KEY_FRAME_RATE, fps)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
            setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                setInteger(MediaFormat.KEY_LATENCY, 1)
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            }
        }

        val mc = tryConfigureWithProfile(format)
        val surface = mc.createInputSurface()
        mc.start()
        codec = mc
        inputSurface = surface
        running.set(true)

        drainThread = Thread({ drainLoop(mc) }, "awb-h264-drain").apply { start() }
        return surface
    }

    private fun tryConfigureWithProfile(baseFormat: MediaFormat): MediaCodec {
        try {
            val mc = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
            val withProfile = MediaFormat(baseFormat).apply {
                setInteger(
                    MediaFormat.KEY_PROFILE,
                    MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline
                )
            }
            mc.configure(withProfile, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            return mc
        } catch (e: Exception) {
            Log.w("H264Encoder", "Baseline profile configure failed, falling back to default", e)
            val mc = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
            mc.configure(baseFormat, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            return mc
        }
    }

    fun requestSyncFrame() {
        val mc = codec ?: return
        try {
            val params = Bundle().apply {
                putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
            }
            mc.setParameters(params)
        } catch (e: Exception) {
            Log.w("H264Encoder", "requestSyncFrame failed", e)
        }
    }

    fun stop() {
        running.set(false)
        try {
            codec?.signalEndOfInputStream()
        } catch (_: Exception) {
        }
        drainThread?.join(1000)
        drainThread = null
        try {
            codec?.stop()
        } catch (_: Exception) {
        }
        try {
            codec?.release()
        } catch (_: Exception) {
        }
        codec = null
        inputSurface?.release()
        inputSurface = null
        cachedConfig = null
    }

    private fun drainLoop(mc: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        while (running.get()) {
            val outIdx = try {
                mc.dequeueOutputBuffer(info, 10_000)
            } catch (_: IllegalStateException) {
                break
            }
            if (outIdx < 0) continue

            try {
                val buf = mc.getOutputBuffer(outIdx) ?: continue
                if (info.size > 0) {
                    buf.position(info.offset)
                    buf.limit(info.offset + info.size)
                    val raw = ByteArray(info.size)
                    buf.get(raw)

                    val isConfig = (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
                    val isKey = (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0

                    if (isConfig) {
                        cachedConfig = raw
                        onEncodedFrame(raw, Protocol.FLAG_CODEC_CONFIG, info.presentationTimeUs)
                    } else if (isKey) {
                        val cfg = cachedConfig
                        val combined = if (cfg != null) {
                            ByteArray(cfg.size + raw.size).also {
                                System.arraycopy(cfg, 0, it, 0, cfg.size)
                                System.arraycopy(raw, 0, it, cfg.size, raw.size)
                            }
                        } else {
                            raw
                        }
                        val flags = Protocol.FLAG_KEYFRAME or if (cfg != null) Protocol.FLAG_CODEC_CONFIG else 0
                        onEncodedFrame(combined, flags, info.presentationTimeUs)
                    } else {
                        onEncodedFrame(raw, 0, info.presentationTimeUs)
                    }
                }
            } finally {
                try {
                    mc.releaseOutputBuffer(outIdx, false)
                } catch (_: Exception) {
                }
            }
        }
    }
}
