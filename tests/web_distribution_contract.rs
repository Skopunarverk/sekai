use std::fs;
use std::path::PathBuf;

fn workspace_file(path: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path);
    fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "failed to read web distribution file {}: {error}",
            path.display()
        )
    })
}

#[test]
fn web_release_explicitly_skips_the_external_wasm_opt_pass() {
    let index = workspace_file("index.html");

    assert!(
        index.contains("data-trunk rel=\"rust\" data-bin=\"sekai\" data-wasm-opt=\"0\""),
        "Trunk's documented zero level must disable the crash-prone external wasm-opt pass"
    );
}

#[test]
fn service_worker_fetches_current_assets_before_offline_fallback() {
    let worker = workspace_file("assets/sw.js");
    let compact = worker.split_whitespace().collect::<String>();
    let network = worker
        .find("fetch(e.request")
        .expect("the worker must try the network for the current release");
    let fallback = worker
        .find("cache.match(e.request)")
        .expect("the worker must retain an offline cache fallback");

    assert!(worker.contains("'./sekai.js'"));
    assert!(worker.contains("'./sekai_bg.wasm'"));
    assert!(!worker.contains("eframe_template"));
    assert!(compact.contains("self.skipWaiting()"));
    assert!(compact.contains("self.clients.claim()"));
    assert!(compact.contains("caches.keys()"));
    assert!(
        network < fallback,
        "cache-first would let an obsolete wasm bundle hide a current release"
    );
}

#[test]
fn page_forces_service_worker_update_and_reloads_on_controller_change() {
    let index = workspace_file("index.html");

    assert!(index.contains("updateViaCache: 'none'"));
    assert!(index.contains("registration.update()"));
    assert!(index.contains("controllerchange"));
    assert!(index.contains("window.location.reload()"));
}

#[test]
fn service_worker_only_retires_sekai_owned_caches() {
    let worker = workspace_file("assets/sw.js");

    assert!(worker.contains("const cachePrefix = 'sekai-pwa-';"));
    assert!(worker.contains("name.startsWith(cachePrefix)"));
    assert!(worker.contains("'egui-template-pwa'"));
    assert!(
        worker.contains("caches.open(cacheName)"),
        "offline fallback must read from Sekai's named cache"
    );
    assert!(
        !worker.contains("caches.match("),
        "an origin-wide fallback could return another application's cached response"
    );
}

#[test]
fn service_worker_install_does_not_block_isolation_on_wasm_precache() {
    let worker = workspace_file("assets/sw.js");
    let install_start = worker
        .find("addEventListener('install'")
        .expect("service worker must register an install handler");
    let activate_start = worker
        .find("addEventListener('activate'")
        .expect("service worker must register an activate handler");
    let install_block = &worker[install_start..activate_start];

    assert!(
        install_block.contains("self.skipWaiting()"),
        "install must immediately call self.skipWaiting() so COOP/COEP activates without waiting on multi-MB WASM downloads"
    );
    assert!(
        !install_block.contains("cache.addAll"),
        "blocking install on cache.addAll stalls SharedArrayBuffer activation on slow networks"
    );
}

#[test]
fn page_recovers_from_hard_reload_when_worker_is_already_active() {
    let index = workspace_file("index.html");

    assert!(
        index.contains("registration.active && !navigator.serviceWorker.controller"),
        "hard reloads (Ctrl+F5) bypass an active Service Worker without firing controllerchange and must trigger a guarded normal reload"
    );
    assert!(
        index.contains("sessionStorage"),
        "hard-reload recovery must be guarded by sessionStorage to prevent reload loops"
    );
}

#[test]
fn pages_workflow_and_manifest_stay_host_agnostic() {
    let workflow = workspace_file(".github/workflows/pages.yml");
    let manifest = workspace_file("assets/manifest.json");

    assert!(
        workflow.contains("--public-url \"./\""),
        "Pages build must emit relative asset URLs so repo renames or custom domains do not break asset and Service Worker loading"
    );
    assert!(
        !workflow.contains("github.io"),
        "Pages workflow must not bake an absolute github.io origin into dist/index.html"
    );
    assert!(
        workflow.contains("workflow_dispatch:"),
        "Pages workflow should allow manual redeployment without an empty push"
    );
    assert!(
        manifest.contains("\"id\": \"./index.html\""),
        "PWA manifest id must stay relative to the deployment subpath"
    );
    assert!(
        manifest.contains("\"start_url\": \"./index.html\""),
        "PWA manifest start_url must stay relative to the deployment subpath"
    );
}
