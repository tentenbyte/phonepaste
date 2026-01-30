use clap::Parser;
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};
use x11rb::{
    CURRENT_TIME,
    connection::Connection,
    protocol::{
        Event,
        xinput::{ConnectionExt as _, Device, EventMask as XIEventMask, XIEventMask as XIEventMaskBits},
        xproto::{ConnectionExt, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, Window},
        xtest::ConnectionExt as _,
    },
    rust_connection::RustConnection,
};

// Keysyms (from X11/keysymdef.h)
const XK_RETURN: u32 = 0xff0d;
const XK_KP_ENTER: u32 = 0xff8d;

#[derive(Parser, Debug)]
#[command(
    name = "kdeconnect-enter",
    about = "Auto press Enter after KDE Connect sends text-to-cursor (X11)."
)]
struct Args {
    /// Delay before pressing Enter after a burst of injected key events (ms).
    #[arg(long, default_value_t = 500)]
    delay_ms: u64,

    /// Log when the injector is detected and when Enter is pressed.
    #[arg(long, default_value_t = false)]
    verbose: bool,

    /// Don't actually press Enter; only log when it would trigger.
    #[arg(long, default_value_t = false)]
    dry_run: bool,

    /// Trigger on any keyboard device (not recommended; may fire on normal typing).
    #[arg(long, default_value_t = false)]
    any_keyboard: bool,
}

fn main() {
    let args = Args::parse();
    let delay = Duration::from_millis(args.delay_ms);

    if std::env::var("DISPLAY").is_err() {
        eprintln!("error: DISPLAY is not set; this tool requires X11.");
        std::process::exit(1);
    }
    if let Ok(session) = std::env::var("XDG_SESSION_TYPE") {
        if session != "x11" {
            eprintln!(
                "warning: XDG_SESSION_TYPE={session:?}; this tool targets X11 and may not work on Wayland."
            );
        }
    }

    let (conn, screen_num) = match x11rb::connect(None) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: X11 connect failed: {e}");
            std::process::exit(1);
        }
    };
    let root = conn.setup().roots[screen_num].root;

    match conn.xinput_xi_query_version(2, 0) {
        Ok(cookie) => {
            if cookie.reply().is_err() {
                eprintln!("error: XInput2 is not available on this X server.");
                std::process::exit(1);
            }
        }
        Err(_) => {
            eprintln!("error: XInput2 is not available on this X server.");
            std::process::exit(1);
        }
    }

    let xtest_keyboard_ids = match find_xtest_keyboard_ids(&conn) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    let effective_any_keyboard = args.any_keyboard || xtest_keyboard_ids.is_empty();
    if xtest_keyboard_ids.is_empty() && !args.any_keyboard {
        eprintln!("warning: could not find an XTEST keyboard device; falling back to any keyboard.");
    }
    if args.verbose {
        eprintln!("xtest keyboard ids: {:?}", xtest_keyboard_ids);
    }

    let mask = XIEventMask {
        deviceid: u16::from(Device::ALL),
        mask: vec![XIEventMaskBits::RAW_KEY_PRESS | XIEventMaskBits::RAW_KEY_RELEASE],
    };
    if conn.xinput_xi_select_events(root, &[mask]).is_err() {
        eprintln!("error: failed to subscribe to XInput2 raw key events.");
        std::process::exit(1);
    }
    let _ = conn.flush();

    let return_keycode = match keycode_for_keysym(&conn, XK_RETURN)
        .or_else(|_| keycode_for_keysym(&conn, XK_KP_ENTER))
    {
        Ok(k) => k,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };

    eprintln!("listening for injected key bursts…");
    eprintln!("delay: {} ms", args.delay_ms);
    eprintln!(
        "mode: {}",
        if effective_any_keyboard {
            "any-keyboard"
        } else {
            "xtest-only"
        }
    );

    let mut due_at: Option<Instant> = None;
    let mut armed = false;
    let mut ignore_until: Option<Instant> = None;

    loop {
        let now = Instant::now();

        if let Some(due) = due_at {
            if now >= due {
                // Suppress our own injected Enter from re-triggering.
                ignore_until = Some(now + Duration::from_millis(200));
                due_at = None;
                armed = false;

                if args.dry_run {
                    eprintln!("dry-run: would press Enter now");
                } else {
                    match send_key(&conn, root, return_keycode) {
                        Ok(()) => eprintln!("pressed Enter"),
                        Err(e) => eprintln!("error: {e}"),
                    }
                }
                continue;
            }
        }

        match conn.poll_for_event() {
            Ok(Some(event)) => {
                if is_ignored(ignore_until, now) {
                    continue;
                }
                if let Some((deviceid, sourceid, detail)) = raw_key_info(&event) {
                    if args.verbose {
                        eprintln!("rawkey deviceid={deviceid} sourceid={sourceid} detail={detail}");
                    }
                    let from_xtest = xtest_keyboard_ids.contains(&deviceid)
                        || xtest_keyboard_ids.contains(&sourceid);
                    if effective_any_keyboard || from_xtest {
                        due_at = Some(Instant::now() + delay);
                        if !armed {
                            eprintln!("armed (will press Enter after {} ms idle)", args.delay_ms);
                            armed = true;
                        }
                    }
                }
            }
            Ok(None) => {
                let sleep_for = match due_at {
                    Some(due) => due.saturating_duration_since(now).min(Duration::from_millis(10)),
                    None => Duration::from_millis(10),
                };
                std::thread::sleep(sleep_for);
            }
            Err(e) => {
                eprintln!("error: X11 poll_for_event failed: {e}");
                std::process::exit(1);
            }
        }
    }
}

fn is_ignored(ignore_until: Option<Instant>, now: Instant) -> bool {
    ignore_until.is_some_and(|t| now < t)
}

fn raw_key_info(event: &Event) -> Option<(u16, u16, u32)> {
    match event {
        Event::XinputRawKeyPress(ev) => Some((ev.deviceid, ev.sourceid, ev.detail)),
        Event::XinputRawKeyRelease(ev) => Some((ev.deviceid, ev.sourceid, ev.detail)),
        _ => None,
    }
}

fn find_xtest_keyboard_ids(conn: &RustConnection) -> Result<HashSet<u16>, String> {
    let reply = conn
        .xinput_xi_query_device(Device::ALL)
        .map_err(|e| format!("XInput2 XIQueryDevice failed: {e}\n"))?
        .reply()
        .map_err(|e| format!("XInput2 XIQueryDevice reply failed: {e}\n"))?;
    let mut out = HashSet::new();
    for info in reply.infos {
        let name = String::from_utf8_lossy(&info.name);
        let lower = name.to_ascii_lowercase();
        if lower.contains("xtest") && lower.contains("keyboard") {
            out.insert(info.deviceid);
        }
    }
    Ok(out)
}

fn send_key(conn: &RustConnection, root: Window, keycode: u8) -> Result<(), String> {
    fake_key(conn, root, keycode, true)?;
    fake_key(conn, root, keycode, false)?;
    conn.flush().map_err(|e| format!("X11 flush: {e}\n"))?;
    Ok(())
}

fn fake_key(conn: &RustConnection, root: Window, keycode: u8, press: bool) -> Result<(), String> {
    let ty = if press {
        KEY_PRESS_EVENT
    } else {
        KEY_RELEASE_EVENT
    };
    conn.xtest_fake_input(ty, keycode, CURRENT_TIME, root, 0, 0, 0)
        .map_err(|e| format!("X11 xtest_fake_input: {e}\n"))?;
    Ok(())
}

fn keycode_for_keysym(conn: &RustConnection, keysym: u32) -> Result<u8, String> {
    let setup = conn.setup();
    let min = setup.min_keycode;
    let max = setup.max_keycode;
    let count = max.saturating_sub(min).saturating_add(1);
    let reply = conn
        .get_keyboard_mapping(min, count)
        .map_err(|e| format!("X11 get_keyboard_mapping: {e}\n"))?
        .reply()
        .map_err(|e| format!("X11 get_keyboard_mapping reply: {e}\n"))?;
    let kpk = reply.keysyms_per_keycode as usize;
    if kpk == 0 {
        return Err("X11 keysyms_per_keycode=0\n".to_string());
    }
    for i in 0..count as usize {
        let start = i * kpk;
        let end = start + kpk;
        if reply
            .keysyms
            .get(start..end)
            .is_some_and(|row| row.iter().any(|&s| s == keysym))
        {
            return Ok(min.wrapping_add(i as u8));
        }
    }
    Err(format!("X11 keysym not found: 0x{keysym:x}\n"))
}
