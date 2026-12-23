//! Конфиг эмбеддинга: выбор модели — `[config_schema]` пакина (AD-7),
//! уникальный на инстанс. Доставка значений в гостя — через WASI-env
//! (`std::env`); хост memory-world сегодня env не инжектит и wasi:http не
//! линкует (см. deferred-work.md), поэтому движок fail-closed: без конфига
//! или без egress поверхность векторный retrieval выключен, выдача
//! keyword-only — с одним честным warn в host log, не молча.

/// WASI-env имя endpoint'а эмбеддинга (OpenAI-compatible).
pub const ENV_ENDPOINT: &str = "ZEROCLAW_MEMORY_V2_EMBEDDING_ENDPOINT";
/// WASI-env имя модели эмбеддинга.
pub const ENV_MODEL: &str = "ZEROCLAW_MEMORY_V2_EMBEDDING_MODEL";
/// WASI-env имя переменной, содержащей API-ключ.
pub const ENV_API_KEY_ENV: &str = "ZEROCLAW_MEMORY_V2_EMBEDDING_API_KEY_ENV";

/// Резолвленный конфиг эмбеддинга (все значения непустые).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingConfig {
    pub endpoint: String,
    pub model: String,
    pub api_key_env: Option<String>,
}

/// Эффективный режим retrieval. Сегодня векторный ранг недостижим в любом
/// случае (memory-world не линкует wasi:http), поэтому режим всегда
/// keyword-only, а `reason` — честное объяснение для host log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbeddingState {
    /// Конфиг задан, но egress-импорт не прилинкован хостом: векторный
    /// retrieval выключен до host-работы; keyword-only.
    EgressUnavailable(EmbeddingConfig),
    /// Конфиг не задан (или неполный): vector retrieval выключен; keyword-only.
    NotConfigured(&'static str),
}

impl EmbeddingState {
    /// Текст одноразового warn для host logging. Стабильный, читаемый,
    /// не молчаливый — оператор видит, почему выдача keyword-only.
    pub fn warn_message(&self) -> String {
        match self {
            Self::EgressUnavailable(config) => format!(
                "memory-v2: embedding configured (endpoint {endpoint}, model {model}) but \
                 wasi:http egress is not linked for the memory world; vector retrieval \
                 disabled, keyword-only until the host lands it",
                endpoint = config.endpoint,
                model = config.model,
            ),
            Self::NotConfigured(reason) => format!(
                "memory-v2: embedding not configured ({reason}); vector retrieval disabled, \
                 keyword-only"
            ),
        }
    }
}

/// Загрузка конфига из произвольного источника переменных. На wasm —
/// `std::env::var`; в тестах — замыкание. Fail-closed: неполный конфиг
/// трактуется как отсутствующий, с причиной.
pub fn load(get: impl Fn(&str) -> Option<String>) -> EmbeddingState {
    let endpoint = get(ENV_ENDPOINT).filter(|value| !value.trim().is_empty());
    let model = get(ENV_MODEL).filter(|value| !value.trim().is_empty());
    match (endpoint, model) {
        (Some(endpoint), Some(model)) => {
            let api_key_env = get(ENV_API_KEY_ENV).filter(|value| !value.trim().is_empty());
            EmbeddingState::EgressUnavailable(EmbeddingConfig {
                endpoint,
                model,
                api_key_env,
            })
        }
        (None, _) => EmbeddingState::NotConfigured(
            "set ZEROCLAW_MEMORY_V2_EMBEDDING_ENDPOINT and ZEROCLAW_MEMORY_V2_EMBEDDING_MODEL",
        ),
        (Some(_), None) => EmbeddingState::NotConfigured("embedding model is not set"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.to_string())
        }
    }

    #[test]
    fn no_config_disables_vector_with_reason() {
        let state = load(vars(&[]));
        let EmbeddingState::NotConfigured(reason) = state else {
            panic!("expected not-configured");
        };
        assert!(reason.contains(ENV_ENDPOINT));
        assert!(state.warn_message().contains("keyword-only"));
    }

    #[test]
    fn endpoint_without_model_is_not_configured() {
        let state = load(vars(&[(ENV_ENDPOINT, "https://emb.local/v1/embeddings")]));
        assert!(matches!(state, EmbeddingState::NotConfigured(_)));
    }

    #[test]
    fn full_config_is_ready_but_egress_unavailable() {
        let state = load(vars(&[
            (ENV_ENDPOINT, "https://emb.local/v1/embeddings"),
            (ENV_MODEL, "bge-m3"),
            (ENV_API_KEY_ENV, "EMB_KEY"),
        ]));
        let EmbeddingState::EgressUnavailable(ref config) = state else {
            panic!("expected egress-unavailable");
        };
        assert_eq!(config.model, "bge-m3");
        assert_eq!(config.api_key_env.as_deref(), Some("EMB_KEY"));
        assert!(state.warn_message().contains("bge-m3"));
        assert!(state.warn_message().contains("keyword-only"));
    }

    #[test]
    fn empty_values_are_treated_as_absent() {
        let state = load(vars(&[(ENV_ENDPOINT, "   "), (ENV_MODEL, "bge-m3")]));
        assert!(matches!(state, EmbeddingState::NotConfigured(_)));
    }
}
