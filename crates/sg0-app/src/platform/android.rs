//! Android: a NativeActivity (no Java code) that reads the game data from the app's external
//! storage, `/sdcard/Android/data/<package>/files/USRDIR`, readable without any permission.

use std::path::PathBuf;

use anyhow::Result;
use winit::event_loop::EventLoop;
use winit::platform::android::EventLoopBuilderExtAndroid;
use winit::platform::android::activity::AndroidApp;

use super::native;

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
    // The saves sit beside the game files, in the app's own storage: the player can copy
    // them, and they go with the app.
    let (usrdir, saves, hint) = match app.external_data_path() {
        Some(files) => {
            let usrdir = files.join("USRDIR");
            let hint = format!(
                "Copiez le dossier USRDIR de STEINS;GATE 0 (Steam) dans :\n{}",
                usrdir.display()
            );
            (usrdir, files.join("save"), hint)
        }
        None => (
            PathBuf::new(),
            PathBuf::new(),
            "Le stockage externe de l'application est indisponible.".to_owned(),
        ),
    };
    let event_loop = EventLoop::with_user_event().with_android_app(app).build()?;
    // Any varying number will do: the scripts' dice.
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.subsec_nanos());
    native::run(event_loop, usrdir, saves, hint, seed)
}
