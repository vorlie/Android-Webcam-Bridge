package com.awb.webcam.net

import org.json.JSONArray
import org.json.JSONObject
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.EOFException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.MessageDigest
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

// Wire framing constants: must match `awb-protocol` on Linux byte-for-byte or things get goofy
object Protocol {
    const val MAGIC: Int = 0x4157
    const val VERSION: Int = 1
    const val HEADER_LEN: Int = 18
    const val MAX_PAYLOAD_LEN: Int = 8 * 1024 * 1024

    const val FLAG_KEYFRAME: Int = 0x0001
    const val FLAG_CODEC_CONFIG: Int = 0x0002

    const val DEFAULT_PORT: Int = 4747
}

enum class MsgType(val code: Int) {
    HELLO(0x01),
    AUTH(0x02),
    CAPABILITIES(0x03),
    CONTROL_REQ(0x04),
    CONTROL_RES(0x05),
    VIDEO_CONFIG(0x06),
    VIDEO_FRAME(0x07),
    HEARTBEAT(0x08);

    companion object {
        fun fromCode(code: Int): MsgType =
            entries.firstOrNull { it.code == code }
                ?: throw IllegalArgumentException("Unknown msg_type: $code")
    }
}

data class Packet(
    val msgType: MsgType,
    val flags: Int,
    val timestampUs: Long,
    val payload: ByteArray
) {
    companion object {
        fun json(msgType: MsgType, timestampUs: Long, json: JSONObject): Packet =
            Packet(msgType, 0, timestampUs, json.toString().toByteArray(Charsets.UTF_8))
    }

    fun asJson(): JSONObject = JSONObject(String(payload, Charsets.UTF_8))

    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is Packet) return false
        return msgType == other.msgType && flags == other.flags && timestampUs == other.timestampUs && payload.contentEquals(other.payload)
    }

    override fun hashCode(): Int {
        var result = msgType.hashCode()
        result = 31 * result + flags
        result = 31 * result + timestampUs.hashCode()
        result = 31 * result + payload.contentHashCode()
        return result
    }
}

fun readPacket(input: DataInputStream): Packet {
    val hdr = ByteArray(Protocol.HEADER_LEN)
    try {
        input.readFully(hdr)
    } catch (e: EOFException) {
        throw e
    }
    val buf = ByteBuffer.wrap(hdr).order(ByteOrder.BIG_ENDIAN)
    val magic = buf.short.toInt() and 0xFFFF
    require(magic == Protocol.MAGIC) { "Invalid magic: 0x${magic.toString(16)}" }
    val version = buf.get().toInt() and 0xFF
    require(version == Protocol.VERSION) { "Unsupported version: $version" }
    val msgType = MsgType.fromCode(buf.get().toInt() and 0xFF)
    val flags = buf.short.toInt() and 0xFFFF
    val timestampUs = buf.long
    val payloadLen = buf.int
    require(payloadLen in 0..Protocol.MAX_PAYLOAD_LEN) { "Invalid payloadLen: $payloadLen" }
    val payload = ByteArray(payloadLen)
    if (payloadLen > 0) {
        input.readFully(payload)
    }
    return Packet(msgType, flags, timestampUs, payload)
}

fun writePacket(output: DataOutputStream, packet: Packet) {
    require(packet.payload.size <= Protocol.MAX_PAYLOAD_LEN) { "Payload too large" }
    val buf = ByteBuffer.allocate(Protocol.HEADER_LEN).order(ByteOrder.BIG_ENDIAN)
    buf.putShort(Protocol.MAGIC.toShort())
    buf.put(Protocol.VERSION.toByte())
    buf.put(packet.msgType.code.toByte())
    buf.putShort(packet.flags.toShort())
    buf.putLong(packet.timestampUs)
    buf.putInt(packet.payload.size)
    output.write(buf.array())
    if (packet.payload.isNotEmpty()) {
        output.write(packet.payload)
    }
    output.flush()
}

fun verifyAuthTag(pin: String, nonce: String, tagHex: String): Boolean {
    val expected = computeAuthTagBytes(pin, nonce)
    val actual = hexToBytes(tagHex.trim()) ?: return false
    return MessageDigest.isEqual(expected, actual)
}

private fun computeAuthTagBytes(pin: String, nonce: String): ByteArray {
    val mac = Mac.getInstance("HmacSHA256")
    mac.init(SecretKeySpec(pin.toByteArray(Charsets.UTF_8), "HmacSHA256"))
    return mac.doFinal(nonce.toByteArray(Charsets.UTF_8))
}

private fun hexToBytes(hex: String): ByteArray? {
    if (hex.length % 2 != 0) return null
    val out = ByteArray(hex.length / 2)
    for (i in out.indices) {
        val hi = Character.digit(hex[i * 2], 16)
        val lo = Character.digit(hex[i * 2 + 1], 16)
        if (hi == -1 || lo == -1) return null
        out[i] = ((hi shl 4) or lo).toByte()
    }
    return out
}

data class CameraDescriptor(
    val id: String,
    val facing: String,
    val sensorOrientation: Int,
    val resolutions: List<Pair<Int, Int>>,
    val fpsRanges: List<Pair<Int, Int>>,
    val minZoom: Float,
    val maxZoom: Float,
    val hasFlash: Boolean,
    val exposureRange: Pair<Int, Int>,
    val supportsManualFocus: Boolean
) {
    fun toJson(): JSONObject = JSONObject().apply {
        put("id", id)
        put("facing", facing)
        put("sensor_orientation", sensorOrientation)
        put("resolutions", JSONArray().apply {
            resolutions.forEach { (w, h) ->
                put(JSONObject().put("width", w).put("height", h))
            }
        })
        put("fps_ranges", JSONArray().apply {
            fpsRanges.forEach { (lo, hi) ->
                put(JSONArray().put(lo).put(hi))
            }
        })
        put("min_zoom", minZoom.toDouble())
        put("max_zoom", maxZoom.toDouble())
        put("has_flash", hasFlash)
        put("exposure_range", JSONArray().put(exposureRange.first).put(exposureRange.second))
        put("supports_manual_focus", supportsManualFocus)
    }
}
