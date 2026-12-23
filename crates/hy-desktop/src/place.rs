//! 写信窗口放在哪里：记住上次的位置和大小，按屏幕的组合分开记（接着两个屏幕和只剩一个时各记各的）。
//! 没记过时，有第二个屏幕就放到主窗口不在的那个上。全部是物理像素。

use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// 窗口外框的左上角、内容的大小、是不是最大化。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub max: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub scale: f64,
}

/// 标题栏加任务栏大约这么高（逻辑像素）：窗口内容不超过屏幕高度减去它。
const CHROME: f64 = 90.0;
const WANTED: (f64, f64) = (900.0, 780.0);

#[allow(clippy::cast_possible_truncation)] // 屏幕坐标远小于 i32 的范围。
fn px(logical: f64, scale: f64) -> i32 {
    (logical * scale).round() as i32
}

impl Screen {
    fn holds(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    /// 大小不超过这个屏幕，标题栏够得着。贴边的窗口外框会出去几个像素，不去动它。
    fn fit(&self, p: Place) -> Place {
        let slack = px(16.0, self.scale);
        let (w, h) = (p.w.min(self.w), p.h.min(self.h - px(CHROME, self.scale)));
        let within = |at: i32, start: i32, room: i32| {
            if at >= start - slack && at <= start + room + slack { at } else { at.clamp(start, start + room.max(0)) }
        };
        Place {
            x: within(p.x, self.x, self.w - w),
            y: within(p.y, self.y, self.h - h - px(40.0, self.scale)),
            w,
            h,
            ..p
        }
    }
}

/// 窗口在哪个屏幕上：看标题栏的中间，再看两头（最大化时外框会超出屏幕，放大 300% 时超出二十几个像素）。
fn screen_of<'a>(p: &Place, screens: &'a [Screen]) -> Option<&'a Screen> {
    [p.w / 2, 60, p.w - 60].iter().find_map(|dx| screens.iter().find(|s| s.holds(p.x + dx, p.y.saturating_add(30))))
}

/// 读信窗口：放在主窗口所在的屏幕上，不超过屏幕可用区域（默认 980×820 逻辑像素）。
/// `open`：已经开着几个；一个个错开，不正好叠在一起。
pub fn reader(screen: &Screen, open: usize) -> Place {
    let step = px(28.0, screen.scale) * i32::try_from(open % 6).unwrap_or(0);
    let (w, h) =
        (px(980.0, screen.scale).min(screen.w), px(820.0, screen.scale).min(screen.h - px(CHROME, screen.scale)));
    let y = screen.y + (screen.h - h - px(CHROME, screen.scale)).max(0) / 2;
    screen.fit(Place { x: screen.x + (screen.w - w) / 2 + step, y: y + step, w, h, max: false })
}

/// 新开的写信窗口放哪里。`main`：主窗口在哪个屏幕；`others`：已经开着的写信窗口的左上角，不叠在它们正上面。
pub fn choose(saved: Option<Place>, screens: &[Screen], main: usize, others: &[(i32, i32)]) -> Option<Place> {
    let first = screens.get(main).or_else(|| screens.first())?;
    let kept = saved.and_then(|p| screen_of(&p, screens).map(|s| (*s, s.fit(p))));
    let (screen, mut place) = kept.unwrap_or_else(|| {
        let s = *screens.iter().find(|s| *s != first).unwrap_or(first);
        let (w, h) = (px(WANTED.0, s.scale).min(s.w), px(WANTED.1, s.scale).min(s.h - px(CHROME, s.scale)));
        let y = s.y + (s.h - h - px(CHROME, s.scale)).max(0) / 2;
        (s, Place { x: s.x + (s.w - w) / 2, y, w, h, max: false })
    });
    let step = px(32.0, screen.scale);
    for _ in 0..others.len() {
        if !others.iter().any(|(x, y)| (x - place.x).abs() < step / 2 && (y - place.y).abs() < step / 2) {
            break;
        }
        let next = screen.fit(Place { x: place.x + step, y: place.y + step, ..place });
        if next.x == place.x || next.y == place.y {
            place = Place { x: screen.x + step, y: screen.y + step, ..place }; // 到了边上：回到左上角重新排。
        } else {
            place = next;
        }
    }
    Some(place)
}

/// 现在的样子怎么记：最大化时大小仍记原来的，位置落在它所在的屏幕上。
pub fn note(now: Place, before: Option<Place>, screens: &[Screen]) -> Place {
    if !now.max {
        return now;
    }
    let Some(screen) = screen_of(&now, screens) else { return now };
    match before.filter(|b| screen_of(b, screens) == Some(screen)) {
        Some(b) => Place { max: true, ..b },
        None => {
            let (w, h) = before.map_or((px(WANTED.0, screen.scale), px(WANTED.1, screen.scale)), |b| (b.w, b.h));
            screen.fit(Place {
                x: screen.x + px(60.0, screen.scale),
                y: screen.y + px(40.0, screen.scale),
                w,
                h,
                max: true,
            })
        }
    }
}

/// `windows.json`：屏幕的组合 → 位置。只有坐标，没有邮件内容。
pub struct Places {
    file: PathBuf,
    all: Map<String, Value>,
}

fn setup(screens: &[Screen]) -> String {
    let mut all: Vec<String> = screens.iter().map(|s| format!("{},{},{},{}", s.x, s.y, s.w, s.h)).collect();
    all.sort();
    all.join(";")
}

impl Places {
    pub fn open(data: &Path) -> Self {
        let file = data.join("windows.json");
        let all = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { file, all }
    }

    pub fn get(&self, screens: &[Screen]) -> Option<Place> {
        let v = self.all.get(&setup(screens))?;
        let n = |k: &str| v.get(k)?.as_i64().and_then(|n| i32::try_from(n).ok()).filter(|n| n.abs() < 100_000);
        let place = Place { x: n("x")?, y: n("y")?, w: n("w")?, h: n("h")?, max: v.get("max")?.as_bool()? };
        (place.w >= 300 && place.h >= 200).then_some(place)
    }

    /// 记不下来（磁盘满、没有权限）时下次按默认放，不打扰。
    pub fn set(&mut self, screens: &[Screen], p: Place) {
        if self.get(screens) == Some(p) {
            return;
        }
        if self.all.len() >= 20 {
            self.all.clear();
        }
        self.all.insert(setup(screens), json!({"x": p.x, "y": p.y, "w": p.w, "h": p.h, "max": p.max}));
        let _ = std::fs::write(&self.file, Value::Object(self.all.clone()).to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAPTOP: Screen = Screen { x: 0, y: 0, w: 1920, h: 1080, scale: 1.5 };
    const DESK: Screen = Screen { x: 1920, y: -200, w: 2560, h: 1440, scale: 1.0 };
    const LEFT: Screen = Screen { x: -1920, y: 0, w: 1920, h: 1080, scale: 1.0 };

    fn at(x: i32, y: i32) -> Place {
        Place { x, y, w: 900, h: 700, max: false }
    }

    #[test]
    fn the_first_letter_goes_to_the_other_screen() {
        let p = choose(None, &[LAPTOP, DESK], 0, &[]).unwrap_or(at(0, 0));
        assert_eq!(screen_of(&p, &[LAPTOP, DESK]), Some(&DESK));
        let p = choose(None, &[LAPTOP, DESK], 1, &[]).unwrap_or(at(0, 0));
        assert_eq!(screen_of(&p, &[LAPTOP, DESK]), Some(&LAPTOP));
        assert!(p.w <= 1920 && p.y >= 0 && p.y + p.h + 60 <= 1080, "{p:?}");
        // 只有一个屏幕：放在它上面，放得下。
        let p = choose(None, &[LAPTOP], 0, &[]).unwrap_or(at(0, 0));
        assert_eq!(screen_of(&p, &[LAPTOP]), Some(&LAPTOP));
    }

    #[test]
    fn a_remembered_place_is_used_while_it_can_be_seen() {
        let both = [LAPTOP, DESK];
        assert_eq!(choose(Some(at(2500, 100)), &both, 0, &[]), Some(at(2500, 100)));
        assert_eq!(choose(Some(at(-1500, 50)), &[LAPTOP, LEFT], 0, &[]), Some(at(-1500, 50)));
        // 那个屏幕拔掉了：回到看得见的地方。
        let p = choose(Some(at(2500, 100)), &[LAPTOP], 0, &[]).unwrap_or(at(9999, 0));
        assert_eq!(screen_of(&p, &[LAPTOP]), Some(&LAPTOP));
        // 比屏幕还大、标题栏在屏幕上面：缩小并拉回来。
        let p = choose(Some(Place { w: 5000, h: 3000, ..at(-100, 5) }), &[LAPTOP], 0, &[]).unwrap_or(at(9999, 0));
        assert!(p.w <= 1920 && p.h < 1080 && p.x >= -24 && p.y >= 0, "{p:?}");
        assert_eq!(choose(None, &[], 0, &[]), None);
    }

    #[test]
    fn letters_do_not_cover_each_other() {
        let mut open: Vec<(i32, i32)> = Vec::new();
        for _ in 0..12 {
            let p = choose(Some(at(100, 100)), &[LAPTOP], 0, &open).unwrap_or(at(0, 0));
            assert_eq!(screen_of(&p, &[LAPTOP]), Some(&LAPTOP));
            open.push((p.x, p.y));
        }
        assert!(open[1] != open[0] && open[2] != open[1]);
    }

    #[test]
    fn a_maximized_letter_keeps_its_size_and_screen() {
        let both = [LAPTOP, DESK];
        let full = Place { x: 1912, y: -208, w: 2560, h: 1400, max: true };
        let p = note(full, Some(at(100, 100)), &both);
        assert!(p.max && p.w == 900 && screen_of(&p, &both) == Some(&DESK), "{p:?}");
        assert_eq!(note(full, Some(at(2500, 100)), &both), Place { max: true, ..at(2500, 100) });
        assert_eq!(note(at(5, 5), None, &both), at(5, 5));
    }

    #[test]
    fn reader_window_fits_a_small_screen() {
        let small = Screen { x: 0, y: 0, w: 1280, h: 640, scale: 1.0 };
        let p = reader(&small, 0);
        assert!(p.w == 980 && p.h <= 640 - 90 && p.x >= 0 && p.y >= 0 && p.y + p.h <= 640, "{p:?}");
        assert_ne!(reader(&small, 1).x, p.x);
        let hi = reader(&LAPTOP, 0);
        assert!(hi.w <= LAPTOP.w && hi.h < LAPTOP.h && hi.y >= 0, "{hi:?}");
    }

    #[test]
    fn each_set_of_screens_has_its_own_place() {
        let dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target").join(format!("places-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        let mut places = Places::open(&dir);
        places.set(&[LAPTOP, DESK], at(2500, 100));
        places.set(&[LAPTOP], at(50, 50));
        let again = Places::open(&dir);
        assert_eq!(again.get(&[DESK, LAPTOP]), Some(at(2500, 100)));
        assert_eq!(again.get(&[LAPTOP]), Some(at(50, 50)));
        assert_eq!(again.get(&[LEFT]), None);
        std::fs::write(dir.join("windows.json"), "坏了").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(Places::open(&dir).get(&[LAPTOP]), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
