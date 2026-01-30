# phonepaste

Send text (already composed on your Android phone, including Chinese) to your Ubuntu GNOME **X11** desktop and paste it into the **currently focused** app at the cursor.

## How it works

- Phone: open a small web page, type Chinese using your phone IME, press "Send".
- PC: receive the text, put it into the clipboard, and trigger a paste shortcut into the focused window.

## Requirements (Ubuntu GNOME X11)

- X11 session (`echo $XDG_SESSION_TYPE` should print `x11`)
- An X server with the **XTEST** extension (common on Ubuntu X11)

## Build

```bash
cargo build --release
```

## KDE Connect: send-to-cursor + auto Enter

If you use **KDE Connect** on your phone and click **Send to cursor** (which types into the currently focused input),
you can run `kdeconnect-enter` to automatically press **Enter** after the injected typing finishes.

```bash
./target/release/kdeconnect-enter --delay-ms 200
```

### Run as a user service (systemd)

1) Install the binary:

```bash
install -Dm755 ./target/release/kdeconnect-enter ~/.local/bin/kdeconnect-enter
```

2) Install the service:

```bash
install -Dm644 ./systemd/kdeconnect-enter.service ~/.config/systemd/user/kdeconnect-enter.service
systemctl --user daemon-reload
systemctl --user enable --now kdeconnect-enter.service
```

3) View logs:

```bash
journalctl --user -u kdeconnect-enter.service -f
```

Tip: If you want it faster/slower, change `--delay-ms` (e.g. `300` or `800`).

## Run (LAN / Wi-Fi)

```bash
./target/release/phonepaste --listen 0.0.0.0:8765
```

Then open the printed URL on your phone (same Wi-Fi). Focus the target app on your PC and press Send on the phone.

Tip: many terminals paste with `Ctrl+Shift+V`, so the web UI includes multiple send buttons.

### Auto Enter (optional)

If you want to **paste and then press Enter** automatically (common for chat apps / terminals):

```bash
./target/release/phonepaste --listen 0.0.0.0:8765 --enter-after-paste
```

- Web UI: toggle `自动回车（Enter）`
- API: add `enter=true` (or `enter=1`) to `/paste?...`
- Delay: `--enter-delay-ms 80` (tune if Enter is too fast/slow)

## Run (USB, no LAN exposure)

1) Start the server bound to localhost:

```bash
./target/release/phonepaste --listen 127.0.0.1:8765
```

2) Use ADB reverse:

```bash
adb reverse tcp:8765 tcp:8765
```

3) On the phone, open the printed `http://127.0.0.1:8765/?token=...` URL.

## Notes

- This tool does not implement a Chinese IME on the PC. Your phone IME produces final text; the PC only pastes it.
- Wayland sessions are not the target of this version.
