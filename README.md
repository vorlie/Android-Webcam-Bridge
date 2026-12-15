# Android Webcam Bridge (AWB) 📸🐧

> *"Why buy a \$100 webcam when you literally have a tiny supercomputer with 3 lenses sitting on your desk?"*

Turn your Android phone into a crisp, low-latency Linux webcam over **USB (ADB)** or **Wi-Fi (mDNS + PIN auth)**. Feeds directly into **PipeWire** (`Video/Source`) out of the box, plus an optional **`v4l2loopback`** (`/dev/videoN`) backend so Discord and legacy apps actually admit your camera exists.

![Android Webcam Bridge GUI - Idle Studio](docs/images/gui-idle.png)

---

## Why This Exists 🤷

Getting existing phone-as-webcam apps (like **Iriun Webcam**) working cleanly on Linux was a pain: closed-source blobs, awkward packaging/distro quirks, and paywalls/watermarks in similar tools. AWB was built as a clean, open-source, Linux-first replacement that just compiles, runs as a single Rust binary + lightweight Kotlin app, and plays nice with both modern **PipeWire** and **`v4l2loopback`**.

---

## What's Inside the Box ✨

- **Native Linux Desktop GUI (`awb-gui`)**: Built with GTK4 + Libadwaita so it automatically matches your distro's Dark/Light theme and system Accent Color, with tabs for **Connect**, **Camera**, and **Idle Studio**.
- **Animated Idle Studio**: Replace the default color bars with an animated GIF (or static image), solid or gradient background, and custom text overlay whenever disconnected or paused.
- **Two Ways to Connect (no shady cloud servers)**:
  - **USB (ADB)**: Plug in, run `awb daemon --usb`, and it auto-forwards port `4747`, launches the app, and skips the PIN because `127.0.0.1` is home.
  - **Wi-Fi (mDNS)**: Broadcasts `_awb._tcp.local.` on your LAN with a QR code & 6-digit PIN (HMAC-SHA256) so your roommates can't hijack your camera feed.
- **Actually Fast Video**: Hardware `MediaCodec` H.264 on Android -> drop-oldest TCP queue (no 10-second bufferbloat!) -> in-process `openh264` SIMD decoder on Linux.
- **Dual Virtual Camera Sinks**:
  - **PipeWire (`--backend pipewire`, default)**: Native `Video/Source` node (`Android Webcam Bridge`), zero kernel modules needed for Firefox, OBS, and modern apps.
  - **`v4l2loopback` (`--backend v4l2` or `both`)**: Writes YUYV to `/dev/videoN` for Electron/Discord and anything still living in 2012 (with automatic aspect-ratio scaling if Discord locks `/dev/videoN`).
- **Remote CLI + On-Phone Settings**: Switch lenses (ultrawide gang), zoom, torch, EV exposure, manual focus, resolution/FPS/bitrate, pause, and host-side rotation/mirroring from either `awb cam` or the phone's persistent Settings tab.
- **OLED Dim Mode & Foreground Service**: Black out the screen so your battery survives a 4-hour voice call.

---

## How It Compares (Pros & Cons) ⚖️

Compared to **Iriun Webcam**, **DroidCam**, and **`scrcpy --video-source=camera`**:

### Pros
- **Open source & zero BS**: No closed-source binaries, no watermarks, no paywalled 1080p.
- **PipeWire + `v4l2loopback`**: Native PipeWire `Video/Source` out of the box, plus `v4l2loopback` with automatic aspect-ratio scaling if Discord already locked `/dev/videoN` at a different size.
- **Wi-Fi without ADB**: Direct TCP + mDNS + 6-digit PIN/QR pairing (unlike `scrcpy`, which needs Wireless ADB re-paired after phone reboots).
- **Live controls without restarting**: Switch lenses, zoom, torch, EV, manual focus, resolution/FPS/bitrate from the Linux CLI or the phone's Settings tab mid-call, plus OLED dim mode.
- **Older Android friendly**: Runs on Android 8.0+ (API 26), whereas `scrcpy` camera mode requires Android 12+.

### Cons / Current Limitations
- **Requires installing an APK**: Unlike `scrcpy` (which pushes its server on the fly over ADB), you install the AWB app once.
- **Video-only for now**: No phone microphone bridge yet (Iriun, DroidCam, and `scrcpy` support audio).
- **Discord still needs `v4l2loopback`**: Electron on Linux ignores PipeWire `Video/Source` cameras by default, so you still need `v4l2loopback` for Discord specifically.

---

## Building From Source 🛠️

### 1. Linux Host (`awb` CLI + `awb-gui` GTK4/Libadwaita App)

```bash
cd linux-host
cargo build --release
# User-local install:
install -Dm755 target/release/awb ~/.local/bin/awb
install -Dm755 target/release/awb-gui ~/.local/bin/awb-gui
install -Dm644 contrib/awb-gui.desktop ~/.local/share/applications/awb-gui.desktop

# Or system-wide install:
sudo install -Dm755 target/release/awb /usr/local/bin/awb
sudo install -Dm755 target/release/awb-gui /usr/local/bin/awb-gui
sudo install -Dm644 contrib/awb-gui.desktop /usr/share/applications/awb-gui.desktop
```

Launch the desktop GUI (automatically follows your system dark/light theme and accent color):
```bash
awb-gui
```

Run the test suite to make sure nothing's on fire:
```bash
cd linux-host
cargo test
```

### 2. Android App (`app-debug.apk`)

```bash
cd android-app
./gradlew assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

---

## Quick Start 🚀

### USB Mode (lowest latency, zero PIN)
1. Enable **USB Debugging** on your phone and plug it in.
2. Fire up the daemon:
   ```bash
   awb daemon --usb
   ```
   Boom, **Android Webcam Bridge** is live in PipeWire.

### Wi-Fi Mode (no cables, couch-friendly)
1. Open **Android Webcam Bridge** on your phone and tap **Start** (check the IP and 6-digit PIN).
2. Scan the LAN (optional):
   ```bash
   awb devices
   ```
3. Connect:
   ```bash
   awb daemon --wifi 192.168.1.50:4747 --pin 123456
   ```
   Or start the daemon idle (`awb daemon`) and hot-swap connections anytime:
   ```bash
   awb connect usb
   awb connect wifi 192.168.1.50:4747 --pin 123456
   awb disconnect
   ```

### Offline Test Pattern & Animated Idle Studio
```bash
# Animated color bars (sanity-check PipeWire without a phone)
awb daemon --test-pattern

# Custom BRB / disconnected image or animated GIF
awb daemon --idle-image ~/Pictures/brb.gif --usb

# Hot-swap or reset the idle image while the daemon is running
awb idle-image ~/Pictures/brb.gif
awb idle-image --clear
```
*(Pro tip: open the **Idle Studio** tab in `awb-gui` to combine an animated GIF/image, solid or gradient background, and custom text overlay with a live preview, or drop a file at `~/.config/awb/idle.png` / `.gif` for automatic loading.)*
Check `wpctl status` or `pw-cli ls Node | grep -i webcam`: you should see animated color bars vibing.

---

## Remote Camera Controls (`awb cam`) 🎮

```bash
awb status                       # FPS, bitrate, battery %, phone temp
awb cam caps                     # Dump all lenses, resolutions, zoom/EV limits
awb cam switch 2                 # Switch lens (e.g. rear ultrawide!)
awb cam res 1920 1080 --fps 30   # Go full 1080p
awb cam zoom 2.0                 # Enhance!
awb cam torch on                 # Flashbang mode
awb cam exposure 2               # Brighten things up
awb cam focus manual --distance 0.5
awb cam rotate 90                # Fix sideways phone syndrome (0, 90, 180, 270)
awb cam mirror horizontal        # Mirror (none, horizontal, vertical, both)
awb cam pause on                 # BRB freeze frame
awb stop                         # Shut down the daemon
```

---

## Discord & `v4l2loopback` Setup (Arch Linux) 💬

Discord on Linux only looks at `/dev/video*` V4L2 devices, so PipeWire alone won't show up in Discord's dropdown. Run `awb setup-v4l2` anytime for the exact commands:

```bash
sudo pacman -S linux-zen-headers v4l2loopback-dkms
sudo modprobe v4l2loopback video_nr=10 card_label="Android Webcam Bridge" exclusive_caps=1
awb daemon --backend both --v4l2 /dev/video10 --usb
```
*(Heads up: if Discord already has `/dev/video10` open and you change resolution mid-call, `awb` automatically scales frames to fit the locked size instead of crashing!)*

---

## Optional: Systemd User Service 👻

Run it silently in the background on login:
```bash
install -Dm644 linux-host/contrib/awb.service ~/.config/systemd/user/awb.service
systemctl --user daemon-reload
systemctl --user enable --now awb.service
```
