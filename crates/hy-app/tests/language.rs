//! 语言设置。单独一个测试程序：当前语言是进程级的，不能和别的测试同时改。

#[path = "../../hy-mail/tests/common/mod.rs"]
mod common;

use common::{Identity, Scratch};
use hy_app::App;
use hy_core::error::{AppError, ErrorCode};
use hy_core::i18n::{Lang, current};
use serde_json::{Value, json};
use std::sync::Arc;

#[test]
fn language_follows_windows_until_chosen_and_survives_a_restart() {
    let scratch = Scratch::new("language");
    let start = |system| {
        let app = App::new(&scratch.0, Arc::new(Identity), Box::new(|_| Err(AppError::new(ErrorCode::NetworkError))))
            .unwrap_or_else(|e| panic!("{e:?}"));
        app.start_language(system);
        app
    };
    let choose = |app: &App, value: Value| {
        app.call("setLanguage", &json!({"language": value}).as_object().cloned().unwrap_or_default())
    };

    let app = start(Lang::En);
    assert_eq!(current(), Lang::En);
    assert!(choose(&app, json!("zh")).is_ok());
    assert_eq!(current(), Lang::Zh);
    assert!(choose(&app, json!("fr")).is_err());
    assert_eq!(current(), Lang::Zh);
    drop(app);

    drop(start(Lang::En));
    assert_eq!(current(), Lang::Zh);
}
