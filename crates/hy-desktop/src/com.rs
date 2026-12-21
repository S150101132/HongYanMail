//! 宿主里必须 unsafe 的 COM 调用：WebView2 打印、导出 PDF，线程进 WinRT 套间，读系统界面语言（登记在 architecture.toml [unsafe_code]）。
#![allow(unsafe_code)]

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
