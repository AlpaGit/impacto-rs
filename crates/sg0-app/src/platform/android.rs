//! Android: a NativeActivity (no Java code) that reads the game data from either:
//! 1. Local `/sdcard/Android/data/<package>/files/USRDIR` if it contains `.mpk` archives.
//! 2. A remote web pack URL in `files/pack_url.txt` (first non-empty line), cached offline in
//!    `files/pack-cache/`.
//! 3. An optional compile-time `SG0_PACK_URL` (never hardcoded in the repository), cached in
//!    `files/pack-cache/`.

use std::path::{Path, PathBuf};

use anyhow::Result;
use winit::event_loop::EventLoop;
use winit::platform::android::EventLoopBuilderExtAndroid;
use winit::platform::android::activity::AndroidApp;

use super::native::{self, DataSource};

/// Called by `android-activity` on its own thread once the activity is created.
#[unsafe(no_mangle)]
pub fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_tag("sg0")
            .with_max_level(log::LevelFilter::Info),
    );
    // A panic would otherwise vanish: stderr goes nowhere on Android.
    std::panic::set_hook(Box::new(|info| log::error!("{info}")));
    if let Err(error) = run(app) {
        tracing::error!("{error:#}");
    }
}

fn run(app: AndroidApp) -> Result<()> {
    // The saves and pack cache sit in the app's own storage: no storage permission needed, and
    // the player can back them up or drop USRDIR / pack_url.txt there.
    let files = app
        .external_data_path()
        .or_else(|| app.internal_data_path());
    let (source, saves, hint) = select_source(files.as_deref());
    let event_loop = EventLoop::with_user_event().with_android_app(app).build()?;
    // Any varying number will do: the scripts' dice.
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.subsec_nanos());
    native::run(event_loop, source, saves, hint, seed, None, None)
}

fn select_source(files: Option<&Path>) -> (DataSource, PathBuf, String) {
    let Some(files) = files else {
        return (
            DataSource::Local(PathBuf::new()),
            PathBuf::new(),
            "Le stockage de l'application est indisponible.".to_owned(),
        );
    };
    let usrdir = files.join("USRDIR");
    let saves = files.join("save");
    let cache = files.join("pack-cache");
    let url_file = files.join("pack_url.txt");

    if has_mpk(&usrdir) {
        tracing::info!(path = %usrdir.display(), "using local USRDIR");
        let hint = missing_hint(&usrdir, &url_file);
        return (DataSource::Local(usrdir), saves, hint);
    }
    if let Some(url) = read_pack_url(&url_file) {
        tracing::info!(%url, cache = %cache.display(), "using pack_url.txt");
        let hint = format!("Paquet distant ({}) : {url}", url_file.display());
        return (
            DataSource::Pack {
                url,
                cache: Some(cache),
            },
            saves,
            hint,
        );
    }
    if let Some(url) = option_env!("SG0_PACK_URL")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        tracing::info!(%url, cache = %cache.display(), "using SG0_PACK_URL");
        let hint = format!("Paquet distant inaccessible : {url}");
        return (
            DataSource::Pack {
                url: url.to_owned(),
                cache: Some(cache),
            },
            saves,
            hint,
        );
    }
    (
        DataSource::Local(usrdir.clone()),
        saves,
        missing_hint(&usrdir, &url_file),
    )
}

fn has_mpk(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .path()
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mpk"))
    })
}

fn read_pack_url(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

fn missing_hint(usrdir: &Path, url_file: &Path) -> String {
    format!(
        "Copiez le dossier USRDIR de STEINS;GATE 0 (Steam) dans :\n{}\n\n\
         Ou écrivez l'adresse d'un paquet web dans :\n{}",
        usrdir.display(),
        url_file.display()
    )
}
