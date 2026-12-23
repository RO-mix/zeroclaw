//! Фабрика плагинного backend'а памяти (сторя 10-3-2): unit-резолв ошибок
//! (пакет не установлен / нет memory capability) и e2e install memory-fixture
//! → store/get/recall через фабрику по `ActiveStorage::Plugin`, в стиле
//! `zeroclaw-plugins/tests/memory_plugin_e2e.rs`.

#![cfg(feature = "plugins-wasm-cranelift")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use zeroclaw_api::memory_traits::MemoryCategory;
use zeroclaw_config::schema::{ActiveStorage, AliasedAgentConfig, Config};
use zeroclaw_memory::create_memory_for_agent_with_plugin_resolver;
use zeroclaw_runtime::plugin_memory::PluginMemoryBackendFactory;

/// Собрать (или переиспользовать) memory-fixture и разложить готовый к
/// загрузке пакет в staging root; вернуть plugins dir и имя пакета.
fn stage_memory_fixture() -> (tempfile::TempDir, PathBuf) {
    let fixture_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../zeroclaw-plugins/tests/fixtures/memory-fixture");
    let target_dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/10-3-2-memory-fixture");
    let status = Command::new(env!("CARGO"))
        .current_dir(&fixture_dir)
        .args([
            "build",
            "--locked",
            "--quiet",
            "--package",
            "zeroclaw-memory-plugin-fixture",
            "--target",
            "wasm32-wasip2",
            "--target-dir",
        ])
        .arg(&target_dir)
        .status()
        .expect("run Cargo for the memory component fixture");
    assert!(
        status.success(),
        "the memory fixture must build; install the wasm32-wasip2 target"
    );
    let wasm = target_dir.join("wasm32-wasip2/debug/zeroclaw_memory_plugin_fixture.wasm");
    assert!(wasm.is_file(), "the fixture WASM was not produced");

    let plugins_dir = tempfile::TempDir::new().expect("staging plugins root");
    let package_dir = plugins_dir.path().join("memory-fixture");
    std::fs::create_dir_all(&package_dir).expect("fixture package directory");
    std::fs::copy(&wasm, package_dir.join("memory-fixture.wasm")).expect("stage fixture payload");
    std::fs::write(
        package_dir.join("manifest.toml"),
        "name = \"memory-fixture\"\nversion = \"0.0.0\"\nwasm_path = \"memory-fixture.wasm\"\ncapabilities = [\"memory\"]\n",
    )
    .expect("stage fixture manifest");
    (plugins_dir, package_dir)
}

/// Config агента с плагинным backend'ом поверх staging plugins dir.
fn plugin_memory_config(plugins_dir: &Path, data_dir: &Path) -> Config {
    let mut config = Config {
        data_dir: data_dir.to_path_buf(),
        config_path: data_dir.join("config.toml"),
        ..Default::default()
    };
    config.plugins.plugins_dir = plugins_dir.to_string_lossy().into_owned();
    config.memory.backend = "plugin.memory-fixture".into();
    config
        .agents
        .insert("scribe".into(), AliasedAgentConfig::default());
    config
}

fn factory(config: &Config) -> PluginMemoryBackendFactory {
    PluginMemoryBackendFactory::new(Arc::new(config.clone()), None)
        .expect("open the staging plugin host")
}

#[tokio::test]
async fn resolve_reports_a_package_that_is_not_installed() {
    let plugins_dir = tempfile::TempDir::new().expect("empty plugins root");
    let data_dir = tempfile::TempDir::new().expect("temp data dir");
    let config = plugin_memory_config(plugins_dir.path(), data_dir.path());

    let error = factory(&config)
        .create_backend("ghost")
        .await
        .err()
        .expect("a missing package must not resolve")
        .to_string();
    assert!(
        error.contains("'ghost' is not installed"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn resolve_reports_a_package_without_the_memory_capability() {
    let plugins_dir = tempfile::TempDir::new().expect("staging plugins root");
    let data_dir = tempfile::TempDir::new().expect("temp data dir");
    let package_dir = plugins_dir.path().join("toolish");
    std::fs::create_dir_all(&package_dir).expect("fixture package directory");
    // Пакет с tool-capability и payload-файлом (компонент не загружается:
    // проверка capability идёт раньше), чтобы discovery признал пакет
    // установленным.
    std::fs::write(
        package_dir.join("manifest.toml"),
        "name = \"toolish\"\nversion = \"0.0.0\"\nwasm_path = \"toolish.wasm\"\ncapabilities = [\"tool\"]\n",
    )
    .expect("stage tool-only manifest");
    std::fs::write(package_dir.join("toolish.wasm"), b"not-a-component")
        .expect("stage tool-only payload");
    let config = plugin_memory_config(plugins_dir.path(), data_dir.path());

    let error = factory(&config)
        .create_backend("toolish")
        .await
        .err()
        .expect("a tool-only package must not resolve as memory")
        .to_string();
    assert!(
        error.contains("does not declare the 'memory' capability"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn installed_memory_plugin_serves_agent_store_and_recall() {
    let (plugins, _package_dir) = stage_memory_fixture();
    // plugin_memory_config ожидает plugins dir на уровне пакетов.
    let plugins_dir = plugins.path();
    let data_dir = tempfile::TempDir::new().expect("temp data dir");
    let config = plugin_memory_config(plugins_dir, data_dir.path());
    assert!(
        matches!(
            config.resolve_active_storage(),
            ActiveStorage::Plugin("memory-fixture")
        ),
        "config layer (10-3-1) resolves the plugin backend by package name"
    );

    let factory = Arc::new(factory(&config));
    let memory =
        create_memory_for_agent_with_plugin_resolver(&config, "scribe", None, Some(factory))
            .await
            .expect("the installed memory plugin opens as the agent backend");

    memory
        .store(
            "greeting",
            "the fixture remembers this greeting",
            MemoryCategory::Core,
            None,
        )
        .await
        .expect("store reaches the guest through the adapter");

    let entry = memory
        .get("greeting")
        .await
        .expect("get reaches the guest")
        .expect("the guest held the stored entry");
    assert_eq!(entry.content, "the fixture remembers this greeting");

    let recalled = memory
        .recall("greeting", 10, None, None, None)
        .await
        .expect("recall reaches the guest");
    assert!(
        recalled.iter().any(|entry| entry.key == "greeting"),
        "guest retrieval returns the stored entry, got {recalled:?}"
    );

    // Деградация плагина не молчит: адаптер держит тот же fail-closed
    // контракт, что и memory_plugin_e2e (UNAVAILABLE).
    assert!(memory.health_check().await, "the guest answers healthy");
}
