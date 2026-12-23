//! QA-reflection как content-конвенция (AD-3): семантика живёт в формате
//! записи и custom-категории `qa-reflection`, не в расширениях ABI.
//! Формат — наследие сторей 9-25: Q/A-пара с проспективными полями
//! `predicted` (прогноз до проверки) и `observed` (наблюдение при ревью).

/// Имя custom-категории для QA-reflection записей.
pub const QA_CATEGORY: &str = "qa-reflection";

/// Распарсенная QA-reflection запись.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QaReflection {
    pub question: String,
    pub answer: String,
    /// Проспективный прогноз (может отсутствовать до накопления опыта).
    pub predicted: Option<String>,
    /// Наблюдение, зафиксированное при проверке реальностью.
    pub observed: Option<String>,
}

/// Сериализация в content-конвенцию. Поля однострочные; порядок фиксирован
/// (Q, A, predicted, observed); отсутствующие опциональные поля опускаются.
pub fn format_qa_reflection(record: &QaReflection) -> String {
    let mut lines = vec![
        format!("Q: {}", record.question),
        format!("A: {}", record.answer),
    ];
    if let Some(predicted) = &record.predicted {
        lines.push(format!("predicted: {predicted}"));
    }
    if let Some(observed) = &record.observed {
        lines.push(format!("observed: {observed}"));
    }
    lines.join("\n")
}

/// Разбор content-конвенции. Принимает только строгую форму: первая строка
/// `Q:`, вторая `A:`, далее опциональные `predicted:`/`observed:` в любом
/// порядке. Любое отклонение — `None` (запись просто не QA-reflection).
pub fn parse_qa_reflection(content: &str) -> Option<QaReflection> {
    let mut lines = content.lines();
    let question = lines.next()?.strip_prefix("Q: ")?.to_string();
    let answer = lines.next()?.strip_prefix("A: ")?.to_string();
    if question.is_empty() || answer.is_empty() {
        return None;
    }
    let mut predicted = None;
    let mut observed = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some(value) = line.strip_prefix("predicted: ") {
            predicted = Some(value.to_string());
            continue;
        }
        let value = line.strip_prefix("observed: ")?;
        observed = Some(value.to_string());
    }
    Some(QaReflection {
        question,
        answer,
        predicted,
        observed,
    })
}

/// `true`, если content читается как QA-reflection (для маршрутизации
/// custom-категории на ingress без доверия к подсказкам записывающего).
pub fn is_qa_reflection(content: &str) -> bool {
    parse_qa_reflection(content).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_qa_round_trip() {
        let record = QaReflection {
            question: "ИНН ООО Ромашка?".to_string(),
            answer: "7700000000".to_string(),
            predicted: None,
            observed: None,
        };
        let text = format_qa_reflection(&record);
        assert_eq!(parse_qa_reflection(&text), Some(record));
    }

    #[test]
    fn prospective_fields_round_trip() {
        let record = QaReflection {
            question: "Срок ответа ФНС?".to_string(),
            answer: "30 дней".to_string(),
            predicted: Some("запрос уйдёт за 5 дней".to_string()),
            observed: Some("ушёл за 12 дней, прогноз неверен".to_string()),
        };
        let text = format_qa_reflection(&record);
        assert_eq!(parse_qa_reflection(&text), Some(record));
        assert!(text.lines().count() == 4);
    }

    #[test]
    fn predicted_without_observed_is_valid() {
        let text = "Q: Что скажет клиент?\nA: Примет правки\npredicted: примет сразу";
        let parsed = parse_qa_reflection(text).expect("prospective-only parses");
        assert_eq!(parsed.predicted.as_deref(), Some("примет сразу"));
        assert_eq!(parsed.observed, None);
    }

    #[test]
    fn non_qa_content_is_rejected() {
        for bad in [
            "",
            "просто текст",
            "Q: без ответа",
            "A: ответ раньше вопроса\nQ: вопрос",
            "Q: вопрос\nA: ответ\nстрока-мусор",
            "Q: \nA: x",
        ] {
            assert!(!is_qa_reflection(bad), "{bad:?} must not parse");
        }
    }
}
