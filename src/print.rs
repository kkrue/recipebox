//! Printing a PDF the app has made: the system print dialog where there is one.
//!
//! - macOS: the standard print panel (preview, printer, copies), shown by the app
//!   itself through PDFKit. Must be called on the main thread.
//! - Windows: the default PDF program's Print command. Programs that have none
//!   (Edge, for one) get the PDF opened instead, to print from there.
//! - Elsewhere: the PDF is opened.

use std::path::Path;

/// What happened, for a message to the user.
#[allow(dead_code)] // which variants are used depends on the system
pub enum Printed {
    /// The print dialog was shown (or the job sent).
    Dialog,
    /// The PDF was opened for printing from its viewer.
    Opened,
}

pub fn print_pdf(path: &Path) -> Result<Printed, String> {
    imp::print_pdf(path)
}

#[cfg(target_os = "macos")]
mod imp {
    use super::Printed;
    use objc2::rc::Retained;
    use objc2::{AllocAnyThread, MainThreadMarker};
    use objc2_app_kit::NSPrintInfo;
    use objc2_foundation::{NSString, NSURL};
    use objc2_pdf_kit::{PDFDocument, PDFPrintScalingMode};
    use std::path::Path;

    pub fn print_pdf(path: &Path) -> Result<Printed, String> {
        let mtm = MainThreadMarker::new().ok_or("printing must start on the main thread")?;
        let path = path.to_str().ok_or("unusual file name")?;
        unsafe {
            let url = NSURL::fileURLWithPath(&NSString::from_str(path));
            let doc: Option<Retained<PDFDocument>> = PDFDocument::initWithURL(PDFDocument::alloc(), &url);
            let doc = doc.ok_or("couldn't read the PDF")?;
            let info = NSPrintInfo::sharedPrintInfo();
            let op = doc
                .printOperationForPrintInfo_scalingMode_autoRotate(Some(&info), PDFPrintScalingMode::PageScaleDownToFit, true, mtm)
                .ok_or("couldn't set up printing")?;
            op.setShowsPrintPanel(true);
            op.setShowsProgressPanel(true);
            op.runOperation();
        }
        Ok(Printed::Dialog)
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use super::Printed;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn print_pdf(path: &Path) -> Result<Printed, String> {
        let file = wide(path.as_os_str());
        let print = wide("print".as_ref());
        // ShellExecute returns a value above 32 when it worked.
        let r = unsafe {
            ShellExecuteW(std::ptr::null_mut(), print.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL)
        } as isize;
        if r > 32 {
            return Ok(Printed::Dialog);
        }
        crate::gui::open_path(path);
        Ok(Printed::Opened)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod imp {
    use super::Printed;
    use std::path::Path;

    pub fn print_pdf(path: &Path) -> Result<Printed, String> {
        crate::gui::open_path(path);
        Ok(Printed::Opened)
    }
}
