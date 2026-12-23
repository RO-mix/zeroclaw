//! End-to-end fixture for the memory-v2 guest engine (story 10.4.2).
//!
//! Builds the `plugins/memory-v2` package on demand into a separate target
//! directory (same nested-Cargo pattern as `memory_plugin_e2e`), admits it
//! through the real package admission path, and drives store / recall /
//! supersession chains / export through the `WasmMemory` adapter.

#![cfg(feature = "plugins-wasm-cranelift")]

mod support;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use zeroclaw_api::memory_traits::{ExportFilter, Memory, MemoryCategory};
use zeroclaw_plugins::component::PluginLimits;
use zeroclaw_plugins::config::{PluginConfigResolver, resolve_plugin_config};
use zeroclaw_plugins::instance::PluginInstanceScope;
use zeroclaw_plugins::services::PluginHostServices;
use zeroclaw_plugins::wasm_memory::WasmMemory;
use zeroclaw_plugins::{
    PluginCapability, PluginEgressDeclaration, PluginManifest, PluginPermission,
};

use support::{admit_fixture, state_service};

fn fixture() -> PathBuf {
    static FIXTURE: OnceLock<PathBuf> = OnceLock::new();
    FIXTURE
        .get_or_init(|| {
            let package_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join("plugins/memory-v2");
            let target_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("memory-v2-plugin");
            let status = Command::new(env!("CARGO"))
                .current_dir(&package_dir)
                .args([
                    "build",
                    "--locked",
                    "--quiet",
                    "--package",
                    "zeroclaw-memory-v2",
                    "--target",
                    "wasm32-wasip2",
                    "--target-dir",
                ])
                .arg(&target_dir)
                .status()
                .expect("run Cargo for the memory-v2 component");
            assert!(
                status.success(),
                "memory-v2 package must build for wasm32-wasip2"
            );

            let wasm = target_dir.join("wasm32-wasip2/debug/zeroclaw_memory_v2.wasm");
            assert!(wasm.is_file(), "memory-v2 WASM was not produced");
            wasm
        })
        .clone()
}

fn limits() -> PluginLimits {
    PluginLimits {
        call_fuel: 1_000_000_000,
        max_memory_bytes: 64 * 1024 * 1024,
        max_table_elements: 10_000,
        max_instances: 32,
        call_timeout: Duration::from_secs(30),
    }
}

/// The v2 manifest mirrors the shipped `plugins/memory-v2/manifest.toml`:
/// memory capability, config_read paired with the embedding config_schema,
/// and the declared egress host for the future embedding call path.
fn manifest() -> PluginManifest {
    PluginManifest {
        name: "memory-v2".to_string(),
        version: "0.1.0".to_string(),
        description: Some("memory engine v2 guest".to_string()),
        author: None,
        wasm_path: Some("memory-v2.wasm".to_string()),
        wasm_sha256: None,
        capabilities: vec![PluginCapability::Memory],
        provides: None,
        permissions: vec![PluginPermission::ConfigRead, PluginPermission::HttpClient],
        config_schema: Some(serde_json::json!({
            "type": "object",
            "properties": {
                "embedding_endpoint": {"type": "string"},
                "embedding_model": {"type": "string"},
                "embedding_api_key_env": {"type": "string"}
            },
            "required": [],
            "additionalProperties": false
        })),
        signature: None,
        publisher_key: None,
        egress: PluginEgressDeclaration {
            hosts: vec!["inference-hub.local".to_string()],
        },
    }
}

async fn memory(binding: &str) -> WasmMemory {
    let manifest = manifest();
    let scope = PluginInstanceScope::from_manifest(
        &manifest,
        PluginCapability::Memory,
        binding,
        manifest.permissions.iter().copied(),
    )
    .expect("admit memory-v2 scope");
    let resolver_manifest = manifest.clone();
    let resolver = PluginConfigResolver::new(move |scope| {
        resolve_plugin_config(&resolver_manifest, scope, None)
    });
    let services = PluginHostServices::new(resolver, state_service());

    let component = admit_fixture(&fixture(), &manifest);
    WasmMemory::from_wasm(scope, &component, &services, limits())
        .await
        .expect("instantiate memory-v2")
}

/// Story 10.4.2 acceptance: store → recall → supersession chain (reading the
/// old key leads to the successor) → export with a namespace filter, over the
/// real WasmMemory adapter against the admitted v2 package.
#[tokio::test]
async fn store_recall_supersession_chain_and_export() {
    let memory = memory("chain").await;

    memory
        .store_with_agent(
            "rek",
            "ООО Ромашка, ИНН 7700000000",
            MemoryCategory::Core,
            None,
            Some("legal"),
            Some(0.9),
            Some("433553630"),
        )
        .await
        .expect("store v1");

    let first = memory
        .get_for_agent("rek", "433553630")
        .await
        .expect("get v1")
        .expect("v1 present");
    assert_eq!(first.content, "ООО Ромашка, ИНН 7700000000");
    assert_eq!(first.namespace, "legal");
    assert_eq!(first.importance, Some(0.9));

    // Тот же ключ: строгий WORM не правит запись — канон получает преемника.
    memory
        .store_with_agent(
            "rek",
            "ООО Ромашка переименовано в ООО Хризантема, ИНН прежний",
            MemoryCategory::Core,
            None,
            Some("legal"),
            Some(1.0),
            Some("433553630"),
        )
        .await
        .expect("store v2");

    // WIT count — паритет с прод-движком: видимые (живые головы) записи,
    // канон несёт обе.
    assert_eq!(memory.count().await.expect("count"), 1);
    let head = memory
        .get_for_agent("rek", "433553630")
        .await
        .expect("get head")
        .expect("head present");
    assert_eq!(
        head.content,
        "ООО Ромашка переименовано в ООО Хризантема, ИНН прежний"
    );
    assert_eq!(head.importance, Some(1.0));

    // Recall по словам СТАРОЙ записи разворачивает цепочку к голове.
    let hits = memory
        .recall("инн", 10, None, None, None)
        .await
        .expect("recall");
    assert_eq!(hits.len(), 1, "expansion collapses the chain to its head");
    assert_eq!(hits[0].content, head.content);

    // Вторая плоскость для фильтра export.
    memory
        .store_with_metadata(
            "ops-note",
            "ops plane note",
            MemoryCategory::Daily,
            None,
            Some("ops"),
            None,
        )
        .await
        .expect("store ops");

    let legal = memory
        .export(&ExportFilter {
            namespace: Some("legal".to_string()),
            ..ExportFilter::default()
        })
        .await
        .expect("export legal");
    assert_eq!(legal.len(), 1);
    assert_eq!(legal[0].key, "rek");
    assert_eq!(legal[0].agent_id.as_deref(), Some("433553630"));

    let all = memory
        .export(&ExportFilter::default())
        .await
        .expect("export all");
    assert_eq!(all.len(), 2);
    assert!(
        all.windows(2)
            .all(|pair| pair[0].timestamp <= pair[1].timestamp),
        "export is ordered by timestamp ascending"
    );
}

/// WORM at the component boundary: `forget` reaches the guest and is refused
/// with the WORM explanation; purge capabilities are not advertised, so the
/// host refuses them without calling the guest.
#[tokio::test]
async fn worm_refuses_forget_at_the_component_boundary() {
    let memory = memory("worm").await;
    memory
        .store("k", "v", MemoryCategory::Core, None)
        .await
        .expect("store");

    let refused = memory.forget("k").await.expect_err("forget must fail");
    let text = format!("{refused:#}");
    assert!(text.contains("WORM"), "unexpected error: {text}");
    assert!(text.contains("forget"), "error names the operation: {text}");
    assert_eq!(
        memory.count().await.expect("count"),
        1,
        "refusal changes nothing"
    );

    let purge = memory
        .purge_namespace("default")
        .await
        .expect_err("purge unsupported");
    assert!(
        purge.to_string().contains("not supported"),
        "purge-namespace is host-refused before the guest: {purge}"
    );
}

/// Typed config path (review finding 7 of 10-3-2): the v2 manifest carries a
/// config_schema; operator values validate against it, and a wrong type is
/// rejected before any guest code runs.
#[tokio::test]
async fn typed_config_validates_against_the_manifest_schema() {
    let manifest = manifest();
    let scope = PluginInstanceScope::from_manifest(
        &manifest,
        PluginCapability::Memory,
        "config",
        manifest.permissions.iter().copied(),
    )
    .expect("scope");

    let mut configured = HashMap::new();
    configured.insert(
        "embedding_endpoint".to_string(),
        "https://inference-hub.local/v1/embeddings".to_string(),
    );
    configured.insert("embedding_model".to_string(), "bge-m3".to_string());
    assert!(
        resolve_plugin_config(&manifest, &scope, Some(&configured)).is_ok(),
        "valid embedding config must resolve against the schema"
    );

    // Fail-closed на уровне схемы: неизвестный ключ отклонён
    // (additionalProperties = false), конфиг не проскакивает мимо контракта.
    let mut unknown = configured.clone();
    unknown.insert("surprise".to_string(), "x".to_string());
    assert!(
        resolve_plugin_config(&manifest, &scope, Some(&unknown)).is_err(),
        "a key outside the schema must be rejected"
    );
}
