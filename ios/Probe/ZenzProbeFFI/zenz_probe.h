// The probe in rust/typo-ime-cli/src/zenz_probe.rs, linked as a static library of typo-ime-cli
// built with the zenz feature.

// Opens the GGUF file at `model`, scores the pools of the fixture at `pools` (from
// `typo-ime rescore --bench --pools-out`) and returns a JSON report or {"error": ...}. `options` is
// JSON: threads, gpu, batched, n_ctx, n_ubatch, max_pools, each optional. Once per process.
char *zenz_probe_run(const char *model, const char *pools, const char *options);

// The process's memory in MiB as JSON: phys_footprint, peak, limit_remaining, internal, external,
// resident and the graphics and neural ledgers.
char *zenz_probe_memory(void);

void zenz_probe_free(char *report);
