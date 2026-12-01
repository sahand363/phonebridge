# PhoneBridge

[![build](https://github.com/sahand363/phonebridge/actions/workflows/build.yml/badge.svg)](https://github.com/sahand363/phonebridge/actions/workflows/build.yml) · [Releases](https://github.com/sahand363/phonebridge/releases)

Use your Android phone's internet on a Windows PC over a USB cable, **after
the phone's VPN**. If the phone runs v2rayNG, WireGuard, OpenVPN or any
other VPN app, the PC gets the same free internet. Nothing needs root.

```
PC apps ─▶ Wintun "PhoneBridge" ─▶ tun2proxy (SOCKS5 + udpgw)
        ─▶ adb forward (USB) ─▶ PhoneBridge app (SOCKS5) ─▶ phone VPN ─▶ internet
```

## Why not plain USB tethering?

Android's built-in USB tethering and hotspot are NAT'd in the kernel and
**skip the VPN**. PhoneBridge works like PdaNet: the phone app opens every
connection itself. Those are ordinary app sockets, so Android sends them
through whatever VPN is active. DNS is resolved on the phone too (virtual
DNS), so names never leak or get filtered locally.

## Use it

1. **Phone:** turn on Developer options and USB debugging. Install
   `PhoneBridge.apk`; the Windows app can also install it for you. Connect
   your VPN.
2. **PC:** unzip `PhoneBridge-windows-x64.zip` and keep all the files
   together. Run `PhoneBridge.exe`; it asks for admin rights, which the
   network adapter needs.
3. Plug in the phone, accept "Allow USB debugging?" the first time, and
   press **Connect**.

The Windows app finds the phone and installs or opens the phone app. It
forwards the port over USB, creates the adapter and routes all traffic
through it. It then shows the public IP and country the internet sees, which
tells you the VPN is in use.

**Disconnect**, closing the app or unplugging the phone removes the adapter.
Its routes go with it, and the PC's own network is never changed.

### Wi‑Fi / hotspot

In the phone app, turn on **Also share on Wi‑Fi / hotspot**. Any device on
the phone's hotspot can then use it as a SOCKS5 proxy at
`<phone IP>:18181`, and that traffic also goes through the VPN.

## What's inside

| Part | Tech |
|---|---|
| `android/` | Kotlin, no libraries. A foreground service with a SOCKS5 server (CONNECT) plus a udpgw server for UDP over TCP (games, calls, QUIC). It shows whether this app's traffic goes through a VPN. |
| `windows/` | Rust + egui (one-button UI) + [tun2proxy](https://github.com/tun2proxy/tun2proxy) (Wintun + userspace TCP/IP, virtual DNS, udpgw client). It uses the bundled `adb`. |

Ports: the phone listens on 127.0.0.1:18181 (and 0.0.0.0 when sharing on
Wi‑Fi). A SOCKS CONNECT to 127.0.0.1:7300 is the UDP gateway.

## Build

GitHub Actions (`.github/workflows/build.yml`) builds the APK on Ubuntu,
then the exe on Windows. It packages
`PhoneBridge.exe + wintun.dll + adb\ + PhoneBridge.apk` into one zip, and a
`v*` tag publishes a release.

Local builds:

- Android: open `android/` in Android Studio, or run `gradle assembleRelease`.
- Windows: `cd windows && cargo build --release`, then put `wintun.dll`
  (from wintun.net) and `adb\adb.exe, AdbWinApi.dll, AdbWinUsbApi.dll` next
  to the exe.

## Known limits (v0.1)

- IPv4 only. IPv6 isn't routed into the tunnel; virtual DNS answers A
  records, so apps use IPv4.
- ping (ICMP) doesn't work through the tunnel, by design: everything is
  sockets on the phone.
- Some phones need their OEM USB driver on Windows (Samsung, Xiaomi…) before
  `adb` sees them.
- A VPN with split tunnelling must not exclude PhoneBridge. The phone app
  warns you when its traffic isn't on a VPN.
