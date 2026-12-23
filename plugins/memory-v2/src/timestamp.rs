//! Минимальный RFC 3339 без внешних зависимостей: парсинг в unix-инстант,
//! форматирование unix-инстанта в каноническую `Z`-форму. Гостю нужны обе
//! стороны: чтение границ `since`/`until` (WIT export-filter) и постановка
//! `created_at`/`recorded_at` при записи (метаданные ставит движок, не модель).

/// Распознанный момент: секунды от эпохи UTC + наносекунды.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Instant {
    pub secs: i64,
    pub nanos: u32,
}

/// Парсит подмножество RFC 3339: `YYYY-MM-DDTHH:MM:SS[.frac][Z|±HH:MM]`.
/// Возвращает `None` на любом отклонении от формы — вызывающий код решает,
/// фолбэкить ли на лексикографическое сравнение (тот же контракт, что у
/// `timestamp_in_range` в zeroclaw-memory).
pub fn parse_rfc3339(input: &str) -> Option<Instant> {
    let bytes = input.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let year: i64 = input.get(0..4)?.parse().ok()?;
    if bytes[4] != b'-' {
        return None;
    }
    let month: u32 = input.get(5..7)?.parse().ok()?;
    if bytes[7] != b'-' {
        return None;
    }
    let day: u32 = input.get(8..10)?.parse().ok()?;
    if bytes[10] != b'T' && bytes[10] != b't' && bytes[10] != b' ' {
        return None;
    }
    let hour: u32 = input.get(11..13)?.parse().ok()?;
    if bytes[13] != b':' {
        return None;
    }
    let minute: u32 = input.get(14..16)?.parse().ok()?;
    if bytes[16] != b':' {
        return None;
    }
    let second: u32 = input.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut idx = 19;
    let mut nanos: u32 = 0;
    if bytes.get(idx) == Some(&b'.') {
        idx += 1;
        let start = idx;
        while bytes.get(idx).is_some_and(u8::is_ascii_digit) {
            idx += 1;
        }
        let frac = &input[start..idx];
        if frac.is_empty() || frac.len() > 9 {
            return None;
        }
        let mut padded = String::with_capacity(9);
        padded.push_str(frac);
        while padded.len() < 9 {
            padded.push('0');
        }
        nanos = padded.parse().ok()?;
    }
    let offset_secs: i64 = match bytes.get(idx) {
        Some(b'Z') | Some(b'z') => 0,
        Some(sign @ (b'+' | b'-')) => {
            let digits = input.get(idx + 1..idx + 6)?;
            if digits.as_bytes().get(2) != Some(&b':') {
                return None;
            }
            let oh: i64 = digits.get(0..2)?.parse().ok()?;
            let om: i64 = digits.get(3..5)?.parse().ok()?;
            let total = oh * 3600 + om * 60;
            if *sign == b'-' { -total } else { total }
        }
        _ => return None,
    };
    if input.len()
        != idx
            + if matches!(bytes.get(idx), Some(b'Z') | Some(b'z')) {
                1
            } else {
                6
            }
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
        - offset_secs;
    Some(Instant { secs, nanos })
}

/// Форматирует инстант в канонический RFC 3339 `Z`-вид с наносекундами.
pub fn format_rfc3339(instant: Instant) -> String {
    let secs = instant.secs.div_euclid(86_400);
    let within = instant.secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(secs);
    let hour = within / 3600;
    let minute = (within % 3600) / 60;
    let second = within % 60;
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{nanos:09}Z",
        nanos = instant.nanos
    )
}

/// Текущий момент по системным часам (wasi:clocks на wasm32-wasip2).
pub fn now() -> Instant {
    let duration = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Instant {
        secs: i64::try_from(duration.as_secs()).unwrap_or(i64::MAX),
        nanos: duration.subsec_nanos(),
    }
}

/// Инклюзивные границы `since`/`until` над `timestamp`. Непарсибельная
/// граница или значение — честный отказ (false), а не молчаливое включение.
pub fn in_range(timestamp: &str, since: Option<&str>, until: Option<&str>) -> bool {
    let Some(ts) = parse_rfc3339(timestamp) else {
        return false;
    };
    if let Some(since) = since {
        match parse_rfc3339(since) {
            Some(bound) if ts >= bound => {}
            _ => return false,
        }
    }
    if let Some(until) = until {
        match parse_rfc3339(until) {
            Some(bound) if ts <= bound => {}
            _ => return false,
        }
    }
    true
}

/// Алгоритм Говарда Хиннанта: civil date → дней от эпохи.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = i64::from(month) + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Обратное преобразование: дней от эпохи → civil date.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_epoch() {
        let instant = parse_rfc3339("1970-01-01T00:00:00Z").expect("epoch parses");
        assert_eq!(instant, Instant { secs: 0, nanos: 0 });
    }

    #[test]
    fn format_round_trips() {
        for secs in [0, 1_000_000, 1_735_468_800, -1] {
            let instant = Instant {
                secs,
                nanos: 123_456_789,
            };
            let text = format_rfc3339(instant);
            assert_eq!(parse_rfc3339(&text), Some(instant), "round trip {text}");
        }
    }

    #[test]
    fn offset_is_normalized_to_utc() {
        let a = parse_rfc3339("2026-12-23T12:00:00+03:00").expect("offset parses");
        let b = parse_rfc3339("2026-12-23T09:00:00Z").expect("utc parses");
        assert_eq!(a, b);
    }

    #[test]
    fn fractional_seconds() {
        let instant = parse_rfc3339("2026-12-23T09:00:00.5Z").expect("fraction parses");
        assert_eq!(instant.nanos, 500_000_000);
    }

    #[test]
    fn rejects_garbage() {
        for bad in [
            "",
            "2026-12-23",
            "2026-12-23 09:00:00",
            "not-a-date",
            "2026-13-23T09:00:00Z",
        ] {
            assert!(parse_rfc3339(bad).is_none(), "{bad} must not parse");
        }
    }

    #[test]
    fn in_range_is_inclusive_and_rejects_garbage() {
        let ts = "2026-12-23T09:00:00Z";
        assert!(in_range(ts, Some("2026-12-23T09:00:00Z"), None));
        assert!(in_range(ts, None, Some("2026-12-23T09:00:00Z")));
        assert!(!in_range(ts, Some("2026-12-23T09:00:01Z"), None));
        assert!(!in_range(ts, Some("bogus"), None));
        assert!(!in_range("bogus", None, None));
    }
}
