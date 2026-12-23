//! Слой суждений с пакетной ратификацией — runtime-сторона (epic 9-4, Д0).
//!
//! Здесь живут то, что не может жить в `zeroclaw-memory` (обратная
//! зависимость): разбор текстовой подписи оператора и перехват ingress,
//! генератор «дорогих эпизодов» и молчаливого канала коррекций
//! (file-events), сборщик пакетов и доставка оператору штатным
//! announce-путём (DELIVERY_FN), рабочий компонент daemon (календарный +
//! событийный триггер), журнал фактов file_write.
//!
//! Всё за `[memory.ratification].enabled` (дефолт выкл): при выключенном
//! флаге перехват возвращает None (обычный turn), worker не стартует,
//! журнал file-events не регистрируется — поведение байт-в-байт прежнее.
//! Self-ратификация агентом невозможна по построению: подпись принимается
//! только от principal, агент не совпадает с этим origin.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::Result;
use zeroclaw_api::memory_traits::RatificationProposal;
use zeroclaw_config::schema::Config;
use zeroclaw_memory::proposals::{self, ItemDecision, Packet, mirror_hash};

use crate::i18n::{get_required_cli_string, get_required_cli_string_with_args};

/// Тик worker'а: событийный канал (коррекция → немедленная сборка)
/// опрашивается на каждом тике; календарный — раз в сутки.
const WORKER_TICK: Duration = Duration::from_secs(30);
/// Состояние календарного триггера (паттерн hygiene state-file).
const WORKER_STATE_FILE: &str = "ratification_worker_state.json";
/// Эпизод дороже этого размера (символов) — кандидат в генератор
/// expensive_episode. Константа намеренно не конфиг: порог эвристический.
const EXPENSIVE_EPISODE_MIN_CHARS: usize = 2000;
/// Сколько последних file_events детектор молчаливого канала просматривает.
const FILE_EVENT_SCAN_LIMIT: usize = 200;
/// Разница mtime файла и журнальной метки, ниже которой правка считается
/// агентской (записанный факт и фактическая запись могут расходиться
/// на доли секунды).
const OPERATOR_EDIT_SKEW: Duration = Duration::from_secs(2);

// ── Текстовая подпись оператора (OQ-4: работает во всех каналах) ─────

/// Разобранная подпись: глагольная («утверждаю [N]»), меню («1: да, 2:
/// нет») или голая («да» — только реплай-гейт). ru/en, регистр и
/// пунктуация игнорируются (виза 01.12: «все варианты подтверждений»).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// Решение для глагольной формы (меню со смешанными решениями берёт
    /// `per_item`; для однородного меню равно общему решению).
    pub accept: bool,
    /// Позиции пакета (1-based); None = все.
    pub items: Option<Vec<u32>>,
    pub reason: Option<String>,
    /// Меню-форма: позиция → принять/отклонить. Some — решения по пунктам.
    pub per_item: Option<Vec<(u32, bool)>>,
}

/// Глаголы принятия (ru/en), lowercase. Голые «да»/«yes» НЕ входят —
/// они распознаются только как реплай на сообщение бота
/// (parse_bare_confirmation), иначе разговорное «да» в канале principal
/// поглощалось бы подписантом (виза 01.12).
const ACCEPT_VERBS: &[&str] = &[
    "утверждаю",
    "подтверждаю",
    "approve",
    "accepted",
    "accept",
    "confirm",
    "confirmed",
];
/// Глаголы отклонения (ru/en), lowercase. Голые «нет»/«no» — по той же
/// причине только через реплай-гейт.
const REJECT_VERBS: &[&str] = &[
    "отклоняю",
    "отклоняется",
    "reject",
    "rejected",
    "decline",
    "declined",
    "refuse",
];
/// Слова «все позиции» (ru/en), lowercase.
const ALL_ITEMS_WORDS: &[&str] = &["оба", "обе", "все", "всё", "all", "both"];
/// Решения меню-формы «N: да/нет» (ru/en), lowercase.
const MENU_ACCEPT_WORDS: &[&str] = &[
    "да",
    "yes",
    "утверждаю",
    "подтверждаю",
    "approve",
    "accept",
    "confirm",
];
const MENU_REJECT_WORDS: &[&str] = &["нет", "no", "отклоняю", "reject", "decline", "refuse"];
/// Числительные словами (1-10, ru/en, порядковые и количественные) → позиция.
const NUMBER_WORDS: &[(&str, u32)] = &[
    ("первый", 1),
    ("первое", 1),
    ("первая", 1),
    ("один", 1),
    ("first", 1),
    ("1st", 1),
    ("второй", 2),
    ("второе", 2),
    ("вторая", 2),
    ("два", 2),
    ("second", 2),
    ("2nd", 2),
    ("третий", 3),
    ("третье", 3),
    ("третья", 3),
    ("три", 3),
    ("third", 3),
    ("3rd", 3),
    ("четвертый", 4),
    ("четвёртый", 4),
    ("четвертое", 4),
    ("четвёртое", 4),
    ("четыре", 4),
    ("fourth", 4),
    ("4th", 4),
    ("пятый", 5),
    ("пятое", 5),
    ("пять", 5),
    ("fifth", 5),
    ("5th", 5),
    ("шестой", 6),
    ("шестое", 6),
    ("шесть", 6),
    ("sixth", 6),
    ("6th", 6),
    ("седьмой", 7),
    ("седьмое", 7),
    ("семь", 7),
    ("seventh", 7),
    ("7th", 7),
    ("восьмой", 8),
    ("восьмое", 8),
    ("восемь", 8),
    ("eighth", 8),
    ("8th", 8),
    ("девятый", 9),
    ("девятое", 9),
    ("девять", 9),
    ("ninth", 9),
    ("9th", 9),
    ("десятый", 10),
    ("десятое", 10),
    ("десять", 10),
    ("tenth", 10),
    ("10th", 10),
];

/// Союзы-разделители между позициями («первое и третье», «1 and 3»).
const JOINER_WORDS: &[&str] = &["и", "and", "&", "+"];

/// Голые подтверждения — только для реплай-гейта.
const BARE_CONFIRM_WORDS: &[(&str, bool)] =
    &[("да", true), ("yes", true), ("нет", false), ("no", false)];

fn trim_token(token: &str) -> String {
    token
        .trim_matches(|c: char| {
            matches!(
                c,
                ',' | '.' | ';' | ':' | '!' | '?' | '«' | '»' | '"' | '\'' | '(' | ')'
            )
        })
        .to_lowercase()
}

/// Разобрать текстовую подпись оператора. Возвращает None, если сообщение
/// не является подписью (обычный текст идёт в обычный turn). Голые
/// «да»/«нет»/«yes»/«no» сюда не входят — только через
/// `parse_bare_confirmation` при реплай-гейте.
#[must_use]
pub fn parse_signature(text: &str) -> Option<Signature> {
    parse_menu_signature(text)
        .or_else(|| parse_compact_signature(text))
        .or_else(|| parse_verb_signature(text))
}

/// Компактная форма на манер меню BMad (виза 01.12): «A1», «R1», «a1 r2»,
/// «a 1 3». Универсальна для любого канала — чистый текст, реплай не
/// нужен (gateway, web-чат). Каждый токен — буква a/r (латиница, любой
/// регистр, опционально «:») плюс позиция цифрой или числительным; буква
/// без позиции задаёт режим на следующие позиции («a 1 3»). Мусор —
/// не подпись.
fn parse_compact_signature(text: &str) -> Option<Signature> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut per_item: Vec<(u32, bool)> = Vec::new();
    let mut pending_mode: Option<bool> = None;
    for token in text.split_whitespace() {
        let cleaned = trim_token(token);
        if cleaned.is_empty() || JOINER_WORDS.contains(&cleaned.as_str()) {
            continue;
        }
        let lower = cleaned.to_lowercase();
        let first = lower.chars().next()?;
        if first != 'a' && first != 'r' {
            // «a 1 3»: позиция в режиме, заданном предыдущей буквой.
            let mode = pending_mode?;
            let pos = parse_position(&lower)?;
            if !per_item.iter().any(|(p, _)| *p == pos) {
                per_item.push((pos, mode));
            }
            continue;
        }
        let mode = first == 'a';
        let rest = lower[1..].trim_start_matches(':');
        if rest.is_empty() {
            pending_mode = Some(mode);
            continue;
        }
        let pos = parse_position(rest)?;
        if !per_item.iter().any(|(p, _)| *p == pos) {
            per_item.push((pos, mode));
        }
    }
    if per_item.is_empty() {
        return None;
    }
    let uniform_accept = per_item.iter().all(|(_, accept)| *accept);
    Some(Signature {
        accept: uniform_accept,
        items: None,
        reason: None,
        per_item: Some(per_item),
    })
}

/// Меню-форма: «1: да, 2: нет», «один — да; два: нет» (виза 01.12).
/// Весь текст — только пары «позиция: решение», иначе None (не меню).
fn parse_menu_signature(text: &str) -> Option<Signature> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut per_item: Vec<(u32, bool)> = Vec::new();
    for segment in text.split([',', ';', '\n']) {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        // «два — нет» / «два и нет» — разделитель пары тире или союз.
        let pair = segment
            .split_once([':', '\u{2014}', '\u{2013}'])
            .or_else(|| {
                for joiner in [" и ", " and "] {
                    if let Some((l, r)) = segment.split_once(joiner) {
                        return Some((l, r));
                    }
                }
                None
            })?;
        let position = parse_position(pair.0.trim())?;
        let decision = trim_token(pair.1.trim());
        let accept = if MENU_ACCEPT_WORDS.contains(&decision.as_str()) {
            true
        } else if MENU_REJECT_WORDS.contains(&decision.as_str()) {
            false
        } else {
            return None;
        };
        if !per_item.iter().any(|(pos, _)| *pos == position) {
            per_item.push((position, accept));
        }
    }
    if per_item.is_empty() {
        return None;
    }
    let uniform_accept = per_item.iter().all(|(_, accept)| *accept);
    Some(Signature {
        accept: uniform_accept,
        items: None,
        reason: None,
        per_item: Some(per_item),
    })
}

/// Позиция пакета: цифра или числительное словом.
fn parse_position(token: &str) -> Option<u32> {
    let cleaned = trim_token(token);
    if let Ok(n) = cleaned.parse::<u32>() {
        return (n > 0).then_some(n);
    }
    NUMBER_WORDS
        .iter()
        .find(|(word, _)| *word == cleaned)
        .map(|(_, n)| *n)
}

/// Отрезок позиций «a-b» (дефис или en-dash), оба конца — числа > 0.
/// Числительные в диапазонах не поддерживаем: «первое-третье» не встречается
/// в живых подписях, а двусмысленность дефиса в словах дороже пользы.
fn parse_range(token: &str) -> Option<(u32, u32)> {
    let cleaned = trim_token(token);
    let (a, b) = cleaned
        .split_once('-')
        .or_else(|| cleaned.split_once('–'))?;
    let a: u32 = a.trim().parse().ok()?;
    let b: u32 = b.trim().parse().ok()?;
    (a > 0 && b > 0).then_some((a, b))
}

/// Глагольная форма: «утверждаю [позиции]» / «отклоняю [позиции]: причина».
fn parse_verb_signature(text: &str) -> Option<Signature> {
    let text = text.trim();
    let (head, reason) = match text.split_once(':') {
        Some((head, reason)) => (head.trim(), Some(reason.trim().to_string())),
        None => (text, None),
    };
    let mut tokens = head.split_whitespace();
    let verb = trim_token(tokens.next()?);
    let accept = if ACCEPT_VERBS.contains(&verb.as_str()) {
        true
    } else if REJECT_VERBS.contains(&verb.as_str()) {
        false
    } else {
        return None;
    };
    let mut items = Vec::new();
    // Слово «все/оба/both/all» — принять весь пакет, явные позиции после
    // него игнорируются (утверждаю все = то же, что голое «утверждаю»).
    let mut all_items = false;
    for token in tokens {
        let cleaned = trim_token(token);
        if cleaned.is_empty() {
            continue;
        }
        if JOINER_WORDS.contains(&cleaned.as_str()) {
            continue;
        }
        if ALL_ITEMS_WORDS.contains(&cleaned.as_str()) {
            all_items = true;
            continue;
        }
        // Диапазон «1-3» / «1–3» (req-20261203-001): все позиции отрезка
        // внутри одного пакета. Перевёрнутый или неправдоподобно широкий
        // отрезок — не подпись (мусор, а не «весь пакет» по недоразумению).
        if let Some((a, b)) = parse_range(&cleaned) {
            if b < a || b - a > 50 {
                return None;
            }
            for n in a..=b {
                if !items.contains(&n) {
                    items.push(n);
                }
            }
            continue;
        }
        let Some(n) = parse_position(&cleaned) else {
            // Мусор после глагола — не подпись («утверждаю, что ...»).
            return None;
        };
        if !items.contains(&n) {
            items.push(n);
        }
    }
    let items = if all_items || items.is_empty() {
        None
    } else {
        Some(items)
    };
    if !accept && reason.as_deref().is_some_and(str::is_empty) {
        return None;
    }
    Some(Signature {
        accept,
        items,
        reason,
        per_item: None,
    })
}

/// Голое «да»/«нет»/«yes»/«no» — подпись ТОЛЬКО как реплай на сообщение
/// бота (виза 01.12): иначе разговорное подтверждение в канале principal
/// поглощалось бы подписантом. Вызывается intercept'ом при
/// `in_reply_to_bot = true`; сама по себе форма не парсится.
#[must_use]
pub fn parse_bare_confirmation(text: &str) -> Option<Signature> {
    let cleaned = trim_token(text.trim());
    let accept = BARE_CONFIRM_WORDS
        .iter()
        .find(|(word, _)| *word == cleaned)
        .map(|(_, accept)| *accept)?;
    Some(Signature {
        accept,
        items: None,
        reason: None,
        per_item: None,
    })
}

// ── Перехват ingress: подпись principal на активный пакет ───────────

/// Точка перехвата ответа оператора (orchestrator, перед process_channel_message_body).
/// Возвращает Some(ответ оператору), когда сообщение consumed как подпись;
/// None — обычный turn продолжается. Флаг выкл → всегда None.
///
/// `platform_sender_id` — вторая идентичность отправителя (у Telegram sender
/// — display username, а numeric user id живёт здесь; паттерн двойной
/// идентичности — как в sender_prefers_voice). Principal может быть назван
/// любой из двух, иначе подпись оператора с username не ловится никогда
/// (живой кейс 01.12: principal «5807828470», sender «ramrambaba»).
///
/// `in_reply_to_bot` — сообщение является реплаем на сообщение бота:
/// открывает голые «да»/«нет»/«yes»/«no», которые в свободном тексте
/// неотличимы от разговорных (виза 01.12).
pub fn intercept_operator_signature(
    config: &Config,
    sender: &str,
    platform_sender_id: Option<&str>,
    content: &str,
    in_reply_to_bot: bool,
) -> Option<String> {
    let ratification = &config.memory.ratification;
    if !ratification.enabled {
        return None;
    }
    // Режим delivery_mode = "agent": подписи принимает тул
    // ratification_review у агента-куратора; канальный граммат-парсер
    // выключен целиком (иначе свободные ответы оператора агенту матчились
    // бы подписью дважды — живой артефакт 11.12: «отклоняю» из цитаты
    // пакета гасило чужую позицию).
    if ratification.agent_delivery_active() {
        return None;
    }
    // Глагольные и меню-формы — всегда; голые «да»/«нет»/«yes»/«no» —
    // только реплаем на сообщение бота (виза 01.12): разговорное
    // подтверждение в канале principal не должно поглощаться подписантом.
    let parsed = parse_signature(content).or(if in_reply_to_bot {
        parse_bare_confirmation(content)
    } else {
        None
    });
    let is_principal = !ratification.principal.is_empty()
        && (sender == ratification.principal
            || platform_sender_id == Some(ratification.principal.as_str()));
    if !is_principal {
        // Не principal: подпись не принимается, receipt не пишется — но и
        // чужой «утверждаю» не должен глотать чужой turn.
        return None;
    }
    // req-20261203-001: нераспознанное сообщение principal — не всегда
    // обычный turn: команды обвязки («повтори пакет», «список») и попытка
    // подписи с нарушенной грамматикой получают эхо, а не молчание.
    let Some(signature) = parsed else {
        return ratification_command_or_hint(config, content);
    };
    // Эффективный подписант для apply_signed: если совпал platform_sender_id
    // (numeric id против username), дальше по конвейеру идёт сам principal —
    // иначе apply_signed сверит username с numeric principal и откажет
    // (живой отказ 01.12: signer «ramrambaba» против principal «5807828470»).
    let signer: &str = if sender == ratification.principal {
        sender
    } else {
        platform_sender_id.unwrap_or(sender)
    };
    let db = proposals::proposals_db_path(&config.data_dir);
    let Some(conn) = open_db(&db) else {
        return Some(refused("ratification database unavailable"));
    };
    let Ok(Some(packet)) = proposals::active_packet(&conn) else {
        return Some(refused("no active packet awaiting signature"));
    };
    // Меню-форма несёт решение по каждому пункту; глагольная — единое
    // решение на перечисленные позиции (None = все).
    let decisions: Vec<(u32, ItemDecision)> = match &signature.per_item {
        Some(entries) => entries
            .iter()
            .map(|(position, accept)| {
                (
                    *position,
                    if *accept {
                        ItemDecision::Accept
                    } else {
                        ItemDecision::Reject
                    },
                )
            })
            .collect(),
        None => match &signature.items {
            Some(items) => items
                .iter()
                .map(|position| {
                    (
                        *position,
                        if signature.accept {
                            ItemDecision::Accept
                        } else {
                            ItemDecision::Reject
                        },
                    )
                })
                .collect(),
            None => Vec::new(),
        },
    };
    match proposals::apply_signed(
        &conn,
        ratification,
        &packet,
        signer,
        &decisions,
        signature.reason.as_deref(),
        // epic 9-26: подписанные manifest-операции применяются к файлу
        // (подпись оператора выше флага входа).
        Some(&config.data_dir),
        config.memory.debug_decisions,
    ) {
        Ok(outcome) => Some(render_apply_outcome(&outcome, &packet)),
        Err(e) => Some(refused(&e.to_string())),
    }
}

/// Текст подтверждения для подписанта (канальный перехват и тул
/// ratification_review рендерят одинаково: accepted/rejected/partial +
/// исход manifest-операций, epic 9-26).
pub(crate) fn render_apply_outcome(outcome: &proposals::ApplyOutcome, packet: &Packet) -> String {
    let accepted = outcome.accepted.len().to_string();
    let rejected = outcome.rejected.len().to_string();
    let pending =
        (packet.items.len() - outcome.accepted.len() - outcome.rejected.len()).to_string();
    let packet_id = packet.packet_id.clone();
    let receipt = outcome
        .receipts
        .iter()
        .map(|receipt| receipt.id.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let base = if outcome.accepted.is_empty() {
        Some(get_required_cli_string_with_args(
            "cli-ratification-reply-rejected",
            &[
                ("rejected", &rejected),
                ("packet", &packet_id),
                ("receipt", &receipt),
            ],
        ))
    } else if outcome.rejected.is_empty() && pending == "0" {
        Some(get_required_cli_string_with_args(
            "cli-ratification-reply-accepted",
            &[
                ("accepted", &accepted),
                ("packet", &packet_id),
                ("receipt", &receipt),
            ],
        ))
    } else {
        Some(get_required_cli_string_with_args(
            "cli-ratification-reply-partial",
            &[
                ("accepted", &accepted),
                ("rejected", &rejected),
                ("pending", &pending),
                ("packet", &packet_id),
            ],
        ))
    };
    // epic 9-26: исход manifest-операций виден подписанту, а не
    // только в логе — «принято, но не применено» не молчит.
    let manifest_note = if outcome.manifest_failed > 0 {
        let failed = outcome.manifest_failed.to_string();
        Some(get_required_cli_string_with_args(
            "cli-ratification-reply-manifest-failed",
            &[("failed", &failed)],
        ))
    } else if outcome.manifest_applied > 0 {
        let applied = outcome.manifest_applied.to_string();
        Some(get_required_cli_string_with_args(
            "cli-ratification-reply-manifest-applied",
            &[("applied", &applied)],
        ))
    } else {
        None
    };
    match (base, manifest_note) {
        (Some(base), Some(note)) => format!("{base}\n{note}"),
        (base, None) => base.unwrap_or_default(),
        (None, note) => note.unwrap_or_default(),
    }
}

fn refused(reason: &str) -> String {
    get_required_cli_string_with_args("cli-ratification-refused", &[("reason", reason)])
}

/// Команды обвязки и памятка грамматики для сообщений principal, не
/// распознанных как подпись (req-20261203-001, D-2026-052). Цель — ни одна
/// попытка подписи не уходит в молчание: оператор либо получает запрошенное
/// («повтори пакет», «список»), либо памятку грамматики. Всё остальное —
/// None, обычный turn агента не трогаем. Ошибки БД трактуем как «не наша
/// забота» (None): команда обвязки не должна ломать разговорный канал.
fn ratification_command_or_hint(config: &Config, content: &str) -> Option<String> {
    let norm = content.trim().to_lowercase();
    if norm.is_empty() {
        return None;
    }
    let db = proposals::proposals_db_path(&config.data_dir);
    let conn = open_db(&db)?;
    // «повтори пакет» / «повтори» — переотправка активного пакета целиком.
    if matches!(
        norm.as_str(),
        "повтори пакет" | "повтори" | "repeat" | "repeat packet"
    ) {
        return Some(match proposals::active_packet(&conn) {
            Ok(Some(packet)) => render_packet(&packet),
            _ => refused("no active packet awaiting signature"),
        });
    }
    // «список» — открытые пакеты: id и число pending-позиций, новейший первый
    // (тот же порядок, что у active_packet — «утверждаю все» бьёт по первому).
    if matches!(norm.as_str(), "список" | "list") {
        let summaries = proposals::open_packet_summaries(&conn).unwrap_or_default();
        if summaries.is_empty() {
            return Some(refused("no active packet awaiting signature"));
        }
        let mut out = get_required_cli_string("cli-ratification-open-packets-header");
        for (packet_id, pending) in summaries {
            out.push('\n');
            out.push_str(&get_required_cli_string_with_args(
                "cli-ratification-open-packet-line",
                &[("packet", &packet_id), ("pending", &pending.to_string())],
            ));
        }
        return Some(out);
    }
    // Попытка подписи с нарушенной грамматикой: первый токен — глагол
    // подписи, но форма не разобралась («утверждаю оба с половиной»).
    // Памятка — только при живом активном пакете: вне контекста подписи
    // «утверждаю, что ...» — обычная речь, а не ошибка оператора.
    let first = norm.split_whitespace().next().unwrap_or_default();
    let first = trim_token(first);
    if !ACCEPT_VERBS.contains(&first.as_str()) && !REJECT_VERBS.contains(&first.as_str()) {
        return None;
    }
    match proposals::active_packet(&conn) {
        Ok(Some(_)) => Some(get_required_cli_string("cli-ratification-grammar-hint")),
        _ => None,
    }
}

fn open_db(db: &Path) -> Option<rusqlite::Connection> {
    if !db.exists() {
        return None;
    }
    let conn = rusqlite::Connection::open(db).ok()?;
    conn.busy_timeout(proposals::PROPOSALS_BUSY_TIMEOUT).ok()?;
    Some(conn)
}

// ── Узкий журнал file-events (факт вызова, не diff — ADR-016) ───────

/// Процесс-глобальный путь к brain.db для журнала фактов file_write.
/// Регистрируется daemon'ом только при включённой ратификации; без
/// регистрации journaling — no-op (фича выкл, поведение прежнее).
static FILE_EVENT_JOURNAL: OnceLock<PathBuf> = OnceLock::new();

/// Зарегистрировать журнал file-events (daemon, при enabled).
pub fn register_file_event_journal(data_dir: PathBuf) {
    let _ = FILE_EVENT_JOURNAL.set(proposals::proposals_db_path(&data_dir));
}

/// Корень снапшотов характерных файлов (диф «было→стало» для пакетов
/// ратификации). Не путать с кэшем: это последняя АГЕНТСКАЯ версия файла,
/// перезаписываемая при каждой агентской записи; источник истины — сам файл.
/// Выводится из зарегистрированного пути proposals.db: <data>/memory/*.db.
fn snapshot_root() -> Option<PathBuf> {
    FILE_EVENT_JOURNAL
        .get()
        .and_then(|db| db.parent().map(|memory| memory.join("character_snapshots")))
}

/// Путь снапшота: <root>/<agent>/<sha256(path) первые 16>. Содержимое —
/// копия файла на момент последней агентской записи.
fn snapshot_path_in(root: &Path, agent: &str, path: &str) -> PathBuf {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    use std::hash::{Hash as _, Hasher as _};
    path.hash(&mut hash);
    let name = format!("{:016x}", hash.finish());
    root.join(sanitize_segment(agent)).join(name)
}

/// Сегмент пути из произвольной строки (agent alias): только [A-Za-z0-9_-].
fn sanitize_segment(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Снять снапшот характерного файла (best-effort: ошибка чтения/записи —
/// тихий пропуск, tool call не роняет).
fn snapshot_character_file_with_root(root: &Path, path: &str, agent: Option<&str>) {
    if !is_character_path(path) {
        return;
    }
    let Some(agent) = agent else {
        return;
    };
    let Ok(content) = std::fs::read(path) else {
        return;
    };
    let dest = snapshot_path_in(root, agent, path);
    if let Some(parent) = dest.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let _ = std::fs::write(dest, content);
}

fn snapshot_character_file(path: &str, agent: Option<&str>) {
    let Some(root) = snapshot_root() else {
        return;
    };
    snapshot_character_file_with_root(&root, path, agent);
}

/// Лёгкий построчный диф «было → стало» без зависимостей: общий префикс и
/// суффикс вычитаются, середина показывается блоками `-`/`+` (до 6 строк
/// стороны, остальное — счётчиком). Для маленьких personality-файлов
/// правки локальны — greedy-префикс/суффикс покрывает практику.
fn compact_diff(old: &str, new: &str) -> String {
    const MAX_SIDE_LINES: usize = 6;
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut start = 0;
    while start < old_lines.len() && start < new_lines.len() && old_lines[start] == new_lines[start]
    {
        start += 1;
    }
    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > start && new_end > start && old_lines[old_end - 1] == new_lines[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }
    if start == old_end && start == new_end {
        return "(no textual change detected)".to_string();
    }
    let mut out = String::new();
    let old_mid = &old_lines[start..old_end];
    let new_mid = &new_lines[start..new_end];
    for line in old_mid.iter().take(MAX_SIDE_LINES) {
        out.push_str(&format!("- {line}\n"));
    }
    if old_mid.len() > MAX_SIDE_LINES {
        out.push_str(&format!(
            "- … ({} more lines)\n",
            old_mid.len() - MAX_SIDE_LINES
        ));
    }
    for line in new_mid.iter().take(MAX_SIDE_LINES) {
        out.push_str(&format!("+ {line}\n"));
    }
    if new_mid.len() > MAX_SIDE_LINES {
        out.push_str(&format!(
            "+ … ({} more lines)\n",
            new_mid.len() - MAX_SIDE_LINES
        ));
    }
    out.trim_end().to_string()
}

/// Диф «агентская версия → текущая» для пути; снапшота/файла нет — None.
fn character_diff_in(root: &Path, agent: &str, path: &str) -> Option<String> {
    let snapshot = std::fs::read_to_string(snapshot_path_in(root, agent, path)).ok()?;
    let current = std::fs::read_to_string(path).ok()?;
    Some(compact_diff(&snapshot, &current))
}


/// Записать факт успешного file_write (путь, turn-id, агент). Любая ошибка
/// журнала — DEBUG, не роняет tool call.
pub(crate) fn journal_agent_file_write(path: &str, turn_id: &str, agent: Option<&str>) {
    let Some(db) = FILE_EVENT_JOURNAL.get() else {
        return;
    };
    if let Err(e) = proposals::record_file_event_at(db, path, agent, Some(turn_id)) {
        ::zeroclaw_log::record!(
            DEBUG,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                .with_attrs(::serde_json::json!({"path": path, "error": format!("{e}")})),
            "file-events journal write failed"
        );
    }
    snapshot_character_file(path, agent);
}

/// Точка расцепления (эпик 10, CAP-1): гейтинг по имени вызова и извлечение
/// пути живут здесь, в модуле ратификации, а не в апстримном цикле
/// исполнения инструментов. Узкий журнал фактов file_write (epic 9-4): только
/// факт вызова (путь, turn-id, агент) — без diff (ADR-016). Регистрация
/// журнала — только при включённой ратификации; без регистрации это no-op
/// (поведение прежнее).
pub(crate) fn journal_agent_file_write_call(
    call_name: &str,
    call_arguments: &serde_json::Value,
    turn_id: &str,
    agent: Option<&str>,
) {
    if call_name == "file_write"
        && let Some(path) = call_arguments.get("path").and_then(|v| v.as_str())
    {
        journal_agent_file_write(path, turn_id, agent);
    }
}

// ── Сборка пакета и доставка ─────────────────────────────────────────

/// Отрендерить пакет для оператора (user-facing — через Fluent).
#[must_use]
pub fn render_packet(packet: &Packet) -> String {
    let mirror = mirror_hash(&packet.items);
    let count = packet.items.len().to_string();
    let mut out = get_required_cli_string_with_args(
        "cli-ratification-packet-intro",
        &[
            ("packet", &packet.packet_id),
            ("count", &count),
            ("mirror", &mirror),
        ],
    );
    for item in &packet.items {
        out.push('\n');
        // Атрибуция агента в строке пакета: оператор видит, ЧЬЮ работу
        // правит, до открытия payload (живой фидбек 01.12: «не понял,
        // что я утверждаю»).
        let payload = match &item.agent {
            Some(agent) => format!("[{agent}] {}", render_item_payload(item)),
            None => render_item_payload(item),
        };
        out.push_str(&get_required_cli_string_with_args(
            "cli-ratification-packet-item",
            &[
                ("position", &item.position.to_string()),
                ("kind", &item.kind),
                ("payload", &payload),
            ],
        ));
    }
    out.push('\n');
    out.push_str(&get_required_cli_string("cli-ratification-packet-legend"));
    if packet.throttled > 0 {
        out.push('\n');
        out.push_str(&get_required_cli_string_with_args(
            "cli-ratification-packet-throttled",
            &[("count", &packet.throttled.to_string())],
        ));
    }
    out.push('\n');
    out.push_str(&get_required_cli_string_with_args(
        "cli-ratification-packet-outro",
        &[],
    ));
    out
}

/// Человекочитаемый payload позиции пакета. Revision-операции рендерятся
/// структурой «действие → содержание → обоснование» вместо сырого JSON
/// (живой фидбек 01.12: вложенные кавычки нечитабельны); всё остальное —
/// как есть. Mirror-хеш от payload не зависит — рендер безопасен.
fn render_item_payload(item: &proposals::PacketItem) -> String {
    if item.kind != RatificationProposal::KIND_REVISION {
        return item.payload.clone();
    }
    let Ok(ops) = proposals::parse_revision_ops(&item.payload, 1) else {
        return item.payload.clone();
    };
    let Some(op) = ops.first() else {
        return item.payload.clone();
    };
    let mut out = op.action.clone();
    if let Some(target) = &op.target {
        out.push(' ');
        out.push_str(target);
    }
    if let Some(content) = &op.content {
        out.push_str("\n  → ");
        out.push_str(content);
    }
    if !op.rationale.is_empty() {
        out.push_str("\n  обоснование: ");
        out.push_str(&op.rationale);
    }
    out
}

/// Разрешить канал доставки: dotted `<type>.<alias>` — как есть; голый
/// транспорт — первый настроенный alias.
fn resolve_delivery_channel(config: &Config, transport: &str) -> Option<String> {
    let transport = transport.trim();
    if transport.is_empty() {
        return None;
    }
    if transport.contains('.') {
        return Some(transport.to_string());
    }
    let aliases: Vec<&String> = match transport.to_ascii_lowercase().as_str() {
        "telegram" => config.channels.telegram.keys().collect(),
        "discord" => config.channels.discord.keys().collect(),
        "slack" => config.channels.slack.keys().collect(),
        _ => Vec::new(),
    };
    let alias = aliases.first()?;
    Some(format!("{transport}.{}", alias.as_str()))
}

/// Разрешить канал и адресата доставки. Target — principal (OQ-2: не
/// зависим от owner_chat_id канала).
fn resolve_delivery_target(config: &Config) -> Option<(String, String)> {
    let ratification = &config.memory.ratification;
    if ratification.principal.is_empty() {
        return None;
    }
    let channel = resolve_delivery_channel(config, &ratification.principal_transport)?;
    Some((channel, ratification.principal.clone()))
}

/// Транспорт доставки пакета оператору. Инъекция через замыкание, чтобы
/// worker_tick_sync/flush_deliveries можно было тестировать без
/// оркестратора; прод-реализация оборачивает announcement::deliver_announcement.
type DeliverSink = dyn Fn(&str, &str, &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>>
    + Send
    + Sync;

/// Прод-реализация доставки: штатный announce-путь (DELIVERY_FN, см.
/// cron::scheduler). Config уходит в Arc — future доставки не должна
/// заимствовать стек worker'а.
fn production_sink(config: &Config) -> std::sync::Arc<DeliverSink> {
    let config = std::sync::Arc::new(config.clone());
    std::sync::Arc::new(move |channel: &str, target: &str, text: &str| {
        let config = config.clone();
        let channel = channel.to_string();
        let target = target.to_string();
        let text = text.to_string();
        Box::pin(async move {
            crate::announcement::deliver_announcement(&config, &channel, &target, None, zeroclaw_api::channel::LinkUnfurl::default(), &text)
                .await
        })
    })
}

/// Одна подготовленная к доставке попытка: пакет собран, текст отрендерен,
/// адресат разрешён. Сама доставка — async и не держит соединение с БД
/// (`&rusqlite::Connection` не переживает await — весь sqlite-шаг синхронен,
/// будущее worker'а остаётся Send).
#[derive(Debug, Clone)]
pub(crate) struct PendingDelivery {
    pub packet_id: String,
    pub channel: String,
    pub target: String,
    pub text: String,
    /// Режим `delivery_mode = "agent"`: пакет передаётся агенту-куратору
    /// (объясняет оператору своими словами, подписывает через тул
    /// `ratification_review`). `None` — прямая канальная доставка.
    pub agent_alias: Option<String>,
}

/// Запрос агентской доставки пакета (режим `delivery_mode = "agent"`).
/// Инъекция через замыкание тем же паттерном, что DELIVERY_FN: worker не
/// знает про оркестратор/агентный цикл; бинарь (main.rs) регистрирует
/// реализацию «один ход агента + announce ответа оператору». Без
/// зарегистрированного хука worker падает обратно в прямую доставку.
#[derive(Debug, Clone)]
pub struct AgentDeliveryRequest {
    pub agent_alias: String,
    /// Отрендеренный пакет (+ инструкция-бриф агенту впереди текста).
    pub prompt: String,
    /// Куда доставить объяснение агента (канал principal'а).
    pub channel: String,
    pub target: String,
    pub packet_id: String,
    /// Config для хода агента и announce-доставки.
    pub config: std::sync::Arc<Config>,
}

pub type AgentDeliveryFn = Box<
    dyn Fn(AgentDeliveryRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>>
        + Send
        + Sync,
>;

/// Регистрация не first-wins, а last-wins через RwLock: тестам нужно
/// подменять реализацию между прогонами (OnceLock этого не даёт).
static AGENT_DELIVERY_FN: std::sync::RwLock<Option<std::sync::Arc<AgentDeliveryFn>>> =
    std::sync::RwLock::new(None);

/// Регистрация прод-реализации агентской доставки (idempotent, первый wins).
pub fn register_agent_delivery_fn(f: AgentDeliveryFn) {
    if let Ok(mut slot) = AGENT_DELIVERY_FN.write()
        && slot.is_none()
    {
        *slot = Some(std::sync::Arc::new(f));
    }
}

/// Зарегистрирована ли прод-реализация агентской доставки.
#[must_use]
pub fn agent_delivery_registered() -> bool {
    AGENT_DELIVERY_FN.read().ok().is_some_and(|slot| slot.is_some())
}

/// Заменить/снять регистрацию (только тесты).
#[cfg(test)]
pub(crate) fn set_agent_delivery_fn_for_tests(f: Option<AgentDeliveryFn>) {
    if let Ok(mut slot) = AGENT_DELIVERY_FN.write() {
        *slot = f.map(std::sync::Arc::new);
    }
}

/// Агентская доставка применима: режим конфига + хук зарегистрирован.
fn agent_delivery_usable(config: &Config) -> Option<String> {
    let ratification = &config.memory.ratification;
    if ratification.agent_delivery_active() && agent_delivery_registered() {
        Some(ratification.delivery_agent.clone())
    } else {
        None
    }
}

// ── Teacher-correction: авто-принятие уроков оператора (12.12) ──────

/// Снять строки цитат (`> …`): детектор коррекций матчит маркер только по
/// собственному тексту учителя — «не так» в процитированной чужой реплике
/// (живой кейс 11.12: форвард Тимофея) правилом не является.
pub(crate) fn strip_quote_lines(text: &str) -> String {
    text.lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !(trimmed.starts_with('>') || trimmed.starts_with('»'))
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Сообщение — кандидат в auto-teacher-correction: sender — учитель агента,
/// есть reply-контекст (ответ боту или цитата) и корректирующий маркер вне
/// цитат. Проверка обратима и дешева — caller решает, применять ли.
#[must_use]
pub fn is_teacher_correction(
    config: &Config,
    agent_alias: &str,
    sender: &str,
    platform_sender_id: Option<&str>,
    content: &str,
    in_reply_to_bot: bool,
) -> bool {
    if !config.memory.ratification.enabled {
        return false;
    }
    if !config.is_agent_teacher(agent_alias, sender, platform_sender_id) {
        return false;
    }
    let reply_context = in_reply_to_bot
        || content
            .lines()
            .any(|line| line.trim_start().starts_with('>'));
    if !reply_context {
        return false;
    }
    zeroclaw_memory::conflict::detect_operator_correction(&strip_quote_lines(content))
}

/// Применить teacher-correction: компактная строка в `<workspace>/corrections.md`
/// (инбокс правил оператора, инъектится как personality-файл) + аудит-запись
/// proposals (accepted, без пакета). Идемпотентно по source_hash: повторная
/// та же коррекция — Ok(false), строка не дублируется. Ошибки файла не
/// ломают ход: WARN и продолжаем (урок живёт минимум в диалоге).
pub fn apply_teacher_correction(
    config: &Config,
    agent_alias: &str,
    workspace_dir: &Path,
    content: &str,
) -> Result<bool> {
    let cleaned = strip_quote_lines(content);
    let excerpt: String = cleaned.chars().take(200).collect();
    let excerpt = excerpt.trim();
    if excerpt.is_empty() {
        anyhow::bail!("teacher correction is empty after quote stripping");
    }
    let source_hash = proposals::source_hash(&["teacher-correction", agent_alias, excerpt]);

    let db = proposals::proposals_db_path(&config.data_dir);
    let newly_recorded = if db.exists() {
        let conn = rusqlite::Connection::open(&db)?;
        conn.busy_timeout(proposals::PROPOSALS_BUSY_TIMEOUT)?;
        proposals::record_auto_accepted(
            &conn,
            Some(agent_alias),
            RatificationProposal::KIND_CORRECTION,
            &format!("Teacher correction: {excerpt}"),
            &source_hash,
        )?
    } else {
        true
    };

    let path = workspace_dir.join(CORRECTIONS_FILE);
    if !path.exists() {
        let header = get_required_cli_string("cli-corrections-file-header");
        if let Err(e) = std::fs::write(&path, format!("{header}\n\n")) {
            ::zeroclaw_log::record!(
                WARN,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                    .with_attrs(::serde_json::json!({
                        "agent": agent_alias,
                        "error": format!("{e}"),
                    })),
                "teacher correction file creation failed"
            );
            return Ok(newly_recorded);
        }
    }
    if newly_recorded {
        let line = format!(
            "- {} | {excerpt}\n",
            chrono::Local::now().format("%Y-%m-%d")
        );
        if let Err(e) = std::fs::OpenOptions::new().append(true).open(&path).and_then(
            |mut f| std::io::Write::write_all(&mut f, line.as_bytes()),
        ) {
            ::zeroclaw_log::record!(
                WARN,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                    .with_attrs(::serde_json::json!({
                        "agent": agent_alias,
                        "error": format!("{e}"),
                    })),
                "teacher correction file append failed"
            );
        }
    }
    Ok(newly_recorded)
}

/// Имя инбокса правил оператора в workspace агента.
pub const CORRECTIONS_FILE: &str = "corrections.md";

/// Зеркало per-decision (9-5): для revision-позиций пакета собирает
/// затронутый подграф графа знаний (1–2 hops от узлов, резолвленных из
/// target'ов операций) в mirror-данные пакета. Гейт — `knowledge.auto_capture`
/// (флаг выкл → секция не добавляется, байт-в-байт; knowledge.db не
/// создаётся). Граф пуст или недоступен → None (не ошибка).
fn graph_mirror_context(config: &Config, packet: &Packet) -> Option<String> {
    if !config.knowledge.auto_capture {
        return None;
    }
    // Target'ы — строгий JSON revision-операций (массив — форма apply_signed 9-6).
    let mut targets: Vec<String> = Vec::new();
    for item in &packet.items {
        if item.kind != RatificationProposal::KIND_REVISION {
            continue;
        }
        if let Ok(ops) = proposals::parse_revision_ops(&item.payload, 1) {
            targets.extend(ops.iter().filter_map(|op| op.target.clone()));
        }
    }
    targets.sort();
    targets.dedup();
    if targets.is_empty() {
        return None;
    }
    let db_path = config.knowledge.resolved_db_path();
    if !db_path.exists() {
        return None;
    }
    let graph =
        zeroclaw_memory::knowledge_graph::KnowledgeGraph::new(&db_path, config.knowledge.max_nodes)
            .ok()?;
    let mut root_ids: Vec<String> = Vec::new();
    for target in &targets {
        root_ids.extend(graph.nodes_by_provenance("memory", target).ok()?);
        root_ids.extend(graph.nodes_by_provenance("episode", target).ok()?);
    }
    root_ids.sort();
    root_ids.dedup();
    if root_ids.is_empty() {
        return None;
    }
    let mut lines: Vec<String> = Vec::new();
    for root in root_ids.iter().take(4) {
        let Ok((nodes, edges)) = graph.get_subgraph(root, 2) else {
            continue;
        };
        let titles: std::collections::HashMap<String, String> = nodes
            .iter()
            .map(|node| (node.id.clone(), node.title.clone()))
            .collect();
        for node in nodes.iter().take(8) {
            lines.push(get_required_cli_string_with_args(
                "cli-ratification-graph-mirror-node",
                &[("type", node.node_type.as_str()), ("title", &node.title)],
            ));
        }
        for edge in edges.iter().take(8) {
            let to = titles.get(&edge.to_id).map(String::as_str).unwrap_or("?");
            lines.push(get_required_cli_string_with_args(
                "cli-ratification-graph-mirror-edge",
                &[("relation", edge.relation.as_str()), ("to", to)],
            ));
        }
    }
    lines.sort();
    lines.dedup();
    if lines.is_empty() {
        None
    } else {
        let mut section = get_required_cli_string("cli-ratification-graph-mirror-header");
        section.push('\n');
        section.push_str(&lines.join("\n"));
        Some(section)
    }
}

/// Подготовить доставку существующего пакета (retry-путь и свежие пакеты).
fn pending_for_packet(config: &Config, packet: &Packet) -> Option<PendingDelivery> {
    let (channel, target) = resolve_delivery_target(config)?;
    let mut text = render_packet(packet);
    if let Some(context) = graph_mirror_context(config, packet) {
        text.push_str("\n\n");
        text.push_str(&context);
    }
    let agent_alias = agent_delivery_usable(config);
    if agent_alias.is_some() {
        // Бриф агенту впереди пакета: кто адресат, как отвечать, чем
        // подписывать. Ключ перекрывается disk-locale (русский — локально).
        let brief = get_required_cli_string("cli-ratification-agent-brief");
        text = format!("{brief}\n\n{text}");
    }
    Some(PendingDelivery {
        packet_id: packet.packet_id.clone(),
        channel,
        target,
        text,
        agent_alias,
    })
}

/// Сколько попыток доставки терпит пакет, прежде чем текст уходит без
/// вложений (после следующей неудачи — park, см. flush_deliveries).
/// 20 тиков × 30 с ≈ 10 минут: достаточно для транзиентных падений
/// канала/модели, недостаточно для бесконечного спама оператору.
const MAX_DELIVERY_ATTEMPTS: u32 = 20;

/// Счётчик попыток доставки по packet_id (state-file worker'а; рядом с
/// last_calendar_run). Транзиентные ошибки канала (обрыв сети, timeout
/// модели у агентской доставки) лечатся retry; упорно недоставляемый
/// пакет (битое вложение) без счётчика шлётся вечно — живой инцидент
/// 10–11.12.2026 (фото из чужого workspace, ×2 сообщения в минуте).
fn load_delivery_attempts(config: &Config) -> serde_json::Value {
    let state_path = config.data_dir.join(WORKER_STATE_FILE);
    std::fs::read_to_string(&state_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .unwrap_or_else(|| serde_json::json!({}))
}

fn save_delivery_attempts(config: &Config, mut state: serde_json::Value) {
    let state_path = config.data_dir.join(WORKER_STATE_FILE);
    if !state.get("delivery_attempts").is_some_and(|v| v.is_object()) {
        state["delivery_attempts"] = serde_json::json!({});
    }
    if let Err(e) = std::fs::write(&state_path, state.to_string()) {
        ::zeroclaw_log::record!(
            DEBUG,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                .with_attrs(::serde_json::json!({"error": format!("{e}")})),
            "ratification worker state write failed"
        );
    }
}

/// +1 к счётчику попыток пакета; возвращает новое значение.
fn record_delivery_attempt(config: &Config, packet_id: &str) -> u32 {
    let mut state = load_delivery_attempts(config);
    if !state.get("delivery_attempts").is_some_and(|v| v.is_object()) {
        state["delivery_attempts"] = serde_json::json!({});
    }
    let attempts = state
        .pointer_mut("/delivery_attempts")
        .and_then(|v| v.as_object_mut())
        .map(|map| {
            let entry = map.entry(packet_id.to_string()).or_insert(serde_json::json!(0));
            let next = entry.as_u64().unwrap_or(0).saturating_add(1);
            *entry = serde_json::json!(next);
            u32::try_from(next).unwrap_or(u32::MAX)
        })
        .unwrap_or(1);
    save_delivery_attempts(config, state);
    attempts
}

fn clear_delivery_attempts(config: &Config, packet_id: &str) {
    let mut state = load_delivery_attempts(config);
    if let Some(map) = state.pointer_mut("/delivery_attempts").and_then(|v| v.as_object_mut()) {
        map.remove(packet_id);
        save_delivery_attempts(config, state);
    }
}

/// Заменить `[Document:/IMAGE:/VIDEO: target]` на голое имя файла: текст
/// пакета остаётся читабельным, а доставка больше не пытается открыть
/// вложение (text-only fallback после MAX_DELIVERY_ATTEMPTS неудач).
/// Локальная копия разбора (runtime не зависит от zeroclaw-channels).
fn strip_attachment_markers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('[') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find(']') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = &rest[start + 1..start + end];
        let stripped = inner
            .split_once(':')
            .filter(|(kind, _)| {
                matches!(
                    kind.trim().to_ascii_uppercase().as_str(),
                    "DOCUMENT" | "IMAGE" | "VIDEO"
                )
            })
            .map(|(_, target)| {
                let target = target.trim();
                Path::new(target)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(target)
                    .to_string()
            });
        match stripped {
            Some(name) => out.push_str(&name),
            None => out.push_str(&rest[start..=start + end]),
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

/// Отправить подготовленные доставки и отметить успешные. Неуспех оставляет
/// пакет pending (delivered_at IS NULL) — retry по расписанию.
pub(crate) async fn flush_deliveries(
    config: &Config,
    pending: Vec<PendingDelivery>,
    deliver: &DeliverSink,
) {
    for mut delivery in pending {
        // Спам-гард: после MAX_DELIVERY_ATTEMPTS неудач текст идёт без
        // вложений; ещё одна неудача — park (пакет больше не шлётся,
        // позиции остаются pending и попадут в следующий пакет).
        let attempts = record_delivery_attempt(config, &delivery.packet_id);
        if attempts == MAX_DELIVERY_ATTEMPTS {
            delivery.text = strip_attachment_markers(&delivery.text);
            ::zeroclaw_log::record!(
                WARN,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                    .with_attrs(::serde_json::json!({
                        "packet": delivery.packet_id,
                        "attempts": attempts,
                    })),
                "ratification delivery falling back to text-only (attachment markers stripped)"
            );
        } else if attempts > MAX_DELIVERY_ATTEMPTS {
            clear_delivery_attempts(config, &delivery.packet_id);
            if let Err(e) = mark_packet_delivered(config, &delivery.packet_id) {
                ::zeroclaw_log::record!(
                    DEBUG,
                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                        .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                        .with_attrs(::serde_json::json!({
                            "packet": delivery.packet_id,
                            "error": format!("{e}"),
                        })),
                    "ratification delivered-mark failed"
                );
            }
            ::zeroclaw_log::record!(
                WARN,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                    .with_attrs(::serde_json::json!({
                        "packet": delivery.packet_id,
                        "attempts": attempts,
                    })),
                "ratification packet parked after repeated delivery failures"
            );
            continue;
        }
        let hook = AGENT_DELIVERY_FN.read().ok().and_then(|slot| slot.clone());
        let result = match (&delivery.agent_alias, hook) {
            (Some(agent), Some(hook)) => {
                hook(AgentDeliveryRequest {
                    agent_alias: agent.clone(),
                    prompt: delivery.text.clone(),
                    channel: delivery.channel.clone(),
                    target: delivery.target.clone(),
                    packet_id: delivery.packet_id.clone(),
                    config: std::sync::Arc::new(config.clone()),
                })
                .await
            }
            _ => deliver(&delivery.channel, &delivery.target, &delivery.text).await,
        };
        match result {
            Ok(()) => {
                clear_delivery_attempts(config, &delivery.packet_id);
                if let Err(e) = mark_packet_delivered(config, &delivery.packet_id) {
                    ::zeroclaw_log::record!(
                        DEBUG,
                        ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                            .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                            .with_attrs(::serde_json::json!({
                                "packet": delivery.packet_id,
                                "error": format!("{e}"),
                            })),
                        "ratification delivered-mark failed"
                    );
                }
            }
            Err(e) => {
                ::zeroclaw_log::record!(
                    WARN,
                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                        .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                        .with_attrs(::serde_json::json!({
                            "packet": delivery.packet_id,
                            "attempts": attempts,
                            "agent": delivery.agent_alias,
                            "error": format!("{e}"),
                        })),
                    "ratification packet delivery failed; stays pending for retry"
                );
            }
        }
    }
}

/// Отметить пакет доставленным (короткое отдельное соединение).
fn mark_packet_delivered(config: &Config, packet_id: &str) -> Result<()> {
    let db = proposals::proposals_db_path(&config.data_dir);
    if !db.exists() {
        return Ok(());
    }
    let conn = rusqlite::Connection::open(&db)?;
    conn.busy_timeout(proposals::PROPOSALS_BUSY_TIMEOUT)?;
    proposals::mark_delivered(&conn, packet_id)
}

// ── Генераторы (worker) ──────────────────────────────────────────────

/// Генератор «дорогих эпизодов»: свежие conversation/daily строки больше
/// порога — кандидаты на внимание оператора. Идемпотентно по source_hash;
/// уже предложенные ключи исключаются прямо в SQL — иначе каждый тик
/// упрётся в ON CONFLICT и будет жечь id AUTOINCREMENT впустую.
fn generate_expensive_episodes(conn: &rusqlite::Connection) -> Result<u32> {
    let mut stmt = conn.prepare(
        "SELECT key, length(content) FROM memories \
         WHERE category IN ('conversation', 'daily') \
           AND length(content) > ?1 AND superseded_by IS NULL \
           AND key NOT IN ( \
               SELECT r.ref_key FROM proposal_refs r \
               JOIN proposals p ON p.id = r.proposal_id \
               WHERE p.kind = ?2 \
           ) \
         ORDER BY length(content) DESC LIMIT 20",
    )?;
    let rows = stmt.query_map(
        rusqlite::params![
            EXPENSIVE_EPISODE_MIN_CHARS as i64,
            RatificationProposal::KIND_EXPENSIVE_EPISODE
        ],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
    )?;
    let mut proposed = 0u32;
    for row in rows {
        let (key, size) = row?;
        let proposal = RatificationProposal::new(
            RatificationProposal::KIND_EXPENSIVE_EPISODE,
            format!("Expensive episode {key} ({size} chars)"),
            RatificationProposal::PRIORITY_NORMAL,
            proposals::source_hash(&["expensive_episode", &key]),
        )
        .with_refs([key]);
        if proposals::propose(conn, &proposal)?.created {
            proposed += 1;
        }
    }
    Ok(proposed)
}

/// Сколько коррекций должно накопиться для НЕМЕДЛЕННОЙ событийной доставки;
/// меньше — ждут календарной фазы (суточный пакет-сводка). Константа, не
/// конфиг: эвристика поведения, не настройка оператора (живой фидбек 01.12:
/// микро-пакеты по 1-2 правке — шум, Рам: «зачем контролировать нюансы»).
const EVENT_DELIVERY_MIN_CORRECTIONS: usize = 3;

/// «Характерные» файлы личности агента: правка оператора в них — урок,
/// подлежащий ратификации. Рабочие артефакты (КП, скрипты, черновики,
/// deals/) — продукт совместной работы, НЕ урок: детектор их игнорирует
/// (живые классы шума 01.12: правка рабочего файла; правки по поручению
/// оператора инструментами контура).
fn is_character_path(path: &str) -> bool {
    const FILE_NAMES: [&str; 7] = [
        "MEMORY.md",
        "SOUL.md",
        "IDENTITY.md",
        "AGENTS.md",
        "USER.md",
        "TOOLS.md",
        "HEARTBEAT.md",
    ];
    let normalized = path.replace('\\', "/");
    if normalized
        .split('/')
        .any(|segment| segment == "regulations")
    {
        return true;
    }
    FILE_NAMES
        .iter()
        .any(|name| normalized.rsplit('/').next() == Some(*name))
}

/// Молчаливый канал коррекций: файл изменён ПОЗЖЕ последнего журнального
/// факта агентской записи по этому пути — правил оператор. Сверка строго с
/// максимальной меткой по пути: иначе повторная агентская запись (t2 > t1)
/// для старого события t1 выглядела бы как «операторская правка».
fn generate_silent_corrections(conn: &rusqlite::Connection) -> Result<u32> {
    generate_silent_corrections_in(conn, snapshot_root().as_deref())
}

fn generate_silent_corrections_in(
    conn: &rusqlite::Connection,
    snapshot_root: Option<&Path>,
) -> Result<u32> {
    let events = proposals::recent_file_events(conn, FILE_EVENT_SCAN_LIMIT)?;
    // Последнее известное событие по каждому пути (events — по id, старые первыми).
    let mut latest: std::collections::HashMap<String, &proposals::FileEvent> =
        std::collections::HashMap::new();
    for event in &events {
        latest.insert(event.path.clone(), event);
    }
    let skew = chrono::Duration::from_std(OPERATOR_EDIT_SKEW).unwrap_or_default();
    let mut proposed = 0u32;
    for event in latest.values() {
        // Патевой фильтр: только характерные файлы личности — рабочие
        // артефакты не «уроки» (см. is_character_path).
        if !is_character_path(&event.path) {
            continue;
        }
        let path = Path::new(&event.path);
        if !path.is_absolute() || !path.exists() {
            continue;
        }
        let Ok(modified) = std::fs::metadata(path).and_then(|meta| meta.modified()) else {
            continue;
        };
        let Ok(written) = chrono::DateTime::parse_from_rfc3339(&event.created_at) else {
            continue;
        };
        let written = written.with_timezone(&chrono::Local);
        let event_secs = (written + skew).timestamp();
        let modified_secs = modified
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        if modified_secs <= event_secs {
            continue;
        }
        let turn = event.turn_id.clone().unwrap_or_default();
        // Агент — канонически из журнального факта (кто писал файл),
        // фолбэк — из пути воркспейса (agents/<alias>/...), чтобы оператор
        // видел, ЧЬЮ работу правит (живой фидбек 01.12: голый путь +
        // «silent channel» ни о чём не говорили). Слэши нормализуются:
        // Windows-пути смешивают разделители, иначе alias глотает хвост.
        let normalized_path = event.path.replace('\\', "/");
        let agent = event
            .agent
            .clone()
            .filter(|agent| !agent.is_empty())
            .or_else(|| {
                normalized_path
                    .split("agents/")
                    .nth(1)
                    .and_then(|rest| rest.split('/').next())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "unknown".to_string());
        // Диф «агентская версия → ваша версия» (снапшот снят при последней
        // агентской записи). Снапшота нет — пакет идёт без дифа.
        let diff = snapshot_root
            .and_then(|root| character_diff_in(root, &agent, &event.path))
            .map(|d| format!("  was:\n{d}\n"))
            .unwrap_or_default();
        let proposal = RatificationProposal::new(
            RatificationProposal::KIND_CORRECTION,
            format!(
                "You hand-edited {agent}'s file {path} after its turn {turn} — \
                 ratifying records your version as correct and the agent's \
                 version as a mistake it must not repeat.\n{diff}",
                path = event.path,
            ),
            RatificationProposal::PRIORITY_HIGHEST,
            proposals::source_hash(&["file-event-correction", &event.path, &turn]),
        );
        let mut proposal = proposal;
        proposal.agent = Some(agent);
        if proposals::propose(conn, &proposal)?.created {
            proposed += 1;
        }
    }
    Ok(proposed)
}

// ── Триггеры ─────────────────────────────────────────────────────────

/// Собрать пакет из кандидатов и подготовить доставку (общий код триггеров).
fn assemble_delivery(
    config: &Config,
    conn: &rusqlite::Connection,
    candidates: &[i64],
    min_packet: u32,
) -> Result<Option<PendingDelivery>> {
    if candidates.len() < min_packet as usize {
        return Ok(None);
    }
    let Some(packet) = proposals::assemble_packet(
        conn,
        &uuid::Uuid::new_v4().to_string(),
        candidates,
        config.memory.ratification.weekly_budget,
        config.memory.ratification.manifest_proposals_enabled,
    )?
    else {
        return Ok(None);
    };
    if let Some(delivery) = pending_for_packet(config, &packet) {
        return Ok(Some(delivery));
    }
    ::zeroclaw_log::record!(
        WARN,
        ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
            .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
            .with_attrs(::serde_json::json!({
                "transport": config.memory.ratification.principal_transport,
            })),
        "ratification delivery refused: transport not configured"
    );
    Ok(None)
}

/// Календарный триггер: pending старше packet_trigger_days, не реже раза
/// в сутки (state-file, паттерн hygiene).
fn calendar_due(config: &Config) -> bool {
    let state_path = config.data_dir.join(WORKER_STATE_FILE);
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let last: Option<String> = std::fs::read_to_string(&state_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|value| value["last_calendar_run"].as_str().map(str::to_string));
    if last.as_deref() == Some(today.as_str()) {
        return false;
    }
    // Мержим с существующим состоянием: delivery_attempts живут в том же
    // файле и не должны затираться календарной меткой.
    let mut state = load_delivery_attempts(config);
    state["last_calendar_run"] = serde_json::json!(today);
    if let Err(e) = std::fs::write(&state_path, state.to_string()) {
        ::zeroclaw_log::record!(
            DEBUG,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                .with_attrs(::serde_json::json!({"error": format!("{e}")})),
            "ratification worker state write failed"
        );
    }
    true
}

/// Синхронный прогон цикла worker'а: вся работа с БД (без await). Возвращает
/// подготовленные доставки. Две фазы: календарная (раз в сутки: затухание,
/// генераторы, пакет по созревшим) и событийная (каждый тик: чистые SELECT'ы
/// по неупакованным коррекциям и retry). Генераторы сознательно не каждый
/// тик: их входы растут медленно, а идемпотентные propose-попытки на каждом
/// тике жгут id AUTOINCREMENT впустую (конфликт source_hash жжёт id ещё до
/// отката INSERT'а).
pub(crate) fn worker_tick_sync(
    config: &Config,
    conn: &rusqlite::Connection,
) -> Result<Vec<PendingDelivery>> {
    let ratification = &config.memory.ratification;
    let mut pending = Vec::new();

    // Снимок недоставленных пакетов ДО сборки новых: retry касается только
    // пакетов прошлых тиков — иначе только что собранный пакет попадал бы
    // в список дважды (сборка + retry в том же тике).
    let retry_packets = proposals::undelivered_packets(conn)?;

    // Календарная фаза (state-file, паттерн hygiene).
    if calendar_due(config) {
        // Затухание-с-аудитом: старые без подписи (не коррекции) → expired.
        proposals::expire_stale(
            conn,
            ratification.packet_trigger_days,
            config.memory.debug_decisions,
        )?;
        // Генераторы.
        let _episodes = generate_expensive_episodes(conn)?;
        let _silent = generate_silent_corrections(conn)?;
        // Фидер графа знаний (9-5): accepted-исходы → узлы/рёбра. Момент —
        // self-review-пакет; ноль LLM. Гейт: knowledge.auto_capture (worker
        // и так живёт под memory.ratification.enabled).
        drain_graph_feeder(config, conn);
        // Пакет из предложений старше порога + накопившихся коррекций
        // (агрегация: одиночные/парные коррекции не мигрируют микро-пакетами
        // по событийному триггеру — они собираются здесь, суточной сводкой).
        let mut calendar_candidates =
            proposals::aged_pending(conn, ratification.packet_trigger_days)?;
        calendar_candidates.extend(proposals::unpacked_corrections(conn)?);
        calendar_candidates.sort_unstable();
        calendar_candidates.dedup();
        if let Some(delivery) =
            assemble_delivery(config, conn, &calendar_candidates, ratification.min_packet)?
        {
            pending.push(delivery);
        }
    }

    // Событийная фаза: коррекции без пакета → немедленная сборка, только
    // когда накопился осмысленный объём; иначе ждут календарной сводки.
    let corrections = proposals::unpacked_corrections(conn)?;
    if corrections.len() >= EVENT_DELIVERY_MIN_CORRECTIONS
        && let Some(delivery) = assemble_delivery(
            config,
            conn,
            &corrections,
            EVENT_DELIVERY_MIN_CORRECTIONS as u32,
        )?
    {
        pending.push(delivery);
    }

    // Retry: назначенные, но не доставленные пакеты прошлых тиков.
    for packet_id in retry_packets {
        if let Some(packet) = proposals::packet_by_id(conn, &packet_id)?
            && let Some(delivery) = pending_for_packet(config, &packet)
        {
            pending.push(delivery);
        }
    }
    Ok(pending)
}

/// Фидер графа знаний (9-5): accepted-исходы ратификации → узлы/рёбра
/// knowledge.db. Best-effort: любая ошибка (нет knowledge.db, занят файл,
/// ошибка drain) — WARN/DEBUG и пропуск; worker не падает. Метку дельты
/// продвигает только drain (внутри, за обработанные исходы).
fn drain_graph_feeder(config: &Config, brain: &rusqlite::Connection) {
    if !config.knowledge.auto_capture {
        return;
    }
    let graph = match zeroclaw_memory::knowledge_graph::KnowledgeGraph::new(
        &config.knowledge.resolved_db_path(),
        config.knowledge.max_nodes,
    ) {
        Ok(graph) => graph,
        Err(e) => {
            ::zeroclaw_log::record!(
                WARN,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                    .with_attrs(::serde_json::json!({"error": format!("{e}")})),
                "graph feeder: knowledge graph unavailable, skipping drain"
            );
            return;
        }
    };
    match zeroclaw_memory::graph_feeder::drain(
        brain,
        &graph,
        &config.data_dir,
        config.knowledge.max_nodes,
        config.knowledge.feeder_edges_enabled,
    ) {
        Ok(report) => {
            if report.nodes_added > 0
                || report.target_nodes_added > 0
                || report.targets_refused_cap > 0
                || report.refused_max_nodes > 0
            {
                ::zeroclaw_log::record!(
                    DEBUG,
                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                        .with_attrs(::serde_json::json!({
                            "nodes_added": report.nodes_added,
                            "target_nodes_added": report.target_nodes_added,
                            "edges_added": report.edges_added,
                            "duplicates_skipped": report.duplicates_skipped,
                            "targets_skipped": report.targets_skipped,
                            "targets_refused_cap": report.targets_refused_cap,
                            "refused_max_nodes": report.refused_max_nodes,
                        })),
                    "graph feeder drain completed"
                );
            }
        }
        Err(e) => {
            ::zeroclaw_log::record!(
                WARN,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                    .with_attrs(::serde_json::json!({"error": format!("{e}")})),
                "graph feeder drain failed"
            );
        }
    }
}

/// Рабочий компонент ratification-worker (daemon supervisor): календарный
/// триггер (packet_trigger_days) + событийный канал (коррекция → сборка).
pub async fn run_ratification_worker(
    config: Config,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<()> {
    let db = proposals::proposals_db_path(&config.data_dir);
    let deliver = production_sink(&config);
    let mut ticker = tokio::time::interval(WORKER_TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return Ok(()),
            _ = ticker.tick() => {}
        }
        if !db.exists() {
            continue;
        }
        // Синхронный тик на короткоживущем соединении; conn закрывается
        // до первого await.
        let pending = {
            let Ok(conn) = rusqlite::Connection::open(&db) else {
                continue;
            };
            if conn
                .busy_timeout(proposals::PROPOSALS_BUSY_TIMEOUT)
                .is_err()
            {
                continue;
            }
            match worker_tick_sync(&config, &conn) {
                Ok(pending) => pending,
                Err(e) => {
                    ::zeroclaw_log::record!(
                        DEBUG,
                        ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                            .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                            .with_attrs(::serde_json::json!({"error": format!("{e}")})),
                        "ratification worker tick failed"
                    );
                    continue;
                }
            }
        };
        flush_deliveries(&config, pending, &*deliver).await;
    }
}

/// Событийный триггер после консолидации turn'а (orchestrator): есть
/// неупакованные коррекции — немедленная попытка сборки, не дожидаясь тика
/// worker'а. Флаг выкл → мгновенный no-op.
pub async fn event_tick_after_consolidation(config: &Config) {
    let ratification = &config.memory.ratification;
    if !ratification.enabled {
        return;
    }
    let db = proposals::proposals_db_path(&config.data_dir);
    let Some(conn) = open_db(&db) else {
        return;
    };
    let Ok(corrections) = proposals::unpacked_corrections(&conn) else {
        return;
    };
    if corrections.len() < EVENT_DELIVERY_MIN_CORRECTIONS {
        return;
    }
    let Ok(Some(delivery)) = assemble_delivery(
        config,
        &conn,
        &corrections,
        EVENT_DELIVERY_MIN_CORRECTIONS as u32,
    ) else {
        return;
    };
    drop(conn);
    let deliver = production_sink(config);
    flush_deliveries(config, vec![delivery], &*deliver).await;
}

// ── Тесты ────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use zeroclaw_config::schema::{Config, MemoryConfig, MemoryRatificationConfig};

    fn ratification_on() -> MemoryRatificationConfig {
        MemoryRatificationConfig {
            enabled: true,
            principal: "operator-1".into(),
            ..MemoryRatificationConfig::default()
        }
    }

    fn config_with(tmp: &tempfile::TempDir, ratification: MemoryRatificationConfig) -> Config {
        let mut config = Config::default();
        config.data_dir = tmp.path().to_path_buf();
        config.memory = MemoryConfig {
            ratification,
            ..MemoryConfig::default()
        };
        config
    }

    fn db_conn(tmp: &tempfile::TempDir) -> rusqlite::Connection {
        // SqliteMemory прогоняет DDL (включая таблицы proposals).
        let mem = zeroclaw_memory::sqlite::SqliteMemory::new("test", tmp.path()).unwrap();
        drop(mem);
        let db = proposals::proposals_db_path(tmp.path());
        rusqlite::Connection::open(db).unwrap()
    }

    #[test]
    fn parse_signature_accepts_reject_forms() {
        let all = parse_signature("утверждаю").unwrap();
        assert!(all.accept);
        assert_eq!(all.items, None);

        let listed = parse_signature("утверждаю 1, 3").unwrap();
        assert!(listed.accept);
        assert_eq!(listed.items, Some(vec![1, 3]));

        let reject = parse_signature("отклоняю 2: устарело, деплой по вторникам").unwrap();
        assert!(!reject.accept);
        assert_eq!(reject.items, Some(vec![2]));
        assert_eq!(
            reject.reason.as_deref(),
            Some("устарело, деплой по вторникам")
        );

        let reject_all = parse_signature("отклоняю: весь пакет мимо").unwrap();
        assert!(!reject_all.accept);
        assert_eq!(reject_all.items, None);
    }

    #[test]
    fn parse_signature_tolerates_case_and_trailing_punctuation() {
        // Живой кейс 01.12: «Утверждаю.» с точкой уходило в обычный turn
        // вместо подписи на активный пакет.
        let capitalized = parse_signature("Утверждаю.").unwrap();
        assert!(capitalized.accept);
        assert_eq!(capitalized.items, None);

        let listed = parse_signature("Утверждаю 1, 3.").unwrap();
        assert!(listed.accept);
        assert_eq!(listed.items, Some(vec![1, 3]));

        let rejected = parse_signature("Отклоняю 2: устарело.").unwrap();
        assert!(!rejected.accept);
        assert_eq!(rejected.items, Some(vec![2]));
        assert_eq!(rejected.reason.as_deref(), Some("устарело."));
    }

    #[test]
    fn parse_signature_rejects_non_signatures() {
        assert!(parse_signature("привет, как дела").is_none());
        assert!(parse_signature("утверждаю, что это хорошая идея").is_none());
        assert!(parse_signature("").is_none());
        assert!(parse_signature("утверждаю ноль").is_none());
    }

    #[test]
    fn parse_signature_bilingual_vocabulary() {
        // Виза 01.12: «все варианты подтверждений», ru/en, регистр и
        // пунктуация игнорируются. Голые «да»/«нет»/«yes»/«no» сюда не
        // входят — только реплай-гейт (parse_bare_confirmation).
        for text in [
            "утверждаю",
            "Подтверждаю.",
            "approve",
            "Accept",
            "confirm.",
            "CONFIRMED!",
            "утверждаю оба",
            "Утверждаю все",
            "утверждаю всё.",
            "approve all",
            "Accept both!",
        ] {
            let sig = parse_signature(text).unwrap_or_else(|| panic!("{text:?} must parse"));
            assert!(sig.accept, "{text:?} accepts");
            assert_eq!(sig.items, None, "{text:?} accepts all");
        }

        for text in [
            "отклоняю",
            "Отклоняется.",
            "reject",
            "Decline.",
            "REFUSE!",
            "отклоняю все: пакет мимо",
            "reject all: not now",
        ] {
            let sig = parse_signature(text).unwrap_or_else(|| panic!("{text:?} must parse"));
            assert!(!sig.accept, "{text:?} rejects");
            assert_eq!(sig.items, None, "{text:?} rejects all");
        }

        // Позиции словами (ru/en) и вперемешку с цифрами.
        let words = parse_signature("утверждаю первое и третье").unwrap();
        assert!(words.accept);
        assert_eq!(words.items, Some(vec![1, 3]));
        let mixed = parse_signature("Approve 2nd, 4").unwrap();
        assert!(mixed.accept);
        assert_eq!(mixed.items, Some(vec![2, 4]));
        let en_words = parse_signature("approve first and third").unwrap();
        assert_eq!(en_words.items, Some(vec![1, 3]));

        // Отклонение с причиной на английском.
        let en_reject = parse_signature("Reject 1: outdated").unwrap();
        assert!(!en_reject.accept);
        assert_eq!(en_reject.items, Some(vec![1]));
        assert_eq!(en_reject.reason.as_deref(), Some("outdated"));

        // Дубликаты позиций схлопываются.
        let dup = parse_signature("утверждаю 1, первое").unwrap();
        assert_eq!(dup.items, Some(vec![1]));
    }

    #[test]
    fn parse_signature_menu_form() {
        // Меню: «один: да», «два — нет» (виза 01.12).
        let menu = parse_signature("1: да, 2: нет").unwrap();
        assert_eq!(menu.per_item, Some(vec![(1, true), (2, false)]));
        let words = parse_signature("один: да; два: нет").unwrap();
        assert_eq!(words.per_item, Some(vec![(1, true), (2, false)]));
        let dash = parse_signature("1 — yes, 2 — NO").unwrap();
        assert_eq!(dash.per_item, Some(vec![(1, true), (2, false)]));
        let joiner = parse_signature("1 и да, 2 и нет").unwrap();
        assert_eq!(joiner.per_item, Some(vec![(1, true), (2, false)]));
        // Однородное меню отражается и в uniform-флаге.
        let all_yes = parse_signature("1: да, 2: yes").unwrap();
        assert!(all_yes.accept);
        // Не-меню с двоеточием откатывается к глагольной форме.
        let verb = parse_signature("отклоняю 2: устарело").unwrap();
        assert!(!verb.accept);
        assert_eq!(verb.per_item, None);
        assert_eq!(verb.items, Some(vec![2]));
        // Мусор в сегменте — не подпись вообще.
        assert!(parse_signature("1: да, хорошо бы ещё").is_none());
        assert!(parse_signature("привет: как дела").is_none());
    }

    #[test]
    fn parse_signature_compact_bm_style() {
        // Компактная форма «на манер меню BMad» (виза 01.12): A1/R1 —
        // работает в любом канале, реплай не нужен (gateway, web-чат).
        let a1 = parse_signature("A1").unwrap();
        assert!(a1.accept);
        assert_eq!(a1.per_item, Some(vec![(1, true)]));
        let r2 = parse_signature("r2").unwrap();
        assert!(!r2.accept);
        assert_eq!(r2.per_item, Some(vec![(2, false)]));
        let mixed = parse_signature("a1 r2").unwrap();
        assert_eq!(mixed.per_item, Some(vec![(1, true), (2, false)]));
        let spaced = parse_signature("a 1 3").unwrap();
        assert_eq!(spaced.per_item, Some(vec![(1, true), (3, true)]));
        let colon = parse_signature("a:1 r:2").unwrap();
        assert_eq!(colon.per_item, Some(vec![(1, true), (2, false)]));
        // Не-формы: одинокая буква, мусор, разговорный текст.
        assert!(parse_signature("a").is_none());
        assert!(parse_signature("are you sure").is_none());
        assert!(parse_signature("r").is_none());
    }

    #[test]
    fn parse_bare_confirmation_only_via_reply_gate() {
        // Голые формы парсятся только отдельным входом...
        let yes = parse_bare_confirmation("Да.").unwrap();
        assert!(yes.accept);
        let no = parse_bare_confirmation("no").unwrap();
        assert!(!no.accept);
        // ...и не входят в свободный парсер.
        assert!(parse_signature("да").is_none());
        assert!(parse_signature("нет").is_none());
        assert!(parse_signature("yes").is_none());
        assert!(parse_signature("no").is_none());
    }

    #[test]
    fn intercept_bare_confirmation_requires_reply_to_bot() {
        // Без реплая голое «да» — обычный turn (None, не refusal).
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(&tmp, ratification_on());
        let conn = db_conn(&tmp);
        let a = RatificationProposal::new(
            "trend",
            "trend A",
            "normal",
            proposals::source_hash(&["t", "A-gate"]),
        );
        let id_a = proposals::propose(&conn, &a).unwrap().proposal_id;
        proposals::assemble_packet(&conn, "pkt-gate", &[id_a], 20, false)
            .unwrap()
            .unwrap();
        proposals::mark_delivered(&conn, "pkt-gate").unwrap();
        drop(conn);

        let free_standing = intercept_operator_signature(&config, "operator-1", None, "да", false);
        assert!(
            free_standing.is_none(),
            "голое «да» без реплая не консумируется подписантом"
        );
        let as_reply =
            intercept_operator_signature(&config, "operator-1", None, "да", true).unwrap();
        assert!(
            as_reply.contains("pkt-gate"),
            "реплай «да» на сообщение бота подписывает пакет: {as_reply}"
        );
        // Статус позиции реально accepted.
        let conn = db_conn(&tmp);
        let status: String = conn
            .query_row(
                "SELECT status FROM proposals WHERE packet_id = 'pkt-gate'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "accepted");
    }

    #[test]
    fn intercept_menu_form_applies_per_item_decisions() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(&tmp, ratification_on());
        let conn = db_conn(&tmp);
        let mk = |payload: &str, h: &str| {
            RatificationProposal::new("trend", payload, "normal", proposals::source_hash(&[h]))
        };
        let a = proposals::propose(&conn, &mk("trend A", "mA"))
            .unwrap()
            .proposal_id;
        let b = proposals::propose(&conn, &mk("trend B", "mB"))
            .unwrap()
            .proposal_id;
        proposals::assemble_packet(&conn, "pkt-menu", &[a, b], 20, false)
            .unwrap()
            .unwrap();
        proposals::mark_delivered(&conn, "pkt-menu").unwrap();
        drop(conn);

        let reply =
            intercept_operator_signature(&config, "operator-1", None, "1: да, 2: нет", false)
                .unwrap();
        assert!(
            reply.contains("pkt-menu"),
            "меню-подпись применяется: {reply}"
        );
        let conn = db_conn(&tmp);
        let statuses: Vec<(i64, String)> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id, status FROM proposals WHERE packet_id = 'pkt-menu' ORDER BY id",
                )
                .unwrap();
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert_eq!(statuses[0].1, "accepted");
        assert_eq!(statuses[1].1, "rejected");
    }

    #[test]
    fn intercept_disabled_is_noop() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(&tmp, MemoryRatificationConfig::default());
        assert_eq!(
            intercept_operator_signature(&config, "operator-1", None, "утверждаю", false),
            None
        );
    }

    #[test]
    fn intercept_non_principal_falls_through_to_normal_turn() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(&tmp, ratification_on());
        assert_eq!(
            intercept_operator_signature(&config, "someone-else", None, "утверждаю", false),
            None
        );
    }

    #[test]
    fn parse_signature_range_expands_positions() {
        // req-20261203-001: диапазон внутри одного пакета.
        let range = parse_signature("утверждаю 1-3").unwrap();
        assert!(range.accept);
        assert_eq!(range.items, Some(vec![1, 2, 3]));

        let en_dash = parse_signature("утверждаю 1–2").unwrap();
        assert_eq!(en_dash.items, Some(vec![1, 2]));

        // Перевёрнутый отрезок — мусор, а не «весь пакет» по недоразумению.
        assert!(parse_signature("утверждаю 3-1").is_none());
        // Смешение диапазона и позиций.
        let mixed = parse_signature("утверждаю 1-2, 5").unwrap();
        assert_eq!(mixed.items, Some(vec![1, 2, 5]));
    }

    /// Пакет из двух позиций, доставленный — общая фикстура команд обвязки.
    fn delivered_packet(tmp: &tempfile::TempDir, packet_id: &str) {
        let conn = db_conn(tmp);
        let mk = |payload: &str, h: &str| {
            RatificationProposal::new("trend", payload, "normal", proposals::source_hash(&[h]))
        };
        let a = proposals::propose(&conn, &mk("trend A", "cmd-A"))
            .unwrap()
            .proposal_id;
        let b = proposals::propose(&conn, &mk("trend B", "cmd-B"))
            .unwrap()
            .proposal_id;
        proposals::assemble_packet(&conn, packet_id, &[a, b], 20, false)
            .unwrap()
            .unwrap();
        proposals::mark_delivered(&conn, packet_id).unwrap();
    }

    #[test]
    fn intercept_broken_signature_gets_grammar_hint() {
        // req-20261203-001: попытка подписи с нарушенной грамматикой при
        // живом пакете — памятка, а не молчание.
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(&tmp, ratification_on());
        delivered_packet(&tmp, "pkt-hint");

        let hint = intercept_operator_signature(
            &config,
            "operator-1",
            None,
            "утверждаю оба с половиной",
            false,
        )
        .unwrap();
        assert!(
            hint.contains("утверждаю все"),
            "памятка несёт грамматику: {hint}"
        );
        // Пакет не тронут — памятка не подпись.
        let conn = db_conn(&tmp);
        let pending: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM proposals WHERE packet_id = 'pkt-hint' AND status = 'pending'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 2);
    }

    #[test]
    fn intercept_broken_signature_without_packet_stays_silent() {
        // Вне контекста подписи «утверждаю, что ...» — обычная речь.
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(&tmp, ratification_on());
        let _conn = db_conn(&tmp);
        assert_eq!(
            intercept_operator_signature(
                &config,
                "operator-1",
                None,
                "утверждаю оба с половиной",
                false
            ),
            None
        );
    }

    #[test]
    fn intercept_repeat_command_resends_packet() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(&tmp, ratification_on());
        delivered_packet(&tmp, "pkt-repeat");

        let reply =
            intercept_operator_signature(&config, "operator-1", None, "повтори пакет", false)
                .unwrap();
        assert!(
            reply.contains("pkt-repeat"),
            "переотправка несёт пакет: {reply}"
        );
    }

    #[test]
    fn intercept_list_command_shows_open_packets() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(&tmp, ratification_on());
        delivered_packet(&tmp, "pkt-list");

        let reply =
            intercept_operator_signature(&config, "operator-1", None, "список", false).unwrap();
        assert!(reply.contains("pkt-list"), "список называет пакет: {reply}");
        // Чужой «список» — не команда.
        assert_eq!(
            intercept_operator_signature(&config, "someone-else", None, "список", false),
            None
        );
    }

    #[test]
    fn intercept_without_active_packet_refuses() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(&tmp, ratification_on());
        let reply = intercept_operator_signature(&config, "operator-1", None, "утверждаю", false);
        let reply = reply.unwrap_or_default();
        assert!(
            !reply.is_empty(),
            "principal signature must get a refusal reply"
        );
    }

    #[test]
    fn intercept_principal_matches_platform_sender_id() {
        // Живой кейс 01.12 (telegram.demiurge): sender — display username
        // «ramrambaba», numeric id «5807828470» живёт в platform_sender_id,
        // principal назван id — сравнение только по sender ловило подпись
        // никогда, и она уходила в обычный turn.
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(
            &tmp,
            MemoryRatificationConfig {
                enabled: true,
                principal: "5807828470".into(),
                ..MemoryRatificationConfig::default()
            },
        );
        let reply = intercept_operator_signature(
            &config,
            "ramrambaba",
            Some("5807828470"),
            "утверждаю",
            false,
        );
        let reply = reply.unwrap_or_default();
        assert!(
            !reply.is_empty(),
            "principal named by numeric id must be matched via platform_sender_id"
        );
        // username, не совпадающий с principal, всё ещё чужой:
        let none =
            intercept_operator_signature(&config, "ramrambaba", Some("999"), "утверждаю", false);
        assert!(none.is_none(), "non-principal must not intercept the turn");
    }

    #[test]
    fn intercept_platform_sender_id_principal_full_cycle() {
        // Регрессия живого отказа 01.12: перехват по platform_sender_id
        // сработал, но в apply_signed уходил username, и сверка
        // signer «ramrambaba» != principal «5807828470» отказывала.
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(
            &tmp,
            MemoryRatificationConfig {
                enabled: true,
                principal: "5807828470".into(),
                ..MemoryRatificationConfig::default()
            },
        );
        let conn = db_conn(&tmp);
        let mut a = RatificationProposal::new(
            "trend",
            "trend A",
            "normal",
            proposals::source_hash(&["t", "A"]),
        );
        a.agent = Some("operator-1".into());
        let id_a = proposals::propose(&conn, &a).unwrap().proposal_id;
        let packet = proposals::assemble_packet(&conn, "pkt-id", &[id_a], 20, false)
            .unwrap()
            .unwrap();
        proposals::mark_delivered(&conn, "pkt-id").unwrap();
        drop(conn);

        let reply = intercept_operator_signature(
            &config,
            "ramrambaba",
            Some("5807828470"),
            "утверждаю",
            false,
        )
        .unwrap();
        assert!(
            reply.contains("pkt-id"),
            "reply names the accepted packet: {reply}"
        );
        assert!(
            !reply.to_lowercase().contains("refused"),
            "must not refuse a principal matched via platform_sender_id: {reply}"
        );
        let conn = db_conn(&tmp);
        let receipts: i64 = conn
            .query_row("SELECT COUNT(*) FROM ratification_receipts", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(receipts, 1, "receipt written for id-matched principal");
        let receipt_agent: Option<String> = conn
            .query_row("SELECT agent FROM ratification_receipts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            receipt_agent.as_deref(),
            Some("operator-1"),
            "receipt names the agent the ratification concerns"
        );
    }

    #[test]
    fn intercept_full_cycle_accept_and_partial_reject() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(&tmp, ratification_on());
        let conn = db_conn(&tmp);

        // Пакет из двух предложений, доставлен.
        let a = RatificationProposal::new(
            "trend",
            "trend A",
            "normal",
            proposals::source_hash(&["t", "A"]),
        );
        let b = RatificationProposal::new(
            "trend",
            "trend B",
            "normal",
            proposals::source_hash(&["t", "B"]),
        );
        let id_a = proposals::propose(&conn, &a).unwrap().proposal_id;
        let id_b = proposals::propose(&conn, &b).unwrap().proposal_id;
        let packet = proposals::assemble_packet(&conn, "pkt-1", &[id_a, id_b], 20, false)
            .unwrap()
            .unwrap();
        proposals::mark_delivered(&conn, "pkt-1").unwrap();
        drop(conn);

        // «утверждаю» от principal → всё принято, receipt есть.
        let reply =
            intercept_operator_signature(&config, "operator-1", None, "утверждаю", false).unwrap();
        assert!(reply.contains("pkt-1"), "reply names the packet: {reply}");
        let conn = db_conn(&tmp);
        let stats = proposals::counts(&conn).unwrap();
        assert_eq!(stats.accepted, 2);
        assert_eq!(proposals::receipts(&conn).unwrap().len(), 1);

        // Второй пакет, частичный отказ.
        let c = RatificationProposal::new(
            "trend",
            "trend C",
            "normal",
            proposals::source_hash(&["t", "C"]),
        );
        let d = RatificationProposal::new(
            "trend",
            "trend D",
            "normal",
            proposals::source_hash(&["t", "D"]),
        );
        let id_c = proposals::propose(&conn, &c).unwrap().proposal_id;
        let id_d = proposals::propose(&conn, &d).unwrap().proposal_id;
        let packet2 = proposals::assemble_packet(&conn, "pkt-2", &[id_c, id_d], 20, false)
            .unwrap()
            .unwrap();
        proposals::mark_delivered(&conn, "pkt-2").unwrap();
        drop(conn);

        let reply = intercept_operator_signature(
            &config,
            "operator-1",
            None,
            "отклоняю 2: не подтверждаю",
            false,
        )
        .unwrap();
        assert!(!reply.is_empty());
        let conn = db_conn(&tmp);
        let stats = proposals::counts(&conn).unwrap();
        // «отклоняю 2» — только позиция 2 в архив; позиция 1 остаётся pending
        // (спека: частичный отказ → остаток pending, авто-принятия нет).
        assert_eq!(stats.accepted, 2);
        assert_eq!(stats.rejected, 1);
        assert_eq!(stats.pending, 1);
        // Цепочка receipt'ов сходится.
        let chain = proposals::receipts(&conn).unwrap();
        assert_eq!(chain.len(), 2);
        assert!(proposals::verify_chain(&chain));
        let _ = packet;
        let _ = packet2;
    }

    #[test]
    fn resolve_delivery_target_dotted_and_alias() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = config_with(&tmp, ratification_on());
        config.memory.ratification.principal_transport = "telegram.work".into();
        assert_eq!(
            resolve_delivery_target(&config)
                .map(|(channel, target)| (channel, target.as_str().to_string())),
            Some(("telegram.work".to_string(), "operator-1".to_string())),
            "dotted transport resolves verbatim"
        );
        config.memory.ratification.principal_transport = "telegram".into();
        config.channels.telegram.clear();
        assert!(
            resolve_delivery_target(&config).is_none(),
            "bare transport without configured alias refuses delivery"
        );
        config.channels.telegram.insert(
            "work".into(),
            zeroclaw_config::schema::TelegramConfig::default(),
        );
        assert_eq!(
            resolve_delivery_target(&config).map(|(channel, _)| channel),
            Some("telegram.work".to_string())
        );
    }

    #[tokio::test]
    async fn worker_tick_aggregates_corrections_below_event_threshold() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = config_with(&tmp, ratification_on());
        config.memory.ratification.principal_transport = "telegram.work".into();
        // Календарная фаза уже отработала сегодня: иначе первый тик считается
        // календарным и честно собирает суточную сводку (на то она и сводка).
        let state = serde_json::json!({
            "last_calendar_run": chrono::Local::now().format("%Y-%m-%d").to_string()
        });
        std::fs::write(
            tmp.path().join(WORKER_STATE_FILE),
            serde_json::to_string(&state).unwrap(),
        )
        .unwrap();
        let conn = db_conn(&tmp);
        let corr = RatificationProposal::new(
            "correction",
            "operator correction",
            "highest",
            proposals::source_hash(&["c", "1"]),
        );
        proposals::propose(&conn, &corr).unwrap();

        // Агрегация: одиночная коррекция НЕ уходит немедленным микро-пакетом
        // (живой фидбек 01.12) — ждёт календарной суточной сводки.
        let delivered = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = recording_sink(delivered.clone());
        let pending = worker_tick_sync(&config, &conn).unwrap();
        assert!(
            pending.is_empty(),
            "single correction below event threshold must not be delivered immediately"
        );
        flush_deliveries(&config, pending, &*sink).await;
        assert!(
            delivered.lock().unwrap().is_empty(),
            "no delivery expected for a lone correction"
        );
    }

    #[tokio::test]
    async fn worker_tick_delivers_corrections_at_event_threshold() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = config_with(&tmp, ratification_on());
        config.memory.ratification.principal_transport = "telegram.work".into();
        let conn = db_conn(&tmp);
        for n in 1..=3 {
            let corr = RatificationProposal::new(
                "correction",
                format!("operator correction {n}"),
                "highest",
                proposals::source_hash(&["c", "batch", &n.to_string()]),
            );
            proposals::propose(&conn, &corr).unwrap();
        }

        // Три и больше коррекций — немедленный пакет (событийный триггер).
        let delivered = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = recording_sink(delivered.clone());
        let pending = worker_tick_sync(&config, &conn).unwrap();
        assert_eq!(
            pending.len(),
            1,
            "corrections at event threshold assemble into one packet"
        );
        flush_deliveries(&config, pending, &*sink).await;

        let texts = delivered.lock().unwrap();
        assert_eq!(texts.len(), 1, "correction packet delivered immediately");
        assert!(texts[0].contains("operator correction 3"));
        assert!(
            texts[0].contains("утверждаю"),
            "packet carries the sign instruction"
        );
        drop(texts);
        assert!(
            proposals::undelivered_packets(&conn).unwrap().is_empty(),
            "delivered packet must not be pending for retry"
        );
    }

    #[tokio::test]
    async fn worker_tick_delivery_failure_leaves_packet_pending_for_retry() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = config_with(&tmp, ratification_on());
        config.memory.ratification.principal_transport = "telegram.work".into();
        let conn = db_conn(&tmp);
        for n in 1..=3 {
            let corr = RatificationProposal::new(
                "correction",
                format!("operator correction {n}"),
                "highest",
                proposals::source_hash(&["c", "retry", &n.to_string()]),
            );
            proposals::propose(&conn, &corr).unwrap();
        }

        // Sink, который падает: пакет собран, но остаётся pending.
        let sink: std::sync::Arc<DeliverSink> = std::sync::Arc::new(
            |_: &str, _: &str, _: &str| -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<()>> + Send>,
            > { Box::pin(async { anyhow::bail!("synthetic delivery failure") }) },
        );
        let pending = worker_tick_sync(&config, &conn).unwrap();
        assert_eq!(pending.len(), 1);
        flush_deliveries(&config, pending, &*sink).await;

        assert_eq!(
            proposals::undelivered_packets(&conn).unwrap().len(),
            1,
            "failed delivery stays pending for scheduled retry"
        );
    }

    /// Режим delivery_mode="agent": пакет уходит в хук агентской доставки
    /// (а не в канальный sink), с брифом впереди; при успехе помечается
    /// delivered. Без зарегистрированного хука — падение обратно в sink.
    /// Оба сценария в одном тесте: глобальный RwLock хука не пережил бы
    /// параллельных тестов с подменой.
    #[tokio::test]
    async fn agent_delivery_mode_routes_through_hook_with_direct_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = config_with(&tmp, ratification_on());
        config.memory.ratification.principal_transport = "telegram.work".into();
        config.memory.ratification.delivery_mode = "agent".into();
        config.memory.ratification.delivery_agent = "demiurge".into();
        let conn = db_conn(&tmp);
        for n in 1..=3 {
            let corr = RatificationProposal::new(
                "correction",
                format!("operator correction {n}"),
                "highest",
                proposals::source_hash(&["c", "agent", &n.to_string()]),
            );
            proposals::propose(&conn, &corr).unwrap();
        }

        let hook_hits = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let hits = hook_hits.clone();
        set_agent_delivery_fn_for_tests(Some(Box::new(
            move |req: AgentDeliveryRequest| -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<()>> + Send>,
            > {
                hits.lock().unwrap().push(req.prompt);
                Box::pin(async { Ok(()) })
            },
        )));

        let sink_hits = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = recording_sink(sink_hits.clone());

        // Первый тик: агентская доставка, хук принял пакет.
        let pending = worker_tick_sync(&config, &conn).unwrap();
        assert_eq!(pending.len(), 1);
        assert!(
            pending[0].agent_alias.as_deref() == Some("demiurge"),
            "agent mode marks the delivery with the curator alias"
        );
        flush_deliveries(&config, pending, &*sink).await;
        {
            let hits = hook_hits.lock().unwrap();
            assert_eq!(hits.len(), 1, "packet routed to the agent delivery hook");
            assert!(
                hits[0].contains("operator correction 3"),
                "hook prompt carries the rendered packet"
            );
        }
        assert!(
            sink_hits.lock().unwrap().is_empty(),
            "agent mode must not double-deliver via the channel sink"
        );
        assert!(
            proposals::undelivered_packets(&conn).unwrap().is_empty(),
            "successful agent handoff marks the packet delivered"
        );

        // Второй пакет без хука: fallback в прямую канальную доставку.
        // agent_delivery_usable() требует зарегистрированный хук — без него
        // доставка метится прямой (agent_alias = None) и идёт в sink.
        set_agent_delivery_fn_for_tests(None);
        for n in 1..=3 {
            let corr = RatificationProposal::new(
                "correction",
                format!("fallback correction {n}"),
                "highest",
                proposals::source_hash(&["c", "fallback", &n.to_string()]),
            );
            proposals::propose(&conn, &corr).unwrap();
        }
        let pending = worker_tick_sync(&config, &conn).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].agent_alias, None,
            "without the registered hook the delivery falls back to direct"
        );
        flush_deliveries(&config, pending, &*sink).await;
        let sink_texts = sink_hits.lock().unwrap();
        assert_eq!(
            sink_texts.len(),
            1,
            "unregistered hook falls back to the direct channel sink"
        );
        assert!(
            sink_texts[0].contains("fallback correction 3"),
            "fallback text carries the packet"
        );
        set_agent_delivery_fn_for_tests(None);
    }

    /// В режиме agent канальный граммат-парсер подписей выключен: свободные
    /// ответы оператора агенту не должны матчиться подписью (живой артефакт
    /// 11.12: «отклоняю» из цитаты гасило чужую позицию).
    #[test]
    fn intercept_operator_signature_disabled_in_agent_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = config_with(&tmp, ratification_on());
        config.memory.ratification.delivery_mode = "agent".into();
        config.memory.ratification.delivery_agent = "demiurge".into();
        let conn = db_conn(&tmp);
        let corr = RatificationProposal::new(
            "correction",
            "operator correction",
            "highest",
            proposals::source_hash(&["c", "gate"]),
        );
        let id = proposals::propose(&conn, &corr).unwrap().proposal_id;
        proposals::assemble_packet(&conn, "pkt-gate", &[id], 20, false)
            .unwrap()
            .unwrap();
        proposals::mark_delivered(&conn, "pkt-gate").unwrap();

        let reply = intercept_operator_signature(
            &config,
            "operator-1",
            None,
            "утверждаю",
            false,
        );
        assert!(
            reply.is_none(),
            "agent mode: channel grammar parser must be off entirely"
        );

        // Контроль: в прямом режиме та же подпись работает.
        config.memory.ratification.delivery_mode = "direct".into();
        let reply = intercept_operator_signature(
            &config,
            "operator-1",
            None,
            "утверждаю",
            false,
        );
        assert!(
            reply.is_some_and(|r| r.contains("pkt-gate") || r.contains("Ratified")),
            "direct mode: grammar signature still signs"
        );
    }

    /// Спам-гард: упорно недоставляемый пакет после MAX_DELIVERY_ATTEMPTS
    /// уходит text-only (без маркеров вложений), после следующей неудачи —
    /// park (перестаёт слаться; позиции остаются pending).
    #[tokio::test]
    async fn spam_guard_strips_attachments_then_parks() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = config_with(&tmp, ratification_on());
        config.memory.ratification.principal_transport = "telegram.work".into();
        let conn = db_conn(&tmp);
        for n in 1..=3 {
            let corr = RatificationProposal::new(
                "correction",
                format!("[Document: photo_{n}.jpg] C:\\ws\\telegram_files\\photo_{n}.jpg\noperator correction {n}"),
                "highest",
                proposals::source_hash(&["c", "spam", &n.to_string()]),
            );
            proposals::propose(&conn, &corr).unwrap();
        }

        let sink_hits = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink: std::sync::Arc<DeliverSink> = {
            let sink_hits = sink_hits.clone();
            std::sync::Arc::new(
                move |_: &str, _: &str, text: &str| -> std::pin::Pin<
                    Box<dyn std::future::Future<Output = Result<()>> + Send>,
                > {
                    sink_hits.lock().unwrap().push(text.to_string());
                    Box::pin(async { anyhow::bail!("permanent delivery failure") })
                },
            )
        };

        for attempt in 1..=(MAX_DELIVERY_ATTEMPTS + 1) {
            let pending = worker_tick_sync(&config, &conn).unwrap();
            assert_eq!(pending.len(), 1, "packet {attempt} still undelivered");
            flush_deliveries(&config, pending, &*sink).await;
        }

        let texts = sink_hits.lock().unwrap();
        assert_eq!(
            texts.len(),
            MAX_DELIVERY_ATTEMPTS as usize,
            "parked packet stops being sent after the cap"
        );
        let last = &texts[texts.len() - 1];
        assert!(
            !last.contains("[Document:"),
            "text-only fallback strips attachment markers: {last}"
        );
        assert!(
            last.contains("photo_3.jpg"),
            "fallback keeps the file name readable: {last}"
        );
        drop(texts);
        assert!(
            proposals::undelivered_packets(&conn).unwrap().is_empty(),
            "parked packet is marked delivered (positions stay pending)"
        );
        let status: String = conn
            .query_row(
                "SELECT status FROM proposals WHERE packet_id = ?1",
                rusqlite::params![texts_packet_id(&conn).unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, "pending", "parked positions await a later packet");
    }

    fn texts_packet_id(conn: &rusqlite::Connection) -> Result<String> {
        conn.query_row(
            "SELECT DISTINCT packet_id FROM proposals WHERE packet_id IS NOT NULL LIMIT 1",
            [],
            |r| r.get(0),
        )
        .map_err(Into::into)
    }

    /// Teacher-correction (12.12): гейты. Учитель + маркер + reply-контекст —
    /// кандидат; не-учитель / маркер только в цитате / без reply-контекста /
    /// ratification выключен — нет.
    #[test]
    fn teacher_correction_gates() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = config_with(&tmp, ratification_on());
        config.agents.insert(
            "worker".to_string(),
            zeroclaw_config::schema::AliasedAgentConfig {
                enabled: true,
                teachers: vec!["teacher-1".to_string()],
                ..zeroclaw_config::schema::AliasedAgentConfig::default()
            },
        );

        let hit = "это не так, считай сумму с НДС";
        assert!(
            is_teacher_correction(&config, "worker", "teacher-1", None, hit, true),
            "teacher + marker + reply to bot"
        );
        assert!(
            !is_teacher_correction(&config, "worker", "teacher-1", None, hit, false),
            "standalone message with marker: no reply, no quote — NOT a correction"
        );
        assert!(
            !is_teacher_correction(&config, "worker", "someone", None, hit, true),
            "non-teacher never corrects"
        );
        let quoted = "> @worker_bot:\n> вы сказали X\n\nне так, делай Y";
        assert!(
            is_teacher_correction(&config, "worker", "teacher-1", None, quoted, false),
            "quote of the bot counts as reply context"
        );
        let marker_in_quote = "> @user:\n> всё не так\n\nсогласен, принято";
        assert!(
            !is_teacher_correction(&config, "worker", "teacher-1", None, marker_in_quote, false),
            "marker inside the quote is not a correction"
        );
        assert!(
            is_teacher_correction(&config, "worker", "x", Some("teacher-1"), hit, true),
            "platform sender id matches the teacher entry"
        );

        config.memory.ratification.enabled = false;
        assert!(
            !is_teacher_correction(&config, "worker", "teacher-1", None, hit, true),
            "ratification disabled — no corrections at all"
        );
    }

    /// Teacher-correction: apply пишет компактную строку в corrections.md
    /// (с заголовком при первом создании) + accepted-запись в proposals;
    /// повтор той же коррекции идемпотентен — строка не дублируется.
    #[tokio::test]
    async fn apply_teacher_correction_file_and_audit() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(&tmp, ratification_on());
        let conn = db_conn(&tmp);
        drop(conn);
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        let first = apply_teacher_correction(
            &config,
            "worker",
            &ws,
            "> @worker_bot:\n> вы сказали X\n\nэто не так, считай сумму с НДС",
        )
        .unwrap();
        assert!(first, "first correction is newly recorded");

        let text = std::fs::read_to_string(ws.join(CORRECTIONS_FILE)).unwrap();
        assert!(text.starts_with('#'), "header comment present: {text}");
        assert!(
            text.contains("это не так, считай сумму с НДС"),
            "compact rule line present: {text}"
        );
        assert!(!text.contains('>'), "quote lines stripped from the rule: {text}");

        let conn = rusqlite::Connection::open(proposals::proposals_db_path(tmp.path())).unwrap();
        let (status, agent, kind): (String, Option<String>, String) = conn
            .query_row(
                "SELECT status, agent, kind FROM proposals",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(status, "accepted");
        assert_eq!(agent.as_deref(), Some("worker"));
        assert_eq!(kind, "correction");
        drop(conn);

        let second = apply_teacher_correction(
            &config,
            "worker",
            &ws,
            "это не так, считай сумму с НДС",
        )
        .unwrap();
        assert!(!second, "same correction is not recorded twice");
        let text = std::fs::read_to_string(ws.join(CORRECTIONS_FILE)).unwrap();
        assert_eq!(
            text.matches("это не так, считай сумму с НДС").count(),
            1,
            "no duplicate rule line: {text}"
        );
    }

    #[tokio::test]
    async fn worker_tick_calendar_phase_drains_graph_feeder() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = config_with(&tmp, ratification_on());
        config.knowledge.enabled = true;
        config.knowledge.auto_capture = true;
        config.knowledge.db_path = tmp.path().join("knowledge.db").display().to_string();
        let conn = db_conn(&tmp);

        // Один accepted-исход: proposal → пакет → доставка → подпись.
        let outcome = RatificationProposal::new(
            "trend",
            "deploys drift to Tuesdays",
            "normal",
            proposals::source_hash(&["g", "1"]),
        );
        let id = proposals::propose(&conn, &outcome).unwrap().proposal_id;
        let packet = proposals::assemble_packet(&conn, "pkt-g", &[id], 20, false)
            .unwrap()
            .unwrap();
        proposals::mark_delivered(&conn, "pkt-g").unwrap();
        proposals::apply_signed(
            &conn,
            &config.memory.ratification,
            &packet,
            "operator-1",
            &[],
            None,
            None,
            false,
        )
        .unwrap();

        let pending = worker_tick_sync(&config, &conn).unwrap();
        assert!(pending.is_empty(), "no deliveries without transport");

        // Фидер отработал в календарной фазе: узел в графе, метка продвинута.
        let graph = zeroclaw_memory::knowledge_graph::KnowledgeGraph::new(
            &config.knowledge.resolved_db_path(),
            config.knowledge.max_nodes,
        )
        .unwrap();
        let stats = graph.stats().unwrap();
        assert_eq!(stats.total_nodes, 1, "accepted outcome must feed one node");
        assert_eq!(
            zeroclaw_memory::graph_feeder::stats_at(tmp.path()).last_id,
            id,
            "feeder watermark advanced past the accepted outcome"
        );
    }

    #[tokio::test]
    async fn worker_tick_skips_feeder_when_auto_capture_off() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(&tmp, ratification_on());
        // auto_capture выключен (дефолт): фидер молчит даже с accepted.
        let conn = db_conn(&tmp);
        let outcome = RatificationProposal::new(
            "trend",
            "some ratified fact",
            "normal",
            proposals::source_hash(&["g", "off"]),
        );
        let id = proposals::propose(&conn, &outcome).unwrap().proposal_id;
        let packet = proposals::assemble_packet(&conn, "pkt-go", &[id], 20, false)
            .unwrap()
            .unwrap();
        proposals::mark_delivered(&conn, "pkt-go").unwrap();
        proposals::apply_signed(
            &conn,
            &config.memory.ratification,
            &packet,
            "operator-1",
            &[],
            None,
            None,
            false,
        )
        .unwrap();

        let _ = worker_tick_sync(&config, &conn).unwrap();
        let db = tmp.path().join("knowledge.db");
        assert!(
            !db.exists(),
            "feeder state/db must not appear with auto_capture off"
        );
    }

    #[test]
    fn delivery_includes_graph_mirror_context_for_revision_packet() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = config_with(&tmp, ratification_on());
        config.memory.ratification.principal_transport = "telegram.work".into();
        config.knowledge.auto_capture = true;
        config.knowledge.db_path = tmp.path().join("knowledge.db").display().to_string();

        // Узел графа, резолвленный из target'а revision-операции.
        let graph = zeroclaw_memory::knowledge_graph::KnowledgeGraph::new(
            &config.knowledge.resolved_db_path(),
            config.knowledge.max_nodes,
        )
        .unwrap();
        let node_id = graph
            .add_node_feed(
                zeroclaw_memory::knowledge_graph::NodeType::Lesson,
                "deploys happen on Mondays",
                "old ratified fact",
                &["ratified".to_string()],
                Some("operator-1"),
                "mirror-test-hash",
            )
            .unwrap()
            .unwrap();
        graph
            .add_provenance(&node_id, "memory", "core_target")
            .unwrap();

        let packet = Packet {
            packet_id: "pkt-mirror".into(),
            items: vec![proposals::PacketItem {
                proposal_id: 7,
                position: 1,
                kind: "revision".into(),
                // Payload — строгий JSON revision-операций (массив, форма apply_signed).
                payload: serde_json::json!([{
                    "action": "supersede",
                    "target": "core_target",
                    "content": "deploys happen on Tuesdays",
                    "rationale": "two fresh episodes contradict Monday",
                    "refs": ["daily_x"],
                }])
                .to_string(),
                priority: "normal".into(),
                agent: None,
            }],
            throttled: 0,
        };
        let delivery = pending_for_packet(&config, &packet)
            .expect("dotted transport resolves without aliases");
        let header = crate::i18n::get_required_cli_string("cli-ratification-graph-mirror-header");
        assert!(
            delivery.text.contains(&header),
            "revision packet must carry the touched subgraph, got:\n{}",
            delivery.text
        );
        assert!(
            delivery.text.contains("deploys happen on Mondays"),
            "mirror must name the affected node"
        );
    }

    #[test]
    fn delivery_omits_graph_mirror_context_when_auto_capture_off() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = config_with(&tmp, ratification_on());
        config.memory.ratification.principal_transport = "telegram.work".into();
        // auto_capture выключен (дефолт): байт-в-байт — секции зеркала нет,
        // knowledge.db не создаётся.
        config.knowledge.db_path = tmp.path().join("knowledge.db").display().to_string();
        let packet = Packet {
            packet_id: "pkt-mirror-off".into(),
            items: vec![proposals::PacketItem {
                proposal_id: 7,
                position: 1,
                kind: "revision".into(),
                payload: serde_json::json!([{
                    "action": "supersede",
                    "target": "core_target",
                    "content": "v2",
                    "rationale": "r",
                    "refs": [],
                }])
                .to_string(),
                priority: "normal".into(),
                agent: None,
            }],
            throttled: 0,
        };
        let delivery = pending_for_packet(&config, &packet)
            .expect("dotted transport resolves without aliases");
        let header = crate::i18n::get_required_cli_string("cli-ratification-graph-mirror-header");
        assert!(
            !delivery.text.contains(&header),
            "mirror section must be absent with auto_capture off"
        );
        assert!(!tmp.path().join("knowledge.db").exists());
    }

    #[tokio::test]
    async fn worker_tick_empty_queue_assigns_no_packets() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config_with(&tmp, ratification_on());
        let conn = db_conn(&tmp);
        let delivered = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = recording_sink(delivered.clone());
        let pending = worker_tick_sync(&config, &conn).unwrap();
        assert!(pending.is_empty(), "no packets without candidates");
        flush_deliveries(&config, pending, &*sink).await;
        assert!(
            delivered.lock().unwrap().is_empty(),
            "empty calendar packet must not be delivered"
        );
    }

    fn recording_sink(
        hit: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) -> std::sync::Arc<DeliverSink> {
        std::sync::Arc::new(
            move |_: &str, _: &str, text: &str| -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<()>> + Send>,
            > {
                let hit = hit.clone();
                let text = text.to_string();
                Box::pin(async move {
                    hit.lock().unwrap().push(text);
                    Ok(())
                })
            },
        )
    }

    #[test]
    fn render_packet_lists_items_with_sign_instruction() {
        let packet = Packet {
            packet_id: "pkt-render".into(),
            items: vec![
                proposals::PacketItem {
                    proposal_id: 1,
                    position: 1,
                    kind: "trend".into(),
                    payload: "deploys drift to Mondays".into(),
                    priority: "normal".into(),
                    agent: None,
                },
                proposals::PacketItem {
                    proposal_id: 2,
                    position: 2,
                    kind: "correction".into(),
                    payload: "Operator correction: неправильно".into(),
                    priority: "highest".into(),
                    agent: Some("gpu_counsel".into()),
                },
            ],
            throttled: 1,
        };
        let text = render_packet(&packet);
        assert!(text.contains("pkt-render"));
        assert!(text.contains("1. [trend] deploys drift to Mondays"));
        assert!(
            text.contains("2. [correction] [gpu_counsel] Operator correction: неправильно"),
            "item line carries agent attribution: {text}"
        );
        // Легенда и outro локализуются (disk-locale): ассерты нейтральны к
        // языку — виды позиций и маркеры списка — данные, не перевод.
        for kind in ["correction", "revision", "contradiction", "expensive_episode", "trend"] {
            assert!(
                text.contains(kind),
                "kind legend lists `{kind}`: {text}"
            );
        }
        assert!(text.contains('•'), "legend bullets present");
        assert!(text.contains("утверждаю"), "sign instruction present");
        // Throttled-строка локализуема (en "…budget: 1 proposal(s)", ru
        // «…бюджетом: 1 предложений») — общий нейтральный признак: счётчик
        // после двоеточия; в этом рендере других «: 1» нет.
        assert!(
            text.contains(": 1"),
            "throttled report line present: {text}"
        );
    }

    #[test]
    fn render_packet_revision_payload_is_human_readable() {
        // Живой фидбек 01.12: revision-позиция рендерилась сырым JSON.
        let payload = serde_json::json!([{
            "action": "archive",
            "target": "core_f543d467",
            "content": "Запись-дубликат, поглощена объединённой версией",
            "rationale": "Уникального факта не осталось",
            "refs": [],
        }])
        .to_string();
        let packet = Packet {
            packet_id: "pkt-rev".into(),
            items: vec![proposals::PacketItem {
                proposal_id: 7,
                position: 1,
                kind: "revision".into(),
                payload,
                priority: "normal".into(),
                agent: Some("gpu_counsel".into()),
            }],
            throttled: 0,
        };
        let text = render_packet(&packet);
        assert!(
            text.contains("[gpu_counsel] archive core_f543d467"),
            "action+target readable: {text}"
        );
        assert!(
            text.contains("→ Запись-дубликат, поглощена объединённой версией"),
            "content on its own line: {text}"
        );
        assert!(
            text.contains("обоснование: Уникального факта не осталось"),
            "rationale readable: {text}"
        );
        assert!(!text.contains("\\\""), "no raw JSON escapes: {text}");
    }

    #[tokio::test]
    async fn worker_tick_silent_correction_from_file_event() {
        let tmp = tempfile::tempdir().unwrap();
        let conn = db_conn(&tmp);

        // Файл, изменённый ПОСЛЕ журнальной метки агентской записи. Алиас —
        // свежий («новый агент»: заведение нового агента не требует никакой
        // дополнительной настройки ратификации, атрибуция идёт из журнала).
        let file_path = tmp.path().join("SOUL.md");
        std::fs::write(&file_path, "agent version").unwrap();
        proposals::record_file_event(
            &conn,
            file_path.to_string_lossy().as_ref(),
            Some("brand_new_agent"),
            Some("turn-1"),
        )
        .unwrap();
        // mtime новее метки события → «операторская» правка (правка ПОСЛЕ
        // агентской записи; filetime допускает будущее время).
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        filetime::set_file_mtime(&file_path, filetime::FileTime::from_system_time(future)).unwrap();

        let stats_before = proposals::counts(&conn).unwrap();
        let proposed = generate_silent_corrections(&conn).unwrap();
        assert_eq!(proposed, 1);
        let _ = stats_before;
        let stats = proposals::counts(&conn).unwrap();
        assert_eq!(stats.pending, 1);
        let kind: String = conn
            .query_row("SELECT kind FROM proposals", [], |row| row.get(0))
            .unwrap();
        assert_eq!(kind, "correction");
        let agent: Option<String> = conn
            .query_row("SELECT agent FROM proposals", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            agent.as_deref(),
            Some("brand_new_agent"),
            "коррекция атрибутирована агенту из журнального факта"
        );
    }

    #[test]
    fn silent_correction_filters_non_character_paths() {
        // Живой фидбек 01.12: правки рабочих артефактов (КП, скрипты,
        // deals/) и правки по поручению оператора — НЕ уроки агента,
        // детектор их игнорирует.
        let tmp = tempfile::tempdir().unwrap();
        let conn = db_conn(&tmp);

        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        for path in [
            tmp.path().join("deals/h200-pool/KP_Hamilton_rev2.md"),
            tmp.path().join("deals/h200-pool/build_rtm_kp.py"),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "operator fix").unwrap();
            proposals::record_file_event(
                &conn,
                path.to_string_lossy().as_ref(),
                Some("agent-a"),
                Some("turn-1"),
            )
            .unwrap();
            filetime::set_file_mtime(&path, filetime::FileTime::from_system_time(future)).unwrap();
        }

        let proposed = generate_silent_corrections(&conn).unwrap();
        assert_eq!(
            proposed, 0,
            "work artifacts must not become correction proposals"
        );
    }

    #[test]
    fn silent_correction_keeps_character_paths() {
        // Характерный файл личности — правка оператора по-прежнему урок.
        let tmp = tempfile::tempdir().unwrap();
        let conn = db_conn(&tmp);

        let soul = tmp.path().join("SOUL.md");
        std::fs::write(&soul, "agent v1").unwrap();
        proposals::record_file_event(
            &conn,
            soul.to_string_lossy().as_ref(),
            Some("agent-a"),
            Some("turn-1"),
        )
        .unwrap();
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        filetime::set_file_mtime(&soul, filetime::FileTime::from_system_time(future)).unwrap();

        let proposed = generate_silent_corrections(&conn).unwrap();
        assert_eq!(proposed, 1, "character file edit must stay a lesson");
    }

    #[test]
    fn silent_correction_payload_carries_was_now_diff() {
        // Диф «было → стало» в proposal: снапшот снят при агентской записи,
        // операторская правка детектируется, payload показывает обе версии.
        let tmp = tempfile::tempdir().unwrap();
        let snapshot_root = tmp.path().join("character_snapshots");

        let agent_dir = tmp.path().join("agents/gpu_counsel");
        std::fs::create_dir_all(&agent_dir).unwrap();
        let soul = agent_dir.join("SOUL.md");
        std::fs::write(&soul, "line one\nline two\nline three").unwrap();
        snapshot_character_file_with_root(
            &snapshot_root,
            soul.to_string_lossy().as_ref(),
            Some("gpu_counsel"),
        );

        // Оператор правит середину файла.
        std::thread::sleep(std::time::Duration::from_millis(60));
        std::fs::write(&soul, "line one\nline TWO (fixed by operator)\nline three").unwrap();

        let conn = db_conn(&tmp);
        proposals::record_file_event(
            &conn,
            soul.to_string_lossy().as_ref(),
            Some("gpu_counsel"),
            Some("turn-1"),
        )
        .unwrap();
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        filetime::set_file_mtime(&soul, filetime::FileTime::from_system_time(future)).unwrap();

        let proposed = generate_silent_corrections_in(&conn, Some(&snapshot_root)).unwrap();
        assert_eq!(proposed, 1);
        let payload: String = conn
            .query_row("SELECT payload FROM proposals", [], |row| row.get(0))
            .unwrap();
        assert!(
            payload.contains("- line two"),
            "old version line in diff: {payload}"
        );
        assert!(
            payload.contains("+ line TWO (fixed by operator)"),
            "new version line in diff: {payload}"
        );
    }

    #[tokio::test]
    async fn silent_correction_ignores_repeated_agent_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let conn = db_conn(&tmp);

        let file_path = tmp.path().join("SOUL.md");
        std::fs::write(&file_path, "agent v1").unwrap();
        proposals::record_file_event(
            &conn,
            file_path.to_string_lossy().as_ref(),
            Some("agent-a"),
            Some("turn-1"),
        )
        .unwrap();
        // Вторая агентская запись: mtime обновился, но это НЕ правка оператора.
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(&file_path, "agent v2").unwrap();
        proposals::record_file_event(
            &conn,
            file_path.to_string_lossy().as_ref(),
            Some("agent-a"),
            Some("turn-2"),
        )
        .unwrap();

        let proposed = generate_silent_corrections(&conn).unwrap();
        assert_eq!(
            proposed, 0,
            "repeated agent writes must not look like operator edits"
        );
    }

    #[test]
    fn journal_agent_file_write_without_registration_is_noop() {
        // Без регистрации (фича выкл) — no-op, файл не создаётся.
        journal_agent_file_write("some/path.md", "turn-x", Some("a"));
    }

    #[test]
    fn journal_agent_file_write_call_gates_on_name_and_path() {
        // Без регистрации (фича выкл) любая ветка гейтинга — no-op;
        // не-строковый/отсутствующий path не паникует.
        journal_agent_file_write_call("file_write", &serde_json::json!({}), "turn-x", Some("a"));
        journal_agent_file_write_call(
            "shell",
            &serde_json::json!({"path": "x.md"}),
            "turn-x",
            None,
        );
        journal_agent_file_write_call(
            "file_write",
            &serde_json::json!({"path": 42}),
            "turn-x",
            None,
        );
    }
}
