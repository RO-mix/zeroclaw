//! Фабрика плагинного backend'а памяти (сторя 10-3-2, CAP-3).
//!
//! По `memory.backend = "plugin.<package>"` открывает установленный пакет
//! через тот же [`PluginHost`], что и tool/channel-плагины: тот же
//! `from_plugins_dir_with_security` для discovery/admission, те же
//! `plugin_host_services`/`plugin_limits` для сервисов и лимитов. Typed config
//! пакета (manifest `config_schema` против `[plugins.entries]`) резолвит
//! существующий резолвер сервисов. Результат — [`WasmMemory`], реализующий
//! порт [`Memory`]; retrieval и ранжирование живут целиком в guest (AD-7),
//! писателем хранилища остаётся только порт (AD-8).

use std::sync::Arc;

use anyhow::Context;
use zeroclaw_api::memory_traits::Memory;
use zeroclaw_config::live::LiveConfigHandle;
use zeroclaw_config::schema::Config;
use zeroclaw_plugins::host::PluginHost;
use zeroclaw_plugins::instance::PluginInstanceScope;
use zeroclaw_plugins::{PluginCapability, PluginManifest};

use crate::plugin_runtime::{plugin_host_services, plugin_limits};

/// Инстанцирует memory backend из установленного WASM-пакета.
///
/// Канонический источник пакетов — plugins dir канонического конфига; хост
/// строится один раз на фабрику, config resolve'ится на каждый вызов через
/// `PluginHostServices` (live-вью, если хендл передан).
pub struct PluginMemoryBackendFactory {
    host: Arc<PluginHost>,
    config: Arc<Config>,
    live_config: Option<LiveConfigHandle>,
}

impl PluginMemoryBackendFactory {
    /// Открыть plugins dir канонического конфига тем же способом, что и
    /// tool/channel-плагины (подписи, publisher keys, admission).
    pub fn new(config: Arc<Config>, live_config: Option<LiveConfigHandle>) -> anyhow::Result<Self> {
        let host = PluginHost::from_plugins_dir_with_security(
            &config.plugins.resolved_plugins_dir(),
            PluginHost::resolve_signature_mode(&config.plugins.security.signature_mode),
            config.plugins.security.trusted_publisher_keys.clone(),
        )
        .context("open the plugin host for the memory backend")?;
        Ok(Self {
            host: Arc::new(host),
            config,
            live_config,
        })
    }

    /// Открыть memory backend пакета `package`.
    ///
    /// # Errors
    ///
    /// - пакет не установлен в plugins dir;
    /// - пакет не декларирует `capabilities = ["memory"]`;
    /// - компонент пакета не загружается или не инстанцируется.
    pub async fn create_backend(&self, package: &str) -> anyhow::Result<Arc<dyn Memory>> {
        let manifest = self.installed_memory_manifest(package)?;
        let component = self.host.admitted_component(package).with_context(|| {
            format!("installed plugin package '{package}' has no loadable component")
        })?;
        let scope = PluginInstanceScope::for_package_binding(
            manifest,
            PluginCapability::Memory,
            manifest.permissions.iter().copied(),
        )?;
        let services = plugin_host_services(
            Arc::clone(&self.host),
            Arc::clone(&self.config),
            self.live_config.clone(),
        );
        let limits = plugin_limits(&self.config);
        let memory = zeroclaw_plugins::wasm_memory::WasmMemory::from_wasm(
            scope, component, &services, limits,
        )
        .await
        .with_context(|| format!("instantiate the memory plugin '{package}'"))?;
        Ok(Arc::new(memory))
    }

    fn installed_memory_manifest(&self, package: &str) -> anyhow::Result<&PluginManifest> {
        let Some(manifest) = self.host.manifest(package) else {
            ::zeroclaw_log::record!(
                WARN,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Reject)
                    .with_outcome(::zeroclaw_log::EventOutcome::Failure)
                    .with_attrs(::serde_json::json!({
                        "plugin": package,
                        "error_key": "memory.plugin_package_not_installed",
                    })),
                "Plugin memory backend package is not installed"
            );
            anyhow::bail!(
                "plugin package '{package}' is not installed; install it (for example \
                 `zeroclaw plugin install <source>`) or point memory.backend at an installed \
                 memory plugin"
            );
        };
        if !manifest.capabilities.contains(&PluginCapability::Memory) {
            anyhow::bail!(
                "installed plugin package '{package}' does not declare the 'memory' \
                 capability, so it cannot serve memory.backend = \"plugin.{package}\""
            );
        }
        Ok(manifest)
    }
}

#[async_trait::async_trait]
impl zeroclaw_memory::PluginMemoryResolver for PluginMemoryBackendFactory {
    async fn resolve(&self, package: &str) -> anyhow::Result<Arc<dyn Memory>> {
        self.create_backend(package).await
    }
}
