// SPDX-License-Identifier: AGPL-3.0-or-later
//! The iOS shell's Rust side.
//!
//! Structurally the same as Android and the web: the core opens, searches,
//! edits and *paints into a recording*, and the platform replays it — here onto
//! a `CGContext`. Three shells, one [`paint_page`](crate::canvas::paint_page).
//!
//! Swift calls C directly, so this is a plain `extern "C"` surface rather than
//! anything like JNI. That means ownership has to be stated explicitly: every
//! function returning a string hands over a buffer the caller must return via
//! [`irondoc_string_free`], and `Reader.swift` wraps each one so a caller cannot
//! forget. (This is the pattern Android must *not* use — Kotlin's `external
//! fun` needs JNI mangling — which is worth remembering when reading the two
//! modules side by side.)
//!
//! Every entry point is `catch_unwind`-guarded: unwinding across an FFI
//! boundary is undefined behaviour, and a malformed document is exactly the
//! input that could provoke a panic.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

use crate::canvas::{RecordingPainter, Transform};
use crate::session::Session;

/// The open document. One per process, behind a mutex — UIKit calls in from the
/// main thread and background queues alike.
static SESSION: Mutex<crate::mobile::MobileHost> = Mutex::new(crate::mobile::MobileHost::new());

/// Hand a string to the caller, who must free it with [`irondoc_string_free`].
fn into_c(value: String) -> *mut c_char {
    CString::new(value)
        .unwrap_or_else(|_| CString::new(r#"{"error":"result contained a NUL byte"}"#).unwrap())
        .into_raw()
}

fn failure(message: &str) -> *mut c_char {
    into_c(serde_json::json!({ "error": message }).to_string())
}

/// Choose this device's replica; the directory is excluded from backup by
/// the app, so a restore onto another device never brings the id with it.
///
/// # Safety
///
/// `directory` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn irondoc_configure_replica(directory: *const c_char) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if directory.is_null() {
            return failure("replica directory must not be null");
        }
        let Ok(directory) = (unsafe { CStr::from_ptr(directory) }).to_str() else {
            return failure("replica directory must be UTF-8");
        };
        into_c(crate::mobile::configure_replica(std::path::Path::new(directory)).to_string())
    }))
    .unwrap_or(std::ptr::null_mut())
}

/// Configure app-private recovery storage; not an agent action.
///
/// # Safety
/// `directory` must be null or a valid NUL-terminated UTF-8 path.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn irondoc_configure_recovery(directory: *const c_char) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if directory.is_null() {
            return failure("recovery directory is required");
        }
        let Ok(directory) = (unsafe { CStr::from_ptr(directory) }).to_str() else {
            return failure("recovery directory must be UTF-8");
        };
        let Ok(mut guard) = SESSION.lock() else {
            return failure("the document lock is poisoned");
        };
        into_c(
            guard
                .configure_recovery(std::path::PathBuf::from(directory))
                .to_string(),
        )
    }))
    .unwrap_or_else(|_| failure("panicked while configuring recovery"))
}

/// Open a document from bytes.
///
/// Bytes, not a path: iOS hands back security-scoped URLs from the document
/// picker, which only Swift can resolve.
///
/// # Safety
/// `data` must point to at least `len` readable bytes, or be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn irondoc_open(data: *const u8, len: usize) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if data.is_null() {
            return failure("no data supplied");
        }
        let bytes = unsafe { std::slice::from_raw_parts(data, len) }.to_vec();

        let Ok(mut guard) = SESSION.lock() else {
            return failure("the document lock is poisoned");
        };
        into_c(guard.open(bytes).to_string())
    }))
    .unwrap_or_else(|_| failure("panicked while opening the document"))
}

/// Run an action — the same names the other shells and any agent use.
///
/// # Safety
/// Both arguments must be null or valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn irondoc_execute(
    action: *const c_char,
    params: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if action.is_null() {
            return failure("action must not be null");
        }
        let Ok(action) = (unsafe { CStr::from_ptr(action) }).to_str() else {
            return failure("action must be UTF-8");
        };
        let params: serde_json::Value = if params.is_null() {
            serde_json::json!({})
        } else {
            let Ok(text) = (unsafe { CStr::from_ptr(params) }).to_str() else {
                return failure("parameters must be UTF-8 JSON");
            };
            let Ok(value) = serde_json::from_str(text) else {
                return failure("parameters must be valid JSON");
            };
            value
        };

        let Ok(mut guard) = SESSION.lock() else {
            return failure("the document lock is poisoned");
        };
        into_c(guard.execute(action, &params).to_string())
    }))
    .unwrap_or_else(|_| failure("panicked while executing the action"))
}

/// Paint the current page into a recording for the host to replay.
#[unsafe(no_mangle)]
pub extern "C" fn irondoc_render_page(width: f32, height: f32, zoom: f32) -> *mut c_char {
    catch_unwind(|| {
        let Ok(guard) = SESSION.lock() else {
            return failure("the document lock is poisoned");
        };
        let Some(session) = guard.as_ref() else {
            return into_c("[]".to_string());
        };
        let Ok(list) = session.display_list() else {
            // Not an error: some formats carry no geometry, and the host should
            // say so rather than present a blank page.
            return into_c(r#"[{"op":"no_geometry"}]"#.to_string());
        };

        let area = dewey::core::Rect::new(0.0, 0.0, width, height);
        let mut painter = RecordingPainter::new();
        // The page's own pictures, decoded and sampled to what this surface can
        // show. Passing none, as this did, is not a blank slot: the painter
        // draws a grey frame where a texture is missing, so every photograph in
        // every document came out as an empty box on both mobile shells while
        // the browser -- the one host that passed them -- was fine.
        let scale = session.fonts().raster_scale();
        let budget = (width as f64 * height as f64 * scale * scale).max(1.0) as usize;
        let textures = session.textures(budget);
        crate::canvas::paint_page(
            &mut painter,
            &list,
            Transform::fit(&list, area, zoom),
            &textures,
            session.fonts(),
        );
        into_c(painter.to_json())
    })
    .unwrap_or_else(|_| failure("panicked while rendering"))
}

/// Prepare a frozen ADF delivery without acknowledging persistence.
///
/// Two-call protocol: pass a null `out` to learn the length, allocate, call
/// again. The fill call copies the same pending bytes even if content changed
/// between calls. Hosts should use the token-bearing save action and acknowledge
/// only after completing the external write.
///
/// # Safety
/// `out` must be null, or point to at least `capacity` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn irondoc_save(out: *mut u8, capacity: usize) -> usize {
    catch_unwind(AssertUnwindSafe(|| {
        let Ok(mut guard) = SESSION.lock() else {
            return 0;
        };
        let bytes = crate::mobile::legacy_save(&mut guard.session, out.is_null());

        if !out.is_null() && capacity >= bytes.len() {
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
        }
        bytes.len()
    }))
    .unwrap_or(0)
}

/// Whether there are unsaved edits, for a dismissal prompt.
#[unsafe(no_mangle)]
pub extern "C" fn irondoc_is_dirty() -> bool {
    SESSION
        .lock()
        .map(|guard| guard.as_ref().is_some_and(Session::is_dirty))
        .unwrap_or(false)
}

/// What this build can do, for an agent driving the app.
#[unsafe(no_mangle)]
pub extern "C" fn irondoc_capabilities() -> *mut c_char {
    catch_unwind(|| into_c(crate::mobile::MobileHost::capabilities().to_string()))
        .unwrap_or_else(|_| failure("panicked while describing capabilities"))
}

/// Free a string returned by any function above.
///
/// # Safety
/// `pointer` must have come from this module and must not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn irondoc_string_free(pointer: *mut c_char) {
    if !pointer.is_null() {
        drop(unsafe { CString::from_raw(pointer) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn returned(pointer: *mut c_char) -> serde_json::Value {
        let text = unsafe { CStr::from_ptr(pointer) }
            .to_str()
            .unwrap()
            .to_owned();
        unsafe { irondoc_string_free(pointer) };
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn c_abi_size_and_fill_preserve_frozen_bytes_and_dirty_open_guard() {
        SESSION.lock().unwrap().session = Some(Session::open(b"# Original".to_vec()).unwrap());
        let action = CString::new("insert_block").unwrap();
        let params = CString::new(r#"{"markdown":"Pending edit"}"#).unwrap();
        assert!(
            returned(unsafe { irondoc_execute(action.as_ptr(), params.as_ptr()) })
                .get("error")
                .is_none()
        );
        let size = unsafe { irondoc_save(std::ptr::null_mut(), 0) };
        assert!(size > 0);
        assert!(irondoc_is_dirty());
        let expected = SESSION
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .pending_save_bytes()
            .unwrap()
            .to_vec();
        let later = CString::new(r#"{"markdown":"Later edit"}"#).unwrap();
        returned(unsafe { irondoc_execute(action.as_ptr(), later.as_ptr()) });
        let undo = CString::new("undo").unwrap();
        let malformed = CString::new("{").unwrap();
        assert!(
            returned(unsafe { irondoc_execute(undo.as_ptr(), malformed.as_ptr()) })
                .get("error")
                .is_some()
        );
        let mut small = vec![42; size - 1];
        assert_eq!(
            unsafe { irondoc_save(small.as_mut_ptr(), small.len()) },
            size
        );
        assert!(small.iter().all(|b| *b == 42));
        let mut bytes = vec![0; size];
        assert_eq!(unsafe { irondoc_save(bytes.as_mut_ptr(), size) }, size);
        assert_eq!(bytes, expected);
        let replacement = b"# Replacement";
        assert_eq!(
            returned(unsafe { irondoc_open(replacement.as_ptr(), replacement.len()) })["ok"],
            false
        );
        assert!(irondoc_is_dirty());
        SESSION.lock().unwrap().session = None;
    }
}
