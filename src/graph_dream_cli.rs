//! CLI backend for `zeroclaw graph dream` — implemented in the library crate so
//! `DreamingCycle`, providers, and `SqliteObservationStore` share one trait universe.

use crate::config::Config;
use crate::dreaming::{DreamingConfig, DreamingCycle};
use crate::memory::observation_store_sqlite::SqliteObservationStore;
use crate::memory::observations::ObservationStore;
use crate::observability::log_dreaming;
use crate::providers::{create_routed_provider_with_options, provider_runtime_options_from_config};

/// Run the dreaming cycle for a peer using the given loaded config (library type).
pub async fn run_graph_dream_cli(
    config: &Config,
    iterations: usize,
    peer: Option<String>,
    focus: Option<String>,
) -> anyhow::Result<()> {
    let peer_id = peer.unwrap_or_else(|| "user".to_string());
    if let Some(ref f) = focus {
        println!("Focus hint: {f} (reserved; all observation levels are considered for now)");
    }

    let store = SqliteObservationStore::new(&config.workspace_dir)?;
    let n = store.count(&peer_id).await?;
    if n == 0 {
        eprintln!(
            "Note: no observations in store for peer '{peer_id}'. \
             The cycle may produce 0 new observations until explicit facts exist."
        );
    } else {
        println!("Observations on file for peer '{peer_id}': {n}");
    }

    let provider_name = config.default_provider.as_deref().unwrap_or("openrouter");
    let model_name = config
        .default_model
        .clone()
        .unwrap_or_else(|| "gpt-4o-mini".into());
    let provider_runtime_options = provider_runtime_options_from_config(config);
    let provider = create_routed_provider_with_options(
        provider_name,
        config.api_key.as_deref(),
        config.api_url.as_deref(),
        &config.reliability,
        config.model_routes.as_slice(),
        &model_name,
        &provider_runtime_options,
    )?;

    let mut dream_cfg = DreamingConfig::default();
    dream_cfg.deduction.model = model_name.clone();
    dream_cfg.induction.model = model_name;

    let cycle = DreamingCycle::new(dream_cfg);

    println!("Running {iterations} dreaming iteration(s) for peer '{peer_id}'...");
    let mut total = 0usize;
    for i in 1..=iterations {
        let start = std::time::Instant::now();
        let r = cycle.run(provider.as_ref(), &store, &peer_id).await?;
        let ms = start.elapsed().as_millis() as u64;
        log_dreaming(
            "full_cycle",
            r.observations_created,
            ms,
            Some(r.deduction_success),
            Some(r.induction_success),
        );
        total += r.observations_created;
        println!(
            "  Iteration {}/{}: +{} observation(s) (deduction_ok={}, induction_ok={})  [{ms}ms]",
            i, iterations, r.observations_created, r.deduction_success, r.induction_success
        );
    }
    println!("Dreaming finished. New observations this run: {total} (peer: {peer_id})");
    Ok(())
}
