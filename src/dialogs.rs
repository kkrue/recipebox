//! Showing system dialogs (file pickers, the print panel) safely.
//!
//! On a Mac these run their own event loop until they're closed. Opened from
//! inside the window's drawing code, a window event arriving meanwhile makes
//! winit panic ("tried to handle event while another event is currently being
//! handled") and the app quits. So there, they open once the frame is done.

/// Run `f` on the main thread, outside the window's event handling.
#[cfg(target_os = "macos")]
pub fn after_frame(f: impl FnOnce() + 'static) {
    use objc2_core_foundation::{kCFRunLoopDefaultMode, CFRunLoop};
    let Some(main) = CFRunLoop::main() else { return };
    let f = std::cell::Cell::new(Some(f));
    let block = block2::RcBlock::new(move || {
        if let Some(f) = f.take() {
            f();
        }
    });
    // Safety: called from the main thread (the window's code), the mode is a
    // run loop mode, and the block owns everything it uses.
    unsafe { main.perform_block(kCFRunLoopDefaultMode.map(|m| m.as_ref()), Some(&block)) };
    main.wake_up();
}

/// Elsewhere dialogs can open right away.
#[cfg(not(target_os = "macos"))]
pub fn after_frame(f: impl FnOnce() + 'static) {
    f();
}
