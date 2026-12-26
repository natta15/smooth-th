//! English is the source language; the key is the English text itself.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Locale {
    #[default]
    En = 0,
    Pl = 1,
    Th = 2,
}

static LOCALE: AtomicU8 = AtomicU8::new(0);

pub fn set(locale: Locale) {
    LOCALE.store(locale as u8, Ordering::Relaxed);
}
pub fn get() -> Locale {
    match LOCALE.load(Ordering::Relaxed) {
        1 => Locale::Pl,
        2 => Locale::Th,
        _ => Locale::En,
    }
}
pub fn code() -> &'static str {
    match get() {
        Locale::En => "en",
        Locale::Pl => "pl",
        Locale::Th => "th",
    }
}
/// BCP-47 tag for text shaping and word breaking.
pub fn bcp47() -> &'static str {
    match get() {
        Locale::En => "",
        Locale::Pl => "pl-PL",
        Locale::Th => "th-TH",
    }
}
pub fn decimal_comma() -> bool {
    get() == Locale::Pl
}

fn load(raw: &'static str) -> HashMap<&'static str, &'static str> {
    raw.lines().filter_map(|l| l.split_once(" = ")).collect()
}
fn table_pl() -> &'static HashMap<&'static str, &'static str> {
    static T: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    T.get_or_init(|| load(include_str!("pl.txt")))
}
fn table_th() -> &'static HashMap<&'static str, &'static str> {
    static T: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    T.get_or_init(|| load(include_str!("th.txt")))
}

pub fn tr(en: &'static str) -> &'static str {
    match get() {
        Locale::En => en,
        Locale::Pl => table_pl().get(en).copied().unwrap_or(en),
        Locale::Th => table_th().get(en).copied().unwrap_or(en),
    }
}
pub fn known_in(locale: Locale, en: &str) -> bool {
    match locale {
        Locale::En => true,
        Locale::Pl => table_pl().contains_key(en),
        Locale::Th => table_th().contains_key(en),
    }
}
pub fn known(en: &str) -> bool {
    known_in(Locale::Pl, en) && known_in(Locale::Th, en)
}

/// `n` of something, with Polish plural forms: `plural(5, "app", "apps", ["aplikacja", "aplikacje", "aplikacji"])`.
pub fn plural(n: u64, one: &str, many: &str, pl: [&str; 3]) -> String {
    let word = match get() {
        Locale::Pl => match (n, n % 10, n % 100) {
            (1, ..) => pl[0],
            (_, 2..=4, t) if !(12..=14).contains(&t) => pl[1],
            _ => pl[2],
        },
        Locale::Th => table_th().get(many).copied().unwrap_or(many),
        Locale::En => {
            if n == 1 {
                one
            } else {
                many
            }
        }
    };
    format!("{n} {word}")
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const MONTHS_PL: [&str; 12] = ["stycznia", "lutego", "marca", "kwietnia", "maja", "czerwca", "lipca", "sierpnia", "września", "października", "listopada", "grudnia"];
const MONTHS_PL_NOM: [&str; 12] = ["Styczeń", "Luty", "Marzec", "Kwiecień", "Maj", "Czerwiec", "Lipiec", "Sierpień", "Wrzesień", "Październik", "Listopad", "Grudzień"];
const MONTHS_TH: [&str; 12] = ["มกราคม", "กุมภาพันธ์", "มีนาคม", "เมษายน", "พฤษภาคม", "มิถุนายน", "กรกฎาคม", "สิงหาคม", "กันยายน", "ตุลาคม", "พฤศจิกายน", "ธันวาคม"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const DAYS_PL: [&str; 7] = ["poniedziałek", "wtorek", "środa", "czwartek", "piątek", "sobota", "niedziela"];
const DAYS_TH: [&str; 7] = ["วันจันทร์", "วันอังคาร", "วันพุธ", "วันพฤหัสบดี", "วันศุกร์", "วันเสาร์", "วันอาทิตย์"];
const SHORT_PL: [&str; 7] = ["pon.", "wt.", "śr.", "czw.", "pt.", "sob.", "niedz."];
const SHORT_TH: [&str; 7] = ["จ.", "อ.", "พ.", "พฤ.", "ศ.", "ส.", "อา."];

pub fn weekday(w: usize) -> &'static str {
    match get() {
        Locale::Pl => DAYS_PL[w % 7],
        Locale::Th => DAYS_TH[w % 7],
        Locale::En => DAYS[w % 7],
    }
}
pub fn weekday_short(w: usize) -> &'static str {
    match get() {
        Locale::Pl => SHORT_PL[w % 7],
        Locale::Th => SHORT_TH[w % 7],
        Locale::En => &DAYS[w % 7][..3],
    }
}
pub fn month(m: u8) -> &'static str {
    let i = (m.max(1) as usize - 1) % 12;
    match get() {
        Locale::Pl => MONTHS_PL_NOM[i],
        Locale::Th => MONTHS_TH[i],
        Locale::En => MONTHS[i],
    }
}
/// Polish names of days are written small, but not at the beginning of a line.
pub fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}
/// `Thursday, December 24` / `czwartek, 24 grudnia` / `วันพฤหัสบดีที่ 24 ธันวาคม`.
pub fn long_date(d: crate::date::Date) -> String {
    let i = (d.m.max(1) as usize - 1) % 12;
    match get() {
        Locale::Pl => format!("{}, {} {}", weekday(d.weekday()), d.d, MONTHS_PL[i]),
        Locale::Th => format!("{}ที่ {} {}", weekday(d.weekday()), d.d, MONTHS_TH[i]),
        Locale::En => format!("{}, {} {}", weekday(d.weekday()), MONTHS[i], d.d),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plurals_and_dates() {
        let p = ["plik", "pliki", "plików"];
        let f = |n| plural(n, "file", "files", p);
        set(Locale::En);
        assert_eq!((f(1), f(2)), ("1 file".into(), "2 files".into()));
        assert_eq!(long_date(crate::date::Date::new(2026, 12, 24)), "Thursday, December 24");
        assert!(!decimal_comma());

        set(Locale::Pl);
        assert_eq!((0..7).map(|d| capital(weekday(d))).collect::<String>(), "PoniedziałekWtorekŚrodaCzwartekPiątekSobotaNiedziela");
        assert_eq!([f(1), f(3), f(5), f(12), f(22)], ["1 plik", "3 pliki", "5 plików", "12 plików", "22 pliki"].map(String::from));
        assert_eq!(long_date(crate::date::Date::new(2026, 12, 24)), "czwartek, 24 grudnia");
        assert!(decimal_comma());

        set(Locale::Th);
        assert_eq!(weekday(3), "วันพฤหัสบดี");
        assert_eq!(weekday_short(3), "พฤ.");
        assert_eq!(month(12), "ธันวาคม");
        assert_eq!(long_date(crate::date::Date::new(2026, 12, 24)), "วันพฤหัสบดีที่ 24 ธันวาคม");
        assert_eq!(plural(3, "day", "days", ["dzień", "dni", "dni"]), "3 วัน");
        assert_eq!(code(), "th");
        assert!(!decimal_comma());

        set(Locale::En);
    }
}
