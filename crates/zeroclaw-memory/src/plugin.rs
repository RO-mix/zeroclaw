//! Инъекция плагинного backend'а памяти (сторя 10-3-2, AD-5/NFR6).
//!
//! `zeroclaw-memory` сознательно не зависит от `zeroclaw-plugins`: хост,
//! собранный с фичей `plugins-wasm`, передаёт конкретный резолвер через
//! [`crate::create_memory_for_agent_with_plugin_resolver`]. Контракт один --
//! по имени пакета открыть его memory backend как [`Memory`].

use std::sync::Arc;

use zeroclaw_api::memory_traits::Memory;

/// Открывает установленный пакет плагина как backend памяти.
///
/// Реализацию поставляет хост под `plugins-wasm` (см.
/// `zeroclaw-runtime`). Жёсткие ошибки -- часть контракта: пакет не
/// установлен, не декларирует `capabilities = ["memory"]` или не
/// инстанцируется -- всё это ошибка инициализации с понятным текстом,
/// а не молчаливый фолбэк на встроенный backend.
#[async_trait::async_trait]
pub trait PluginMemoryResolver: Send + Sync {
    /// Открыть memory backend пакета `package` (имя из
    /// `memory.backend = "plugin.<package>"`).
    ///
    /// # Errors
    ///
    /// Пакет не установлен, не декларирует memory capability, либо его
    /// компонент не загружается/не инстанцируется.
    async fn resolve(&self, package: &str) -> anyhow::Result<Arc<dyn Memory>>;
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use zeroclaw_api::memory_traits::Memory;

    use super::PluginMemoryResolver;

    /// Заглушка, запоминающая запрошенные пакеты и возвращающая настроенный
    /// результат; для юнит-тестов ветки `ActiveStorage::Plugin` без хоста.
    pub(crate) struct RecordingResolver {
        pub(crate) resolved: std::sync::Mutex<Vec<String>>,
        pub(crate) outcome: std::sync::Mutex<Option<anyhow::Result<Arc<dyn Memory>>>>,
    }

    impl RecordingResolver {
        pub(crate) fn ok(memory: Arc<dyn Memory>) -> Self {
            Self {
                resolved: std::sync::Mutex::new(Vec::new()),
                outcome: std::sync::Mutex::new(Some(Ok(memory))),
            }
        }

        pub(crate) fn err(message: &str) -> Self {
            Self {
                resolved: std::sync::Mutex::new(Vec::new()),
                outcome: std::sync::Mutex::new(Some(Err(anyhow::Error::msg(message.to_string())))),
            }
        }

        pub(crate) fn requested(&self) -> Vec<String> {
            self.resolved.lock().expect("resolver log").clone()
        }
    }

    #[async_trait::async_trait]
    impl PluginMemoryResolver for RecordingResolver {
        async fn resolve(&self, package: &str) -> anyhow::Result<Arc<dyn Memory>> {
            self.resolved
                .lock()
                .expect("resolver log")
                .push(package.to_string());
            self.outcome
                .lock()
                .expect("resolver outcome")
                .take()
                .expect("resolver outcome set once")
        }
    }
}
