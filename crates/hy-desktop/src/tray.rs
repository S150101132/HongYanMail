//! 托盘图标、它的右键菜单和气泡提醒（Shell_NotifyIcon，登记在 architecture.toml [unsafe_code]）。
//! 一个不显示的窗口收图标的消息，用的是界面线程（tao 的消息循环会派发给它）；资源管理器重启后自动重新加上。
#![allow(unsafe_code)]

use std::cell::RefCell;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_LARGE_ICON, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NIM_SETVERSION, NIN_BALLOONUSERCLICK, NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, GetCursorPos, HICON,
    IDI_APPLICATION, LoadIconW, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassW, RegisterWindowMessageW,
    SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WINDOW_EX_STYLE, WM_APP,
    WM_CONTEXTMENU, WM_NULL, WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, w};

const MESSAGE: u32 = WM_APP + 1;
const ID: u32 = 1;
/// 键盘选中图标（NIN_SELECT | NINF_KEY）。
const KEY_SELECT: u32 = NIN_SELECT + 1;

/// 用户在图标上做了什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Open,
    Compose,
    Sync,
    Quit,
    /// 点了气泡提醒。
    Notice,
}

struct State {
    on: Box<dyn Fn(Act)>,
    menu: Vec<(Act, &'static str)>,
    tip: String,
    restarted: u32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// 图标活着就在托盘里，丢掉时拿走。
pub struct Tray {
    window: HWND,
    added: bool,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 放进定长缓冲，放不下时截断（不切开一个字），以 0 结尾。
fn fill(buffer: &mut [u16], text: &str) {
    let mut at = 0;
    for c in text.chars() {
        if at + c.len_utf16() >= buffer.len() {
            break;
        }
        at += c.encode_utf16(&mut buffer[at..]).len();
    }
    buffer[at..].fill(0);
}

fn data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: u32::try_from(size_of::<NOTIFYICONDATAW>()).unwrap_or(0),
        hWnd: window,
        uID: ID,
        ..Default::default()
    }
}

fn icon() -> HICON {
    // SAFETY: 取本程序的模块句柄和 1 号图标资源（build.rs 编进去的）；共享图标不用释放。
    unsafe {
        let module = GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).ok();
        LoadIconW(module, PCWSTR(std::ptr::without_provenance(1)))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default()
    }
}

fn add(window: HWND, tip: &str) -> bool {
    let mut d = data(window);
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    d.uCallbackMessage = MESSAGE;
    d.hIcon = icon();
    fill(&mut d.szTip, tip);
    // SAFETY: d 填好了大小、窗口和编号，调用期间活着；NIM_SETVERSION 只读 uVersion。
    unsafe {
        let added = Shell_NotifyIconW(NIM_ADD, &raw const d).as_bool();
        d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &raw const d);
        added
    }
}

impl Tray {
    /// `menu`：右键菜单，从上到下；`Quit` 前面加一条分隔线。
    pub fn new(tip: &str, menu: Vec<(Act, &'static str)>, on: Box<dyn Fn(Act)>) -> Option<Self> {
        // SAFETY: 类名是静态的，过程函数在程序活着期间有效；重复注册只是失败，不影响建窗口。
        let window = unsafe {
            let module = HINSTANCE(GetModuleHandleW(None).ok()?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: module,
                lpszClassName: w!("HongyanTray"),
                ..Default::default()
            };
            RegisterClassW(&raw const class);
            let style = WINDOW_EX_STYLE::default();
            CreateWindowExW(
                style,
                class.lpszClassName,
                w!(""),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(module),
                None,
            )
            .ok()?
        };
        // SAFETY: 静态的消息名。
        let restarted = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        STATE.set(Some(State { on, menu, tip: tip.to_owned(), restarted }));
        Some(Self { window, added: add(window, tip) })
    }

    /// Windows 收下了图标。
    pub fn added(&self) -> bool {
        self.added
    }

    /// 换语言后立刻更新右键菜单。
    #[allow(clippy::unused_self)]
    pub fn set_menu(&self, menu: Vec<(Act, &'static str)>) {
        STATE.with_borrow_mut(|s| {
            if let Some(s) = s {
                s.menu = menu;
            }
        });
    }

    pub fn tip(&self, text: &str) {
        STATE.with_borrow_mut(|s| {
            if let Some(s) = s {
                text.clone_into(&mut s.tip);
            }
        });
        let mut d = data(self.window);
        d.uFlags = NIF_TIP | NIF_SHOWTIP;
        fill(&mut d.szTip, text);
        self.modify(&d);
    }

    /// 气泡提醒（Windows 10 起显示为系统通知）。
    pub fn balloon(&self, title: &str, text: &str) {
        let mut d = data(self.window);
        d.uFlags = NIF_INFO;
        d.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
        fill(&mut d.szInfoTitle, title);
        // 空的正文会把提醒收回去。
        fill(&mut d.szInfo, if text.trim().is_empty() { " " } else { text });
        self.modify(&d);
    }

    fn modify(&self, d: &NOTIFYICONDATAW) {
        // SAFETY: d 填好了大小、窗口和编号，调用期间活着。
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, std::ptr::from_ref(d)) };
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let d = data(self.window);
        // SAFETY: 图标和窗口都是 new 建的，在同一个线程上拿走。
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &raw const d);
            let _ = DestroyWindow(self.window);
        }
        STATE.set(None);
    }
}

fn act(what: Act) {
    // 回调只往事件循环发消息，不会再进到这里。
    STATE.with_borrow(|s| {
        if let Some(s) = s {
            (s.on)(what);
        }
    });
}

/// 弹出菜单，等用户选（菜单自己转消息循环，所以这时不能借着 STATE）。
fn menu(window: HWND) {
    let entries = STATE.with_borrow(|s| s.as_ref().map(|s| s.menu.clone()).unwrap_or_default());
    // SAFETY: 菜单在这里建、在这里毁；文字在 AppendMenuW 里复制。先把窗口放到前面，点别处时菜单才会收起。
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (n, (what, text)) in entries.iter().enumerate() {
            if *what == Act::Quit {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            }
            let _ = AppendMenuW(menu, MF_STRING, n + 1, PCWSTR(wide(text).as_ptr()));
        }
        let mut at = POINT::default();
        let _ = GetCursorPos(&raw mut at);
        let _ = SetForegroundWindow(window);
        let chosen =
            TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, None, window, None);
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        chosen.0
    };
    if let Some((what, _)) = usize::try_from(chosen).ok().and_then(|n| n.checked_sub(1)).and_then(|n| entries.get(n)) {
        act(*what);
    }
}

/// 图标消息里的事件（lparam 低 16 位）对应的动作。
fn event(code: u32) -> Option<Act> {
    match code {
        NIN_SELECT | KEY_SELECT => Some(Act::Open),
        NIN_BALLOONUSERCLICK => Some(Act::Notice),
        _ => None,
    }
}

extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == MESSAGE {
        let code = u32::try_from(l.0 & 0xffff).unwrap_or(0);
        if code == WM_CONTEXTMENU {
            menu(window);
        } else if let Some(what) = event(code) {
            act(what);
        }
        return LRESULT(0);
    }
    // 窗口还没建完、正在借用时（建窗口的消息）跳过。
    let tip = STATE.with(|s| {
        s.try_borrow()
            .ok()
            .and_then(|s| s.as_ref().filter(|s| s.restarted == message && message != 0).map(|s| s.tip.clone()))
    });
    if let Some(tip) = tip {
        add(window, &tip);
        return LRESULT(0);
    }
    // SAFETY: 系统给的参数原样交回默认处理。
    unsafe { DefWindowProcW(window, message, w, l) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_cut_between_characters() {
        let mut buffer = [7u16; 6];
        fill(&mut buffer, "中文😀字多");
        assert_eq!(String::from_utf16_lossy(&buffer), "中文😀字\0");
        fill(&mut buffer, "新邮件来😀");
        assert_eq!(String::from_utf16_lossy(&buffer), "新邮件来\0\0");
    }

    #[test]
    fn clicks_map_to_actions() {
        assert_eq!(event(NIN_SELECT), Some(Act::Open));
        assert_eq!(event(NIN_BALLOONUSERCLICK), Some(Act::Notice));
        assert_eq!(event(0x0200), None);
    }
}
