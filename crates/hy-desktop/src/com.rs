//! 宿主里必须 unsafe 的系统调用：WebView2 打印、导出 PDF、页面进程崩溃后重载，线程进 WinRT 套间，
//! 读系统界面语言，单实例互斥量，标题栏颜色（登记在 architecture.toml [unsafe_code]）。
#![allow(unsafe_code)]

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::Path;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PRINT_DIALOG_KIND_SYSTEM, ICoreWebView2, ICoreWebView2_7, ICoreWebView2_16,
};
use windows::core::Interface;

/// 打开系统打印对话框；打不开时 false。
pub fn show_print_ui(core: &ICoreWebView2) -> bool {
    // SAFETY: core 是 wry 持有的、活着的 WebView2；在事件循环（界面）线程上调用。
    core.cast::<ICoreWebView2_16>()
        .and_then(|v| unsafe { v.ShowPrintUI(COREWEBVIEW2_PRINT_DIALOG_KIND_SYSTEM) })
        .is_ok()
}

/// 把页面写成 PDF（A4、默认边距），写完调用 done(成功)；交不出去时 false（done 不会被调用）。
pub fn print_to_pdf(core: &ICoreWebView2, path: &Path, done: Box<dyn FnOnce(bool)>) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let handler = webview2_com::PrintToPdfCompletedHandler::create(Box::new(move |result, ok| {
        done(result.is_ok() && ok);
        Ok(())
    }));
    // SAFETY: wide 以 0 结尾，PrintToPdf 在返回前复制路径；core 同上。
    core.cast::<ICoreWebView2_7>()
        .and_then(|v| unsafe { v.PrintToPdf(windows::core::PCWSTR(wide.as_ptr()), None, &handler) })
        .is_ok()
}

/// 这个线程进 COM 多线程套间（WinRT 调用之前；已经进过时什么也不做）。
pub fn mta() {
    // SAFETY: 只初始化本线程的套间；失败（已在别的套间）时后面的 WinRT 调用自己报错。
    let _ =
        unsafe { windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED) };
}

/// Windows 界面语言（LANGID）。
pub fn ui_langid() -> u16 {
    // SAFETY: 没有参数，只读系统设置。
    unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() }
}

/// 建一个命名互斥量；已经有同名的（别的进程是主人）时 None。
pub fn own_mutex(name: &str) -> Option<OwnedHandle> {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: wide 以 0 结尾；GetLastError 紧跟在建互斥量后面读；句柄有效、归这里所有，交给 OwnedHandle 关闭。
    unsafe {
        let handle =
            windows::Win32::System::Threading::CreateMutexW(None, false, windows::core::PCWSTR(wide.as_ptr())).ok()?;
        let taken = GetLastError() == ERROR_ALREADY_EXISTS;
        let handle = OwnedHandle::from_raw_handle(handle.0);
        (!taken).then_some(handle)
    }
}

/// 允许已经开着的鸿雁把自己的窗口放到前面（用户刚启动的是这个进程，焦点归它）。
pub fn let_others_take_focus() {
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    // SAFETY: 只有一个常量参数。
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

/// 用户正在用的、属于本程序的窗口，给对话框当主人。
pub struct Owner(std::num::NonZeroIsize);

pub fn active_window() -> Option<Owner> {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut process = 0;
    // SAFETY: 句柄由系统刚给出，写到本地变量；窗口已关掉时编号是 0。
    let window = unsafe {
        let window = GetForegroundWindow();
        GetWindowThreadProcessId(window, Some(&raw mut process));
        window
    };
    std::num::NonZeroIsize::new(window.0.expose_provenance().cast_signed())
        .filter(|_| process == std::process::id())
        .map(Owner)
}

impl HasWindowHandle for Owner {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: 只在紧接着打开对话框时用；窗口这时关掉了，系统会拒绝，对话框打不开，不会有别的后果。
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(self.0))) })
    }
}

impl HasDisplayHandle for Owner {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::windows())
    }
}

/// 任务栏和系统通知按这个编号认程序（和原来的 Python 版不同，两版的窗口不混在一起）。
pub fn app_id() {
    // SAFETY: 静态的字符串。
    let _ = unsafe {
        windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(windows::core::w!("Inspur.Hongyan.MailRs"))
    };
}

/// 标题栏用页面的主题色（`#rrggbb`），文字深浅随它；Windows 10 不支持时保持原样。
pub fn tint_caption(window: isize, color: &str) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
    };
    let Some((caption, dark)) = caption_color(color) else { return };
    let text: u32 = if dark { 0x00f7_f4f2 } else { 0x0028_1810 };
    let window = HWND(std::ptr::with_exposed_provenance_mut(window.cast_unsigned()));
    for (attribute, value) in [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(dark)),
        (DWMWA_CAPTION_COLOR, caption),
        (DWMWA_BORDER_COLOR, caption),
        (DWMWA_TEXT_COLOR, text),
    ] {
        // SAFETY: 四个属性都是 4 字节的值，指针在调用期间有效；窗口已关掉时只是返回错误。
        let _ = unsafe { DwmSetWindowAttribute(window, attribute, (&raw const value).cast(), 4) };
    }
}

/// `#rrggbb` → （Windows 的 0x00bbggrr，是不是深色）。
fn caption_color(color: &str) -> Option<(u32, bool)> {
    let hex = color.trim().strip_prefix('#').filter(|h| h.len() == 6)?;
    let rgb = u32::from_str_radix(hex, 16).ok()?;
    let (r, g, b) = (rgb >> 16, rgb >> 8 & 0xff, rgb & 0xff);
    Some((r | g << 8 | b << 16, r * 30 + g * 59 + b * 11 < 14000))
}

/// 页面进程意外退出时重新载入，最多 3 次（再多说明重载没用）。
pub fn reload_after_crash(core: &ICoreWebView2) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    };
    let left = std::cell::Cell::new(3u8);
    let handler = webview2_com::ProcessFailedEventHandler::create(Box::new(move |core, args| {
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        if let (Some(core), Some(args)) = (core, args) {
            // SAFETY: 两个对象由 WebView2 在回调期间保证有效；在界面线程上。
            unsafe {
                args.ProcessFailedKind(&raw mut kind)?;
                if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED && left.get() > 0 {
                    left.set(left.get() - 1);
                    core.Reload()?;
                }
            }
        }
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: core 活着；处理函数由 WebView2 持有到它自己关闭。
    let _ = unsafe { core.add_ProcessFailed(&handler, &raw mut token) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caption_text_follows_the_brightness() {
        assert_eq!(caption_color("#102030"), Some((0x0030_2010, true)));
        assert_eq!(caption_color(" #f5f7fa "), Some((0x00fa_f7f5, false)));
        assert_eq!(caption_color("red"), None);
        assert_eq!(caption_color("#12345é"), None);
    }
}
