package com.awb.webcam.net

import android.os.Build
import android.util.Log
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.net.ServerSocket
import java.net.Socket
import java.security.SecureRandom
import java.util.concurrent.atomic.AtomicLong

class StreamServer(
    private val port: Int,
    private val pinProvider: () -> String,
    private val capabilitiesProvider: () -> JSONObject,
    private val videoConfigProvider: () -> JSONObject,
    private val telemetryProvider: () -> Pair<Int?, Float?>,
    private val onControlCommand: (JSONObject) -> String?, // returns null on ok, or error message
    private val onClientChanged: (connected: Boolean, peerAddress: String?) -> Unit,
    private val onRequestKeyframe: () -> Unit
) {
    private val exceptionHandler = CoroutineExceptionHandler { _, throwable ->
        Log.w("StreamServer", "Coroutine I/O error: ${throwable.message}")
    }
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO + exceptionHandler)
    private var serverSocket: ServerSocket? = null
    private var activeClientSocket: Socket? = null
    private var activeClientJob: Job? = null

    // Drop-oldest capacity=2: if Wi-Fi hiccups, yeet stale frames instead of lagging behind IRL
    private val videoChannel = Channel<Packet>(
        capacity = 2,
        onBufferOverflow = BufferOverflow.DROP_OLDEST
    )
    private val controlChannel = Channel<Packet>(capacity = 32)
    val droppedFrames = AtomicLong(0)
    private val rng = SecureRandom()

    fun start() {
        stop()
        val ss = ServerSocket(port)
        serverSocket = ss
        scope.launch {
            Log.i("StreamServer", "Listening on port $port")
            while (isActive && !ss.isClosed) {
                val client = try {
                    ss.accept()
                } catch (_: Exception) {
                    break
                }
                client.tcpNoDelay = true
                activeClientJob?.cancel()
                try {
                    activeClientSocket?.close()
                } catch (_: Exception) {
                }
                activeClientSocket = client
                activeClientJob = launch { handleClient(client) }
            }
        }
    }

    fun sendVideoFrame(data: ByteArray, flags: Int, timestampUs: Long) {
        if (activeClientSocket == null) return
        val pkt = Packet(MsgType.VIDEO_FRAME, flags, timestampUs, data)
        val res = videoChannel.trySend(pkt)
        if (res.isFailure) {
            droppedFrames.incrementAndGet()
        }
    }

    fun sendVideoConfig(config: JSONObject) {
        if (activeClientSocket == null) return
        controlChannel.trySend(Packet.json(MsgType.VIDEO_CONFIG, 0, config))
    }

    private suspend fun handleClient(socket: Socket) {
        val peer = socket.inetAddress?.hostAddress ?: "unknown"
        val isLoopback = socket.inetAddress?.isLoopbackAddress == true
        Log.i("StreamServer", "Client connected from $peer (loopback=$isLoopback)")

        var writerJob: Job? = null
        try {
            val input = DataInputStream(BufferedInputStream(socket.getInputStream()))
            val output = DataOutputStream(BufferedOutputStream(socket.getOutputStream()))

            // Drain stale buffered video frames
            while (videoChannel.tryReceive().isSuccess) {}
            while (controlChannel.tryReceive().isSuccess) {}

            val nonceBytes = ByteArray(16)
            rng.nextBytes(nonceBytes)
            val nonceHex = nonceBytes.joinToString("") { "%02x".format(it) }

            val hello = JSONObject().apply {
                put("protocol_version", Protocol.VERSION)
                put("device_name", Build.MODEL)
                put("auth_required", !isLoopback)
                put("nonce", nonceHex)
            }
            writePacket(output, Packet.json(MsgType.HELLO, 0, hello))

            val authPkt = readPacket(input)
            if (authPkt.msgType != MsgType.AUTH) {
                Log.w("StreamServer", "Expected AUTH, got ${authPkt.msgType}")
                return
            }
            if (!isLoopback) {
                val tag = authPkt.asJson().optString("tag", "")
                if (!verifyAuthTag(pinProvider(), nonceHex, tag)) {
                    Log.w("StreamServer", "PIN auth failed from $peer")
                    return
                }
            }

            onClientChanged(true, if (isLoopback) "USB (ADB)" else peer)

            writePacket(output, Packet.json(MsgType.CAPABILITIES, 0, capabilitiesProvider()))
            writePacket(output, Packet.json(MsgType.VIDEO_CONFIG, 0, videoConfigProvider()))
            onRequestKeyframe()

            val writeLock = Any()

            writerJob = scope.launch {
                val hbJob = launch {
                    while (isActive) {
                        delay(3000)
                        val (bat, temp) = telemetryProvider()
                        val hb = JSONObject().apply {
                            if (bat != null) put("battery_pct", bat) else put("battery_pct", JSONObject.NULL)
                            if (temp != null) put("temp_c", temp.toDouble()) else put("temp_c", JSONObject.NULL)
                            put("dropped_frames", droppedFrames.get())
                        }
                        controlChannel.trySend(Packet.json(MsgType.HEARTBEAT, 0, hb))
                    }
                }
                val ctrlDrain = launch {
                    try {
                        for (pkt in controlChannel) {
                            synchronized(writeLock) {
                                writePacket(output, pkt)
                            }
                        }
                    } catch (_: Exception) {
                        // Socket closed or cancelled
                    }
                }
                try {
                    for (pkt in videoChannel) {
                        synchronized(writeLock) {
                            writePacket(output, pkt)
                        }
                    }
                } catch (_: Exception) {
                    // Socket closed or cancelled
                } finally {
                    hbJob.cancel()
                    ctrlDrain.cancel()
                }
            }

            while (scope.isActive && !socket.isClosed) {
                val pkt = readPacket(input)
                when (pkt.msgType) {
                    MsgType.CONTROL_REQ -> {
                        val req = pkt.asJson()
                        val id = req.optLong("id", 0)
                        val cmd = req.optJSONObject("command") ?: JSONObject()
                        val err = try {
                            onControlCommand(cmd)
                        } catch (e: Exception) {
                            e.message ?: "control error"
                        }
                        val res = JSONObject().apply {
                            put("id", id)
                            put("ok", err == null)
                            if (err != null) put("error", err) else put("error", JSONObject.NULL)
                        }
                        controlChannel.trySend(Packet.json(MsgType.CONTROL_RES, 0, res))
                    }
                    MsgType.HEARTBEAT -> {
                        // Keepalive ack
                    }
                    else -> {}
                }
            }
        } catch (e: Exception) {
            Log.i("StreamServer", "Client $peer disconnected: ${e.message}")
        } finally {
            writerJob?.cancel()
            try {
                socket.close()
            } catch (_: Exception) {
            }
            if (activeClientSocket === socket) {
                activeClientSocket = null
                onClientChanged(false, null)
            }
        }
    }

    fun stop() {
        activeClientJob?.cancel()
        activeClientJob = null
        try {
            activeClientSocket?.close()
        } catch (_: Exception) {
        }
        activeClientSocket = null
        try {
            serverSocket?.close()
        } catch (_: Exception) {
        }
        serverSocket = null
    }

    fun destroy() {
        stop()
        scope.cancel()
    }
}
