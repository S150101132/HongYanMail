//! 宿主处理的方法（原 shell.py 的 native_*）：对话框、剪贴板、打开链接和文件、定时收信、窗口。
//! 只回固定结果或固定错误码；路径只在用户自己选的时候才回给界面。

use crate::letters::letters;
use hy_app::App;
use hy_core::error::{AppError, AppResult, ErrorCode};
use hy_core::i18n::pick;
use hy_mail::attachments::safe_file_name;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 宿主方法（契约快照：原系统的，加上写信窗口的），其余名字交给后端。
pub const NATIVE: [&str; 41] = [
    "previewPdfPage",
    "closePreview",
    "copyImage",
    "replaceMisspelled",
    "printMessage",
    "exportPdf",
    "openReader",
    "openAttachedMail",
    "closeReaders",
    "notifyMain",
    "pickPst",
    "copyMail",
    "findText",
    "setTitleBar",
    "runtimeStatus",
    "startSync",
    "syncNow",
    "setUnread",
    "allowRemoteImages",
    "openExternal",
    "revealPath",
    "pickFolder",
    "pickFiles",
    "pickReference",
    "unlockCertificate",
    "saveAttachment",
    "saveAllAttachments",
    "copyText",
    "closeWindow",
    "quit",
    "noteImport",
    "noteExport",
    "usageExport",
    "openLetter",
    "letterJob",
    "letterIds",
    "frontLetter",
    "discardLetter",
    "closeLetters",
    "keepLetter",
    "attachmentFile",
];

/// 宿主要在窗口线程上做的事。
#[derive(Debug)]
pub enum Window {
    Unread(i64),
    /// 关窗口：读信窗口关掉，主窗口留在后台。
    Close,
    Quit,
    /// 标题栏颜色（`#rrggbb`）。
    Tint(String),
    /// 点了邮件地址：在主窗口写一封新邮件。
    MailTo(String),
    /// 在页面里查找文字（向后找时 true）。
    Find(String, bool),
    /// 在读信窗口里打开一封邮件（已开着就切过去）。
    OpenReader(String),
    CloseReaders,
    /// 打开登记好的这封信的写信窗口。
    OpenLetter(u64),
    /// 切到这封信的窗口；它的页面做这件事（事件名）。
    FrontLetter(u64),
    TellLetter(u64, &'static str),
    /// 关掉全部写信窗口（各自先存好），完了告诉主窗口。
    CloseLetters,
    /// 这封信没能存下，窗口要留着：正在进行的退出作罢。
    KeepLetter,
    /// 读信、写信窗口转给主窗口的事件（名字，JSON）。
    Notify(String, String),
    /// 打印（系统打印对话框）或导出 PDF 到这个路径：要打印的独立文档。
    Print(String, Option<PathBuf>),
    Sync,
    SyncNow,
}

/// 读信、写信窗口可以转给主窗口的事件（撤销发送、发送结果、草稿存好了、丢弃后的撤销都显示在主窗口）。
const POPOUT_EVENTS: [&str; 7] =
    ["mailChanged", "authRequired", "letterSent", "letterSaved", "letterKept", "letterDiscarded", "openSettings"];

/// 写信窗口的编号（网址里带着，是文字）。
fn token(params: &Map<String, Value>) -> AppResult<u64> {
    str_arg(params, "token").parse().map_err(|_| ErrorCode::InvalidRequest.into())
}

static LAST_SAVE_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
/// 最近通过系统对话框选中的证书路径，只允许在紧接着的解锁调用里使用。
static PICKED_CERT: Mutex<Option<PathBuf>> = Mutex::new(None);

fn writable(dir: &Path) -> bool {
    std::fs::create_dir_all(dir).is_ok() && {
        let probe = dir.join(".write-test");
        let ok = std::fs::write(&probe, b"").is_ok();
        let _ = std::fs::remove_file(&probe);
        ok
    }
}

/// 保存对话框从哪里开始：上次用的文件夹，否则“下载”，否则数据目录里的“下载”。
fn save_dir(app: &App) -> PathBuf {
    let last = LAST_SAVE_DIR.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    let downloads = std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Downloads"));
    last.into_iter().chain(downloads).find(|d| writable(d)).unwrap_or_else(|| app.data_dir.join("下载"))
}

/// 选文件的对话框：归用户正在用的那个窗口所有，出现在它那个屏幕上，选完之前那个窗口不能关。
fn dialog() -> rfd::FileDialog {
    crate::com::active_window().map_or_else(rfd::FileDialog::new, |w| rfd::FileDialog::new().set_parent(&w))
}

/// 用默认浏览器打开网页；别的协议一律不开。
pub fn open_url(url: &str) {
    let lower = url.to_lowercase();
    if (lower.starts_with("https://") || lower.starts_with("http://")) && url.len() < 4000 && !url.contains(['"', '\n'])
    {
        let _ = std::process::Command::new(explorer()).arg(url).spawn();
    }
}

/// `mailto:` 链接里的地址（保持原来的百分号编码，页面解）；不是 mailto 时 None。
pub fn mail_address(url: &str) -> Option<String> {
    let rest = url.get(..7).filter(|s| s.eq_ignore_ascii_case("mailto:")).map(|_| &url[7..])?;
    Some(rest.split(['?', '#']).next().unwrap_or_default().chars().take(500).collect())
}

pub fn saved(target: &Path) {
    *LAST_SAVE_DIR.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = target.parent().map(Path::to_path_buf);
}

/// 文件读写失败：没有权限是 WRITE_DENIED，其余是内部错误（和原系统相同）。
fn io_error(e: std::io::Error) -> AppError {
    AppError::new(if e.kind() == std::io::ErrorKind::PermissionDenied {
        ErrorCode::WriteDenied
    } else {
        ErrorCode::Internal
    })
}

fn explorer() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("explorer.exe")
}

/// 用默认程序打开：交给正在运行的资源管理器，而不是作为本程序的子进程。
pub fn shell_open(path: &Path) -> AppResult<()> {
    std::process::Command::new(explorer()).arg(path).spawn().map(|_| ()).map_err(io_error)
}

fn reveal(path: &str) -> bool {
    let text: String = path.trim().chars().take(500).collect();
    let Ok(path) = std::fs::canonicalize(&text) else { return false };
    let mut cmd = std::process::Command::new(explorer());
    if path.is_dir() {
        cmd.arg(&path);
    } else {
        cmd.arg(format!("/select,{}", path.display()));
    }
    cmd.spawn().is_ok()
}

fn media_type(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or_default().to_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "htm" | "html" => "text/html",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "zip" => "application/zip",
        "eml" => "message/rfc822",
        "csv" => "text/csv",
        _ => "application/octet-stream",
    }
}

fn str_arg<'a>(params: &'a Map<String, Value>, key: &str) -> &'a str {
    params.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn bool_arg(params: &Map<String, Value>, key: &str) -> bool {
    params.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// 问存到哪里，写成 UTF-8 文字；取消时 false。
fn save_text(app: &App, title: &str, name: &str, text: &str, failed: ErrorCode) -> AppResult<Value> {
    let picked = dialog()
        .set_title(title)
        .set_directory(save_dir(app))
        .set_file_name(name)
        .add_filter("Markdown", &["md"])
        .save_file();
    let Some(target) = picked else { return Ok(json!(false)) };
    std::fs::write(&target, text).map_err(|_| AppError::new(failed))?;
    saved(&target);
    Ok(json!(true))
}

/// 上次复制的邮件放在哪里（剪贴板里只有文件名，粘贴前文件得在）：先清掉上次的；系统临时文件夹写不进时放数据目录。
fn copy_dir(app: &App) -> PathBuf {
    let temp = std::env::temp_dir().join("Hongyan-copy");
    let folder = if writable(&temp) { temp } else { app.data_dir.join("复制的邮件") };
    let _ = std::fs::remove_dir_all(&folder);
    folder
}

/// Ctrl+C 复制邮件：每封存成 .eml 放到剪贴板（文件列表，资源管理器、聊天和邮件程序都能粘贴）。加密邮件复制加密的原文。
fn copy_mail(app: &App, mids: Option<&Value>) -> AppResult<usize> {
    let list = mids.and_then(Value::as_array).cloned().unwrap_or_default();
    let mids: Vec<&str> = list.iter().filter_map(Value::as_str).collect();
    if mids.is_empty() || mids.len() > 200 || mids.len() != list.len() {
        return Err(ErrorCode::InvalidMailAction.into());
    }
    let folder = copy_dir(app);
    let failed = || AppError::new(ErrorCode::CopyFailed);
    std::fs::create_dir_all(&folder).map_err(|_| failed())?;
    let (mut paths, mut used) = (Vec::new(), Vec::<String>::new());
    for mid in mids {
        let (mut name, data) = app.export_eml(mid)?;
        let stem = name.trim_end_matches(".eml").to_owned();
        let mut n = 1;
        while used.contains(&name.to_lowercase()) {
            n += 1;
            name = format!("{stem} ({n}).eml");
        }
        used.push(name.to_lowercase());
        let target = folder.join(&name);
        std::fs::write(&target, data).map_err(|_| failed())?;
        paths.push(target.display().to_string());
    }
    let _open = clipboard_win::Clipboard::new_attempts(10).map_err(|_| failed())?;
    clipboard_win::raw::set_file_list_with(&paths, clipboard_win::options::DoClear).map_err(|_| failed())?;
    Ok(paths.len())
}

/// 一个宿主方法。`window` 把窗口上的事交回事件循环线程。
pub fn call(app: &App, method: &str, params: &Map<String, Value>, window: &dyn Fn(Window)) -> AppResult<Value> {
    use base64::Engine;
    if !NATIVE.contains(&method) {
        return Err(ErrorCode::OperationNotAllowed.into());
    }
    app.track_native(method, params);
    let value = match method {
        // 原系统自己画右键菜单，宿主发 spelling / imageMenu 事件，页面再回调这两个。WebView2 用自己的右键菜单
        // （带拼写建议和「复制图片」），不发那两个事件，页面也就不会调到它们。
        "copyImage" | "replaceMisspelled" => json!(true),
        #[cfg(windows)]
        "previewPdfPage" => {
            let (mid, part) = (str_arg(params, "mid"), str_arg(params, "part"));
            let number = |key: &str, default: i64| params.get(key).and_then(Value::as_i64).unwrap_or(default);
            let data = || {
                let a = app.account()?.mail.attachment(mid, part)?;
                if hy_mail::attachments::preview_kind(&a.name, &a.data) != Some(hy_mail::attachments::PreviewKind::Pdf)
                    || a.data.len() > hy_mail::attachments::PREVIEW_PDF_LIMIT
                {
                    return Err(AppError::new(ErrorCode::PreviewUnavailable));
                }
                Ok(a.data)
            };
            let p = crate::pdf::page(mid, part, data, number("page", 0), number("width", 900))?;
            json!({"page": p.page, "pages": p.pages, "width": p.width, "height": p.height, "ratio": p.ratio,
                   "data": format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&p.png))})
        }
        #[cfg(windows)]
        "closePreview" => {
            crate::pdf::close();
            json!(true)
        }
        "setTitleBar" => {
            window(Window::Tint(str_arg(params, "color").chars().take(20).collect()));
            json!(true)
        }
        "allowRemoteImages" => json!(true), // 远程图片拦截由页面自己的 CSP 管。
        "runtimeStatus" => json!({"sandboxed": true, "dataDir": app.data_dir.display().to_string()}),
        "startSync" => {
            window(Window::Sync);
            json!(true)
        }
        "syncNow" => {
            window(Window::SyncNow);
            json!(true)
        }
        "setUnread" => {
            window(Window::Unread(params.get("count").and_then(Value::as_i64).unwrap_or(0)));
            json!(true)
        }
        "openExternal" => {
            if let Some(address) = mail_address(str_arg(params, "url")) {
                window(Window::MailTo(address));
            } else {
                open_url(str_arg(params, "url"));
            }
            json!(true)
        }
        "revealPath" => json!(reveal(str_arg(params, "path"))),
        "pickFolder" => {
            let title: String = str_arg(params, "title").chars().take(60).collect();
            let title = if title.is_empty() { pick("选择文件夹", "Choose folder").to_owned() } else { title };
            let picked = dialog().set_title(title).pick_folder();
            json!(picked.map(|p| p.display().to_string()).unwrap_or_default())
        }
        "pickReference" => {
            let picked = dialog()
                .set_title(pick("选择参考资料", "Choose reference"))
                .add_filter(pick("文本", "Text"), &["md", "markdown", "txt"])
                .pick_file();
            json!(picked.map(|p| p.display().to_string()).unwrap_or_default())
        }
        "pickFiles" => {
            let dialog = if bool_arg(params, "images") {
                dialog()
                    .set_title(pick("插入图片", "Insert image"))
                    .add_filter(pick("图片", "Images"), &["png", "jpg", "jpeg", "gif", "bmp", "webp"])
            } else {
                dialog().set_title(pick("添加附件", "Add attachments"))
            };
            let mut out = Vec::new();
            for path in dialog.pick_files().unwrap_or_default() {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(u64::MAX);
                if size > 10 * 1024 * 1024 {
                    // 超过 10 MB 的文件不读入内存，只带名字和大小给页面逐个提示，其余正常添加。
                    out.push(json!({"name": name, "type": media_type(&name), "size": size, "data": ""}));
                    continue;
                }
                let data = std::fs::read(&path).map_err(io_error)?;
                out.push(json!({"name": name, "type": media_type(&name), "size": data.len(),
                    "data": base64::engine::general_purpose::STANDARD.encode(&data)}));
            }
            json!(out)
        }
        "unlockCertificate" => {
            let given = str_arg(params, "path");
            if !given.is_empty() {
                let picked = PICKED_CERT.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                let Some(path) = picked.filter(|p| p.display().to_string() == given) else {
                    return Err(ErrorCode::InvalidRequest.into());
                };
                let status = app.unlock_certificate(
                    &path.display().to_string(),
                    str_arg(params, "password"),
                    bool_arg(params, "remember"),
                )?;
                *PICKED_CERT.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                status
            } else {
                let start = app
                    .call("certificateStatus", &Map::new())
                    .ok()
                    .and_then(|s| {
                        ["certificates", "unavailable"].iter().find_map(|k| {
                            s.get(*k)?.as_array()?.iter().find_map(|i| {
                                let parent = Path::new(i.get("path")?.as_str()?).parent()?.to_path_buf();
                                parent.is_dir().then_some(parent)
                            })
                        })
                    })
                    .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from));
                let mut dialog = dialog()
                    .set_title(pick("选择个人证书", "Choose personal certificate"))
                    .add_filter(pick("证书", "Certificates"), &["pfx", "p12"]);
                if let Some(dir) = start {
                    dialog = dialog.set_directory(dir);
                }
                let picked = dialog.pick_file();
                let shown = picked.as_ref().map_or(Value::Null, |path| {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    json!({"path": path.display().to_string(), "name": name})
                });
                *PICKED_CERT.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = picked;
                shown
            }
        }
        "noteImport" => {
            let Some(path) = dialog()
                .set_title(pick("导入资料", "Import note"))
                .add_filter(pick("文本", "Text"), &["md", "markdown", "txt"])
                .pick_file()
            else {
                return Ok(Value::Null);
            };
            let bad = || AppError::new(ErrorCode::NoteImport);
            if std::fs::metadata(&path).map_err(|_| bad())?.len() > 64 * 1024 {
                return Err(bad());
            }
            let bytes = std::fs::read(&path).map_err(|_| bad())?;
            let bytes = bytes.strip_prefix(b"\xef\xbb\xbf".as_slice()).unwrap_or(&bytes);
            app.note_import(std::str::from_utf8(bytes).map_err(|_| bad())?)?
        }
        "noteExport" => {
            let (name, text) = app.note_export(str_arg(params, "id"))?;
            save_text(app, pick("导出资料", "Export note"), &name, &text, ErrorCode::NoteExport)?
        }
        "usageExport" => {
            let (name, text) = app.usage_export();
            save_text(
                app,
                pick("导出功能使用周报", "Export feature usage report"),
                &name,
                &text,
                ErrorCode::WriteDenied,
            )?
        }
        "saveAttachment" => {
            let account = app.account()?;
            let attachment = account.mail.attachment(str_arg(params, "mid"), str_arg(params, "part"))?;
            let picked = dialog()
                .set_title(pick("保存附件", "Save attachment"))
                .set_directory(save_dir(app))
                .set_file_name(safe_file_name(&attachment.name))
                .save_file();
            match picked {
                None => json!(false),
                Some(target) => {
                    std::fs::write(&target, &attachment.data).map_err(io_error)?;
                    saved(&target);
                    json!(true)
                }
            }
        }
        "saveAllAttachments" => {
            let account = app.account()?;
            let doc = account.mail.document(str_arg(params, "mid"))?;
            let Some(folder) = dialog()
                .set_title(pick("保存全部附件到", "Save all attachments to"))
                .set_directory(save_dir(app))
                .pick_folder()
            else {
                return Ok(json!(0));
            };
            let mut count = 0;
            for info in &doc.doc.attachments {
                let Some(data) = doc.doc.attachment_payloads.get(&info.part_id) else { continue };
                let name = safe_file_name(&info.name);
                let (stem, suffix) = match name.rfind('.') {
                    Some(i) if i > 0 => (name[..i].to_owned(), name[i..].to_owned()),
                    _ => (name.clone(), String::new()),
                };
                let mut target = folder.join(&name);
                let mut n = 1;
                while target.exists() {
                    target = folder.join(format!("{stem} ({n}){suffix}"));
                    n += 1;
                }
                std::fs::write(&target, data).map_err(io_error)?;
                saved(&target);
                count += 1;
            }
            json!(count)
        }
        "printMessage" => {
            let html = app.account()?.mail.print_html(str_arg(params, "mid"), bool_arg(params, "remote"))?;
            window(Window::Print(html, None));
            json!(true)
        }
        "exportPdf" => {
            let mid = str_arg(params, "mid");
            let html = app.account()?.mail.print_html(mid, bool_arg(params, "remote"))?;
            let picked = dialog()
                .set_title(pick("导出为 PDF", "Export as PDF"))
                .set_directory(save_dir(app))
                .set_file_name(format!("{}.pdf", app.file_stem(mid)?))
                .add_filter(pick("PDF 文件", "PDF files"), &["pdf"])
                .save_file();
            match picked {
                None => json!(false),
                Some(target) => {
                    window(Window::Print(html, Some(target)));
                    json!(true)
                }
            }
        }
        "openReader" => {
            let mid = str_arg(params, "mid");
            if mid.is_empty() || mid.chars().count() > 300 {
                return Err(ErrorCode::InvalidMailAction.into());
            }
            window(Window::OpenReader(mid.to_owned()));
            json!(true)
        }
        "openAttachedMail" => {
            let mid = app.account()?.mail.open_attached_mail(str_arg(params, "mid"), str_arg(params, "part"))?;
            window(Window::OpenReader(mid));
            json!(true)
        }
        "openLetter" => {
            let job = params.get("job").filter(|j| j["draft"].is_object()).ok_or(ErrorCode::InvalidRequest)?;
            let (token, new) = letters().open(job);
            window(if new { Window::OpenLetter(token) } else { Window::FrontLetter(token) });
            json!(new)
        }
        "letterJob" => letters().take(token(params)?).ok_or(ErrorCode::InvalidRequest)?,
        "letterIds" => {
            letters().set_ids(token(params)?, str_arg(params, "local"), str_arg(params, "server"));
            json!(true)
        }
        "frontLetter" | "discardLetter" => {
            let found = letters().find(str_arg(params, "id"));
            if let Some(t) = found {
                window(if method == "frontLetter" {
                    Window::FrontLetter(t)
                } else {
                    Window::TellLetter(t, "letterDiscard")
                });
            }
            json!(found.is_some())
        }
        "closeLetters" => {
            window(Window::CloseLetters);
            json!(true)
        }
        "keepLetter" => {
            window(Window::KeepLetter);
            json!(true)
        }
        // 从邮件里拖到写信窗口的附件。
        "attachmentFile" => {
            let a = app.account()?.mail.attachment(str_arg(params, "mid"), str_arg(params, "part"))?;
            if a.data.len() > 10 * 1024 * 1024 {
                return Err(ErrorCode::AttachmentTooLarge.into());
            }
            json!({"name": a.name, "type": media_type(&a.name), "size": a.data.len(),
                "data": base64::engine::general_purpose::STANDARD.encode(&a.data)})
        }
        "closeReaders" => {
            window(Window::CloseReaders);
            json!(true)
        }
        "notifyMain" => {
            let name = str_arg(params, "name");
            if !POPOUT_EVENTS.contains(&name) {
                return Err(ErrorCode::OperationNotAllowed.into());
            }
            let value = params.get("value").cloned().unwrap_or(Value::Null);
            window(Window::Notify(name.to_owned(), value.to_string()));
            json!(true)
        }
        "pickPst" => {
            let picked = dialog()
                .set_title(pick("选择 Outlook 数据文件", "Choose Outlook data file"))
                .add_filter(pick("Outlook 数据文件", "Outlook data files"), &["pst"])
                .pick_file();
            json!(picked.map(|p| p.display().to_string()).unwrap_or_default())
        }
        "copyMail" => json!(copy_mail(app, params.get("mids"))?),
        "findText" => {
            let text: String = str_arg(params, "text").chars().take(200).collect();
            window(Window::Find(text, bool_arg(params, "backward")));
            json!(true)
        }
        "copyText" => {
            let Some(text) = params.get("text").and_then(Value::as_str) else {
                return Err(ErrorCode::InvalidRequest.into());
            };
            arboard::Clipboard::new()
                .and_then(|mut c| c.set_text(text.to_owned()))
                .map_err(|_| AppError::new(ErrorCode::Internal))?;
            json!(true)
        }
        "quit" => {
            window(Window::Quit);
            json!(true)
        }
        "closeWindow" => {
            window(Window::Close);
            json!(true)
        }
        _ => return Err(ErrorCode::OperationNotAllowed.into()),
    };
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::NATIVE;

    /// 宿主方法与契约快照一一对应，全部接入。
    #[test]
    fn native_names_follow_the_contract() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../hy-app/tests/fixtures/native_methods.txt");
        let text = std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{e}"));
        let contract: Vec<&str> =
            text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
        let (mut want, mut have) = (contract, NATIVE.to_vec());
        want.sort_unstable();
        have.sort_unstable();
        assert_eq!(want, have);
    }
}
