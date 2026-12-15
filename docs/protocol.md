# Android Webcam Bridge (AWB) Protocol Spec (`v1`) 📡

The secret handshake between your Android phone and your Linux box. Fast, minimal, zero-bloat, and no protobuf codegen headaches.

## 1. Transport Layer 🚚

- **TCP with `TCP_NODELAY` cranked ON** at both ends (Nagle's algorithm is banned from this server).
- **Default port on Android:** `4747`.
- **USB (ADB) mode:** Linux runs `adb -s <serial> forward tcp:<local_port> tcp:4747` and dials `127.0.0.1:<local_port>`. Since the packet came from `127.0.0.1` / `::1`, Android sets `auth_required = false` (no PIN needed).
- **Wi-Fi mode:** Android yells `_awb._tcp.local.` over mDNS/NSD on port `4747` with TXT records (`name`, `ver=1`, `auth=1`). Anyone not on loopback gets hit with `auth_required = true`.

---

## 2. Wire Framing (18-Byte Header + Payload) 📦

Every single message on the wire starts with a fixed **18-byte big-endian header**, followed immediately by `payload_len` bytes:

| Offset | Size | Type | Field | What it is |
| :--- | :--- | :--- | :--- | :--- |
| 0 | 2 | `u16` | `magic` | `0x4157` (`"AW"`, if this isn't right, somebody's lost) |
| 2 | 1 | `u8` | `version` | Protocol version (`1`) |
| 3 | 1 | `u8` | `msg_type` | What kind of packet this is |
| 4 | 2 | `u16` | `flags` | Bitfield (for `VideoFrame`: bit 0 = IDR keyframe, bit 1 = SPS/PPS codec config) |
| 6 | 8 | `u64` | `timestamp_us` | Monotonic capture timestamp (µs) |
| 14 | 4 | `u32` | `payload_len` | Payload size in bytes (capped at `8 * 1024 * 1024` = 8 MiB so nobody OOMs) |

---

## 3. Message Types (`msg_type`) 🏷️

| Value | Name | Direction | Payload |
| :--- | :--- | :--- | :--- |
| `0x01` | `Hello` | Android -> Host | JSON `HelloMsg` ("yo, who dis") |
| `0x02` | `Auth` | Host -> Android | JSON `AuthMsg` ("here's my PIN proof") |
| `0x03` | `Capabilities` | Android -> Host | JSON `CapabilitiesMsg` (all the lenses & flexes) |
| `0x04` | `ControlReq` | Host -> Android | JSON `ControlRequest` ("zoom in / turn on torch") |
| `0x05` | `ControlRes` | Android -> Host | JSON `ControlResponse` ("done" or "nope") |
| `0x06` | `VideoConfig` | Android -> Host | JSON `VideoConfigMsg` (current width/height/fps) |
| `0x07` | `VideoFrame` | Android -> Host | Raw H.264 Annex-B NALUs (the good stuff) |
| `0x08` | `Heartbeat` | Bidirectional | JSON `HeartbeatMsg` ("still alive + battery/temp") |

---

## 4. Handshake & Auth ("Papers, Please") 🔐

1. As soon as TCP connects, Android sends `Hello`:
   ```json
   {
     "protocol_version": 1,
     "device_name": "Pixel 8",
     "auth_required": true,
     "nonce": "32-hex-char-random-nonce"
   }
   ```
2. If `auth_required` is `true`, Host computes `tag = hex(HMAC-SHA256(key = pin_utf8, msg = nonce_utf8))` and replies with `Auth`:
   ```json
   {
     "tag": "..."
   }
   ```
   If `auth_required` is `false` (USB ADB loopback), Host sends `Auth { "tag": "" }`. Wrong PIN = instant kick (socket closed).
3. Once verified, Android sends `Capabilities` (cameras, resolutions, FPS ranges, zoom/EV limits, torch) followed by `VideoConfig` and an immediate IDR keyframe.

---

## 5. Control Messages (`ControlReq` / `ControlRes`) 🎛️

`ControlReq`:
```json
{
  "id": 1,
  "command": { "type": "switch_camera", "camera_id": "0" }
}
```

Supported `command` variants (`type` tag):
- `switch_camera`: `{ "camera_id": string }`
- `set_video`: `{ "width": u32, "height": u32, "fps": u32, "bitrate_bps": u32? }`
- `set_zoom`: `{ "ratio": f32 }`
- `set_torch`: `{ "enabled": bool }`
- `set_exposure`: `{ "ev_index": i32 }`
- `set_focus`: `{ "mode": "auto" | "manual", "distance": f32? }`
- `set_rotation`: `{ "degrees": 0 | 90 | 180 | 270 }`
- `set_mirror`: `{ "mode": "none" | "horizontal" | "vertical" | "both" }`
- `set_paused`: `{ "paused": bool }`
- `request_keyframe`: `{}`

`ControlRes`:
```json
{
  "id": 1,
  "ok": true,
  "error": null
}
```

---

## 6. Local Host IPC (JSON-RPC 2.0 over Unix Socket) 🔌

- **Socket path:** `$XDG_RUNTIME_DIR/awb.sock` (fallback `/tmp/awb-<uid>.sock`).
- **Framing:** Newline-delimited JSON (`\n` at the end of every line).
- **Methods:**
  - `status` -> daemon state, transport, device name, resolution, FPS, bitrate, battery %, temp °C, backend.
  - `list_devices` -> discovered USB (`adb`) and Wi-Fi (mDNS) devices.
  - `connect` -> `{ "mode": "usb" | "wifi", "target": "...", "pin": "..." }`
  - `disconnect` -> drops the phone connection (virtual camera stays alive with idle bars).
  - `capabilities` -> last `CapabilitiesMsg` from the phone.
  - `control` -> forwards a `ControlCommand` to Android (or applies host-side rotation/mirror).
  - `shutdown` -> gracefully shuts down the daemon.
