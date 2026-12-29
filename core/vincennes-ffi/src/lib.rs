//! C interface to the core. Every entry point checks its pointers and stops panics here, because
//! unwinding into Swift is undefined behaviour.

use std::ffi::{c_char, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, RwLock};
use vincennes_core::Core;

pub type EventCallback = extern "C" fn(ctx: *mut c_void, json: *const u8, len: usize);

struct Sink {
    callback: EventCallback,
    ctx: *mut c_void,
}
// SAFETY: the header requires `cb` and `ctx` to be usable from any thread until vc_free returns.
unsafe impl Send for Sink {}
unsafe impl Sync for Sink {}

pub struct VcCore {
    core: Core,
    /// Emptied under the write lock by vc_free, so no callback can run after it returns.
    sink: Arc<RwLock<Option<Sink>>>,
}

#[repr(C)]
pub struct VcResponse {
    status: u16,
    mime: *mut c_char,
    csp: *mut c_char,
    body: *mut u8,
    body_len: usize,
}

const PANIC_ANSWER: &str = r#"{"ok":false,"error":{"code":"internal","message":"Something went wrong inside Vincennes."}}"#;

/// # Safety
/// `p` is NULL or a NUL-terminated string that outlives the call.
unsafe fn text<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(p) }.to_str().ok()
}

fn c_string(s: &str) -> *mut c_char {
    // JSON and MIME types hold no NUL; drop any rather than fail.
    CString::new(s.replace('\0', "")).unwrap_or_default().into_raw()
}

/// # Safety
/// See vincennes.h.
#[no_mangle]
pub unsafe extern "C" fn vc_new(config: *const c_char, cb: Option<EventCallback>, ctx: *mut c_void) -> *mut VcCore {
    let made = catch_unwind(AssertUnwindSafe(|| {
        let config = unsafe { text(config) }?;
        let sink = Arc::new(RwLock::new(cb.map(|callback| Sink { callback, ctx })));
        let for_events = sink.clone();
        let core = Core::new(config, move |json: &str| {
            let guard = for_events.read().unwrap_or_else(|e| e.into_inner());
            if let Some(sink) = guard.as_ref() {
                (sink.callback)(sink.ctx, json.as_ptr(), json.len());
            }
        })
        .map_err(|e| eprintln!("vincennes: {}", e.message))
        .ok()?;
        Some(Box::into_raw(Box::new(VcCore { core, sink })))
    }));
    made.ok().flatten().unwrap_or(std::ptr::null_mut())
}

/// # Safety
/// See vincennes.h.
#[no_mangle]
pub unsafe extern "C" fn vc_call(core: *const VcCore, request: *const c_char) -> *mut c_char {
    let answer = catch_unwind(AssertUnwindSafe(|| {
        let (Some(core), Some(request)) = (unsafe { core.as_ref() }, unsafe { text(request) }) else {
            return r#"{"ok":false,"error":{"code":"invalid","message":"Bad call."}}"#.to_owned();
        };
        core.core.call(request)
    }))
    .unwrap_or_else(|_| PANIC_ANSWER.to_owned());
    c_string(&answer)
}

/// # Safety
/// `s` came from this library and is freed once.
#[no_mangle]
pub unsafe extern "C" fn vc_string_free(s: *mut c_char) {
    if !s.is_null() {
        drop(unsafe { CString::from_raw(s) });
    }
}

/// # Safety
/// See vincennes.h. `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn vc_lab_fetch(core: *const VcCore, session: *const c_char, path: *const c_char, out: *mut VcResponse) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(core), Some(session), Some(path)) = (unsafe { core.as_ref() }, unsafe { text(session) }, unsafe { text(path) }) else {
            return false;
        };
        if out.is_null() {
            return false;
        }
        let Ok(r) = core.core.lab_fetch(session, path) else { return false };
        let body = r.body.into_boxed_slice();
        let body_len = body.len();
        unsafe {
            out.write(VcResponse {
                status: r.status,
                mime: c_string(&r.mime),
                csp: c_string(&r.csp),
                body: Box::into_raw(body) as *mut u8,
                body_len,
            });
        }
        true
    }))
    .unwrap_or(false)
}

/// # Safety
/// `r` was filled in by vc_lab_fetch. Safe to call twice.
#[no_mangle]
pub unsafe extern "C" fn vc_response_free(r: *mut VcResponse) {
    let Some(r) = (unsafe { r.as_mut() }) else { return };
    unsafe {
        vc_string_free(std::mem::replace(&mut r.mime, std::ptr::null_mut()));
        vc_string_free(std::mem::replace(&mut r.csp, std::ptr::null_mut()));
        let body = std::mem::replace(&mut r.body, std::ptr::null_mut());
        if !body.is_null() {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(body, r.body_len)));
        }
    }
    r.body_len = 0;
}

/// # Safety
/// `core` came from vc_new, is freed once, and no other call on it is running.
#[no_mangle]
pub unsafe extern "C" fn vc_free(core: *mut VcCore) {
    if core.is_null() {
        return;
    }
    let owned = unsafe { Box::from_raw(core) };
    *owned.sink.write().unwrap_or_else(|e| e.into_inner()) = None;
    let _ = catch_unwind(AssertUnwindSafe(move || drop(owned)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    extern "C" fn count(ctx: *mut c_void, _json: *const u8, _len: usize) {
        unsafe { &*(ctx as *const AtomicUsize) }.fetch_add(1, Ordering::SeqCst);
    }

    fn start(seen: &AtomicUsize) -> (*mut VcCore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let config = CString::new(serde_json::json!({"data_dir": dir.path(), "memory_secrets": true}).to_string()).unwrap();
        let core = unsafe { vc_new(config.as_ptr(), Some(count), seen as *const _ as *mut c_void) };
        assert!(!core.is_null());
        (core, dir)
    }

    fn call(core: *mut VcCore, request: &str) -> serde_json::Value {
        let request = CString::new(request).unwrap();
        let answer = unsafe { vc_call(core, request.as_ptr()) };
        let value = serde_json::from_str(unsafe { CStr::from_ptr(answer) }.to_str().unwrap()).unwrap();
        unsafe { vc_string_free(answer) };
        value
    }

    #[test]
    fn round_trip_and_free() {
        let seen = AtomicUsize::new(0);
        let (core, _dir) = start(&seen);
        assert_eq!(call(core, r#"{"cmd":"app.info","args":{}}"#)["ok"], true);
        assert_eq!(call(core, "not json")["ok"], false);
        assert_eq!(call(core, r#"{"cmd":"no.such"}"#)["ok"], false);
        unsafe { vc_free(core) };
    }

    #[test]
    fn null_pointers_are_answers_not_crashes() {
        unsafe {
            assert!(vc_new(std::ptr::null(), None, std::ptr::null_mut()).is_null());
            let answer = vc_call(std::ptr::null(), std::ptr::null());
            assert!(CStr::from_ptr(answer).to_str().unwrap().contains("\"ok\":false"));
            vc_string_free(answer);
            vc_string_free(std::ptr::null_mut());
            vc_free(std::ptr::null_mut());
            vc_response_free(std::ptr::null_mut());
            assert!(!vc_lab_fetch(std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null_mut()));
        }
    }

    #[test]
    fn lab_bytes_cross_and_free_twice() {
        let seen = AtomicUsize::new(0);
        let (core, _dir) = start(&seen);
        let made = call(core, r#"{"cmd":"artifact.create","args":{"files":{"index.html":"<p>hello"},"source":{"type":"manual"}}}"#);
        let id = made["value"]["id"].as_str().unwrap();
        let opened = call(core, &serde_json::json!({"cmd":"lab.open","args":{"artifact":id}}).to_string());
        let session = CString::new(opened["value"]["session"].as_str().unwrap()).unwrap();
        let path = CString::new("/").unwrap();
        let mut out = std::mem::MaybeUninit::<VcResponse>::zeroed();
        unsafe {
            assert!(vc_lab_fetch(core, session.as_ptr(), path.as_ptr(), out.as_mut_ptr()));
            let mut out = out.assume_init();
            let body = std::slice::from_raw_parts(out.body, out.body_len);
            assert!(std::str::from_utf8(body).unwrap().contains("<p>hello"));
            assert!(CStr::from_ptr(out.csp).to_str().unwrap().starts_with("default-src 'none'"));
            vc_response_free(&mut out);
            vc_response_free(&mut out);
            vc_free(core);
        }
    }
}
