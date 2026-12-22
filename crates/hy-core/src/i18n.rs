//! 语言（ADR-0006）：当前界面语言（进程里一份，设置里切换后立即生效），给人看的句子按它取。

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    #[default]
    Zh,
    En,
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::Zh, Lang::En];

    /// 线上形式："zh" / "en"。
    pub const fn code(self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Lang::ALL.into_iter().find(|l| l.code() == code)
    }

    /// Windows 界面语言（LANGID，低 10 位是主语言，4 = 中文）→ 首次启动的语言：中文系统用中文，其他用英文。
    pub fn from_langid(id: u16) -> Self {
        if id & 0x3ff == 4 { Lang::Zh } else { Lang::En }
    }
}

/// 当前语言。
pub fn current() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == 1 { Lang::En } else { Lang::Zh }
}

pub fn set(lang: Lang) {
    CURRENT.store(u8::from(lang == Lang::En), Ordering::Relaxed);
}

/// 中英两句里按当前语言取一句。
pub fn pick(zh: &'static str, en: &'static str) -> &'static str {
    match current() {
        Lang::Zh => zh,
        Lang::En => en,
    }
}

/// 同 `pick`，用于带内容的句子：`say!("共 {n} 封", "{n} messages")`，两句用同样的参数。
#[macro_export]
macro_rules! say {
    ($zh:literal, $en:literal $(, $($arg:tt)*)?) => {
        match $crate::i18n::current() {
            $crate::i18n::Lang::Zh => format!($zh $(, $($arg)*)?),
            $crate::i18n::Lang::En => format!($en $(, $($arg)*)?),
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_langids() {
        assert_eq!(Lang::parse("en"), Some(Lang::En));
        assert_eq!(Lang::parse("fr"), None);
        assert_eq!([0x0804, 0x0404, 0x0409, 0x0401].map(Lang::from_langid), [Lang::Zh, Lang::Zh, Lang::En, Lang::En]);
        assert_eq!(serde_json::to_string(&Lang::En).ok().as_deref(), Some("\"en\""));
    }
}
