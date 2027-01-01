//! Standalone minimal WebAssembly DSP block worker for Purivox Web multi-threading.
//!
//! Exports raw C-ABI functions (`pw_alloc`, `pw_dealloc`, `pw_cancel_block`, `pw_last_error_ptr`,
//! `pw_last_error_len`) so browser Web Workers can run `purivox_dsp::reference_removal::dsp::cancel_block_wire`
//! in parallel across CPU cores using standard `Worker` + `Transferable` `ArrayBuffer`s without
//! requiring `SharedArrayBuffer` or COOP/COEP headers.

use std::cell::RefCell;

use purivox_dsp::reference_removal::dsp::cancel_block_wire;

thread_local! {
    static LAST_RESULT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Allocates `len` bytes in linear memory for JS to copy a request payload into.
#[unsafe(no_mangle)]
pub extern "C" fn pw_alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::null_mut();
    }
    let mut buf = Vec::<u8>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

/// Frees a buffer previously allocated by [`pw_alloc`].
///
/// # Safety
/// `ptr` and `len` must match an allocation returned by `pw_alloc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pw_dealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    unsafe {
        drop(Vec::from_raw_parts(ptr, 0, len));
    }
}

/// Runs `cancel_block_wire` on `[req_ptr..req_ptr + req_len)`.
/// Returns `0` on success (result accessible via `pw_result_ptr` / `pw_result_len`),
/// or non-zero on error (message accessible via `pw_error_ptr` / `pw_error_len`).
///
/// # Safety
/// `req_ptr` must point to `req_len` readable bytes in linear memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pw_cancel_block(req_ptr: *const u8, req_len: usize) -> i32 {
    if req_ptr.is_null() || req_len == 0 {
        LAST_ERROR.with(|e| {
            *e.borrow_mut() = "empty block request".to_owned();
        });
        return 1;
    }
    let req = unsafe { std::slice::from_raw_parts(req_ptr, req_len) };
    match cancel_block_wire(req) {
        Ok(bytes) => {
            LAST_RESULT.with(|r| *r.borrow_mut() = bytes);
            LAST_ERROR.with(|e| e.borrow_mut().clear());
            0
        }
        Err(err) => {
            LAST_RESULT.with(|r| r.borrow_mut().clear());
            LAST_ERROR.with(|e| *e.borrow_mut() = err.to_string());
            2
        }
    }
}

/// Returns the pointer to the last successful `pw_cancel_block` output buffer.
#[unsafe(no_mangle)]
pub extern "C" fn pw_result_ptr() -> *const u8 {
    LAST_RESULT.with(|r| r.borrow().as_ptr())
}

/// Returns the byte length of the last successful `pw_cancel_block` output buffer.
#[unsafe(no_mangle)]
pub extern "C" fn pw_result_len() -> usize {
    LAST_RESULT.with(|r| r.borrow().len())
}

/// Returns the pointer to the last UTF-8 error message from `pw_cancel_block`.
#[unsafe(no_mangle)]
pub extern "C" fn pw_error_ptr() -> *const u8 {
    LAST_ERROR.with(|e| e.borrow().as_ptr())
}

/// Returns the byte length of the last UTF-8 error message from `pw_cancel_block`.
#[unsafe(no_mangle)]
pub extern "C" fn pw_error_len() -> usize {
    LAST_ERROR.with(|e| e.borrow().len())
}
