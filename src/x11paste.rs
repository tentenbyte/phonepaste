use std::time::{Duration, Instant};

use x11rb::{
    COPY_DEPTH_FROM_PARENT, CURRENT_TIME,
    connection::Connection,
    protocol::{
        Event,
        xproto::{
            Atom, AtomEnum, ConnectionExt, CreateWindowAux, EventMask, GetPropertyReply,
            KEY_PRESS_EVENT, KEY_RELEASE_EVENT, PropMode, SelectionNotifyEvent,
            SelectionRequestEvent, Window, WindowClass,
        },
        xtest::ConnectionExt as _,
    },
    rust_connection::RustConnection,
};

// Keysyms (from X11/keysymdef.h)
const XK_SHIFT_L: u32 = 0xffe1;
const XK_CONTROL_L: u32 = 0xffe3;
const XK_INSERT: u32 = 0xff63;
const XK_V: u32 = 0x0076;
const XK_RETURN: u32 = 0xff0d;
const XK_KP_ENTER: u32 = 0xff8d;

pub fn paste(
    text: &[u8],
    keys: &str,
    restore_clipboard: bool,
    enter_after_paste: bool,
    enter_delay_ms: u64,
) -> Result<(), String> {
    let (conn, screen_num) =
        x11rb::connect(None).map_err(|e| format!("X11 connect failed: {e}\n"))?;
    let screen = &conn.setup().roots[screen_num];

    let atoms = Atoms::new(&conn)?;

    let win_new = create_hidden_window(&conn, screen.root)?;
    let win_old = create_hidden_window(&conn, screen.root)?;

    let old = if restore_clipboard {
        get_clipboard_text(&conn, win_old, &atoms)
    } else {
        None
    };

    set_clipboard_owner(&conn, win_new, atoms.clipboard)?;

    send_paste_keys(&conn, screen.root, keys)?;

    let enter_delay = Duration::from_millis(enter_delay_ms);
    serve_selection_and_maybe_restore(
        &conn,
        screen.root,
        win_new,
        win_old,
        &atoms,
        text,
        old.as_deref(),
        enter_after_paste,
        enter_delay,
    )
}

struct Atoms {
    clipboard: Atom,
    targets: Atom,
    timestamp: Atom,
    utf8_string: Atom,
    text: Atom,
    string: Atom,
    text_plain: Atom,
    text_plain_utf8: Atom,
    incr: Atom,
    // Property used for ConvertSelection replies.
    prop_phonepaste: Atom,
}

impl Atoms {
    fn new(conn: &RustConnection) -> Result<Self, String> {
        Ok(Self {
            clipboard: intern(conn, "CLIPBOARD")?,
            targets: intern(conn, "TARGETS")?,
            timestamp: intern(conn, "TIMESTAMP")?,
            utf8_string: intern(conn, "UTF8_STRING")?,
            text: intern(conn, "TEXT")?,
            string: AtomEnum::STRING.into(),
            text_plain: intern(conn, "text/plain")?,
            text_plain_utf8: intern(conn, "text/plain;charset=utf-8")?,
            incr: intern(conn, "INCR")?,
            prop_phonepaste: intern(conn, "_PHONEPASTE_SEL")?,
        })
    }

    fn supported_targets(&self) -> [Atom; 7] {
        [
            self.targets,
            self.timestamp,
            self.utf8_string,
            self.text_plain_utf8,
            self.text_plain,
            self.text,
            self.string,
        ]
    }
}

fn intern(conn: &RustConnection, name: &str) -> Result<Atom, String> {
    Ok(conn
        .intern_atom(false, name.as_bytes())
        .map_err(|e| format!("X11 intern_atom({name}): {e}\n"))?
        .reply()
        .map_err(|e| format!("X11 intern_atom({name}) reply: {e}\n"))?
        .atom)
}

fn create_hidden_window(conn: &RustConnection, root: Window) -> Result<Window, String> {
    let win = conn
        .generate_id()
        .map_err(|e| format!("X11 generate_id: {e}\n"))?;
    let aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        win,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &aux,
    )
    .map_err(|e| format!("X11 create_window: {e}\n"))?;
    Ok(win)
}

fn set_clipboard_owner(
    conn: &RustConnection,
    owner: Window,
    clipboard: Atom,
) -> Result<(), String> {
    conn.set_selection_owner(owner, clipboard, CURRENT_TIME)
        .map_err(|e| format!("X11 set_selection_owner: {e}\n"))?;
    conn.flush().map_err(|e| format!("X11 flush: {e}\n"))?;
    Ok(())
}

fn get_clipboard_text(conn: &RustConnection, win: Window, atoms: &Atoms) -> Option<Vec<u8>> {
    let targets = [
        atoms.utf8_string,
        atoms.text_plain_utf8,
        atoms.text_plain,
        atoms.string,
    ];
    for target in targets {
        if let Some(data) = convert_selection(
            conn,
            win,
            atoms.clipboard,
            target,
            atoms.prop_phonepaste,
            atoms,
        ) {
            return Some(data);
        }
    }
    None
}

fn convert_selection(
    conn: &RustConnection,
    win: Window,
    selection: Atom,
    target: Atom,
    property: Atom,
    atoms: &Atoms,
) -> Option<Vec<u8>> {
    if conn
        .convert_selection(win, selection, target, property, CURRENT_TIME)
        .is_err()
    {
        return None;
    }
    let _ = conn.flush();

    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        let event = match conn.poll_for_event() {
            Ok(ev) => ev,
            Err(_) => return None,
        };
        let Some(event) = event else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        if let Event::SelectionNotify(ev) = event {
            if ev.requestor != win || ev.selection != selection {
                continue;
            }
            if ev.property == x11rb::NONE {
                return None;
            }
            let prop = ev.property;
            let reply = match get_property_all(conn, win, prop) {
                Ok(r) => r,
                Err(_) => return None,
            };
            // If the owner uses INCR for transfer, don't try to implement it for restore.
            if reply.type_ == atoms.incr {
                return None;
            }
            if reply.format != 8 {
                return None;
            }
            let _ = conn.delete_property(win, prop);
            let _ = conn.flush();
            return Some(reply.value);
        }
    }
    None
}

fn get_property_all(
    conn: &RustConnection,
    win: Window,
    property: Atom,
) -> Result<GetPropertyReply, String> {
    // long_length is in units of 32-bit multiples. Request up to 1 MiB per round trip.
    const CHUNK_LONG_LEN: u32 = 262_144;
    let mut offset = 0;
    let mut out: Option<GetPropertyReply> = None;
    loop {
        let reply = conn
            .get_property(false, win, property, AtomEnum::ANY, offset, CHUNK_LONG_LEN)
            .map_err(|e| format!("X11 get_property: {e}\n"))?
            .reply()
            .map_err(|e| format!("X11 get_property reply: {e}\n"))?;
        match &mut out {
            None => out = Some(reply),
            Some(acc) => {
                acc.value.extend_from_slice(&reply.value);
                acc.bytes_after = reply.bytes_after;
            }
        }
        let bytes_after = out.as_ref().unwrap().bytes_after;
        if bytes_after == 0 {
            return Ok(out.unwrap());
        }
        offset = offset.saturating_add(CHUNK_LONG_LEN);
    }
}

fn send_paste_keys(conn: &RustConnection, root: Window, keys: &str) -> Result<(), String> {
    let (mods, key) = key_combo(conn, keys)?;
    for m in &mods {
        fake_key(conn, root, *m, true)?;
    }
    fake_key(conn, root, key, true)?;
    fake_key(conn, root, key, false)?;
    for m in mods.iter().rev() {
        fake_key(conn, root, *m, false)?;
    }
    conn.flush().map_err(|e| format!("X11 flush: {e}\n"))?;
    Ok(())
}

fn send_return_key(conn: &RustConnection, root: Window) -> Result<(), String> {
    let keycode = keycode_for_keysym(conn, XK_RETURN)
        .or_else(|_| keycode_for_keysym(conn, XK_KP_ENTER))?;
    fake_key(conn, root, keycode, true)?;
    fake_key(conn, root, keycode, false)?;
    conn.flush().map_err(|e| format!("X11 flush: {e}\n"))?;
    Ok(())
}

fn key_combo(conn: &RustConnection, keys: &str) -> Result<(Vec<u8>, u8), String> {
    let ctrl = keycode_for_keysym(conn, XK_CONTROL_L)?;
    let shift = keycode_for_keysym(conn, XK_SHIFT_L)?;
    let v = keycode_for_letter_v(conn)?;
    let insert = keycode_for_keysym(conn, XK_INSERT)?;

    match keys {
        "ctrl+v" => Ok((vec![ctrl], v)),
        "ctrl+shift+v" => Ok((vec![ctrl, shift], v)),
        "shift+insert" => Ok((vec![shift], insert)),
        _ => Err("unsupported keys\n".to_string()),
    }
}

fn keycode_for_letter_v(conn: &RustConnection) -> Result<u8, String> {
    // Prefer lowercase keysym, but also accept uppercase in case of unusual mappings.
    keycode_for_keysym(conn, XK_V).or_else(|_| keycode_for_keysym(conn, b'V' as u32))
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

fn serve_selection_and_maybe_restore(
    conn: &RustConnection,
    root: Window,
    win_new: Window,
    win_old: Window,
    atoms: &Atoms,
    new_text: &[u8],
    old_text: Option<&[u8]>,
    enter_after_paste: bool,
    enter_delay: Duration,
) -> Result<(), String> {
    let start = Instant::now();
    let mut served_new_data = false;
    let mut first_new_data_at: Option<Instant> = None;
    let mut restored = false;
    let mut restore_started_at: Option<Instant> = None;
    let mut sent_enter = false;
    let mut enter_due_at: Option<Instant> = None;

    // Serve new selection requests for up to ~1s. If restoring, switch owners after
    // a small delay once we have served at least one request for the new text.
    let mut deadline_new = start + Duration::from_millis(1000);

    loop {
        let now = Instant::now();

        if enter_after_paste && !sent_enter {
            if let Some(due) = enter_due_at {
                if now >= due {
                    send_return_key(conn, root)?;
                    sent_enter = true;
                }
            }
        }

        if restored {
            if restore_started_at
                .is_some_and(|t| now.duration_since(t) > Duration::from_millis(300))
            {
                break;
            }
        } else if now > deadline_new {
            break;
        }

        // Optional clipboard restore (best-effort).
        //
        // We keep the new clipboard for a minimum duration to avoid racing with the actual
        // paste request.
        if !restored
            && old_text.is_some()
            && served_new_data
            && now.duration_since(start) > Duration::from_millis(600)
        {
            set_clipboard_owner(conn, win_old, atoms.clipboard)?;
            restored = true;
            restore_started_at = Some(Instant::now());
            // Keep serving events in the loop.
        }

        let event = conn
            .poll_for_event()
            .map_err(|e| format!("X11 poll_for_event: {e}\n"))?;
        let Some(event) = event else {
            // Exit a bit quicker if we already served at least one data request.
            if served_new_data && !restored {
                if first_new_data_at
                    .is_some_and(|t| now.duration_since(t) > Duration::from_millis(250))
                {
                    if !enter_after_paste || sent_enter {
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };

        match event {
            Event::SelectionRequest(req) if req.selection == atoms.clipboard => {
                let is_data = is_text_target(atoms, req.target);
                let owner_is_new = req.owner == win_new;

                // Decide which payload to serve based on the current selection owner.
                let data = if req.owner == win_old {
                    old_text.unwrap_or(new_text)
                } else if req.owner == win_new {
                    new_text
                } else {
                    new_text
                };
                handle_selection_request(conn, req, atoms, data)?;
                if !restored && owner_is_new && is_data {
                    served_new_data = true;
                    let first = first_new_data_at.get_or_insert_with(Instant::now);
                    if enter_after_paste && enter_due_at.is_none() {
                        enter_due_at = Some(*first + enter_delay);
                        deadline_new =
                            deadline_new.max(*first + enter_delay + Duration::from_millis(200));
                    }
                }
            }
            Event::SelectionClear(ev) if ev.selection == atoms.clipboard => {
                // Lost ownership (some other app overwrote the clipboard).
                let _ = ev;
                break;
            }
            _ => {}
        }
    }

    Ok(())
}

fn handle_selection_request(
    conn: &RustConnection,
    req: SelectionRequestEvent,
    atoms: &Atoms,
    data: &[u8],
) -> Result<(), String> {
    let property = if req.property == x11rb::NONE {
        req.target
    } else {
        req.property
    };

    let mut ok = true;
    if req.target == atoms.targets {
        let targets = atoms.supported_targets();
        let bytes = atoms_to_bytes(&targets);
        conn.change_property(
            PropMode::REPLACE,
            req.requestor,
            property,
            AtomEnum::ATOM,
            32,
            targets.len() as u32,
            &bytes,
        )
        .map_err(|e| format!("X11 change_property(TARGETS): {e}\n"))?;
    } else if req.target == atoms.timestamp {
        let t: u32 = 0;
        let bytes = t.to_ne_bytes();
        conn.change_property(
            PropMode::REPLACE,
            req.requestor,
            property,
            AtomEnum::INTEGER,
            32,
            1,
            &bytes,
        )
        .map_err(|e| format!("X11 change_property(TIMESTAMP): {e}\n"))?;
    } else if is_text_target(atoms, req.target) {
        conn.change_property(
            PropMode::REPLACE,
            req.requestor,
            property,
            req.target,
            8,
            data.len() as u32,
            data,
        )
        .map_err(|e| format!("X11 change_property(text): {e}\n"))?;
    } else {
        ok = false;
    }

    let notify = SelectionNotifyEvent {
        response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: req.time,
        requestor: req.requestor,
        selection: req.selection,
        target: req.target,
        property: if ok { property } else { x11rb::NONE },
    };
    conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify)
        .map_err(|e| format!("X11 send_event(SelectionNotify): {e}\n"))?;
    conn.flush().map_err(|e| format!("X11 flush: {e}\n"))?;
    Ok(())
}

fn is_text_target(atoms: &Atoms, target: Atom) -> bool {
    target == atoms.utf8_string
        || target == atoms.text_plain_utf8
        || target == atoms.text_plain
        || target == atoms.text
        || target == atoms.string
}

fn atoms_to_bytes(atoms: &[Atom]) -> Vec<u8> {
    let mut out = Vec::with_capacity(atoms.len() * 4);
    for a in atoms {
        out.extend_from_slice(&(*a as u32).to_ne_bytes());
    }
    out
}
