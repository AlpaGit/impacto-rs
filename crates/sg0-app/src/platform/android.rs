//! Android: a NativeActivity (no Java code) that reads the game data from the app's external
//! storage, `/sdcard/Android/data/<package>/files/USRDIR`, readable without any permission.

use std::path::Path;

use anyhow::Result;
use winit::event_loop::EventLoop;
use winit::platform::android::EventLoopBuilderExtAndroid;
use winit::platform::android::activity::AndroidApp;

use super::native;
use crate::app::Content;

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
    let content = match app.external_data_path() {
        Some(files) => {
            let usrdir = files.join("USRDIR");
            match native::open_backgrounds(&usrdir) {
                Ok(archive) => Content::Backgrounds(archive),
                Err(error) => {
                    tracing::error!("{error:#}");
                    Content::Message(missing_data(&usrdir, &error))
                }
            }
        }
        None => Content::Message("Le stockage externe de l'application est indisponible.".into()),
    };
    let event_loop = EventLoop::builder().with_android_app(app).build()?;
    native::run(event_loop, content)
}

fn missing_data(usrdir: &Path, error: &anyhow::Error) -> String {
    format!(
        "Données du jeu introuvables.\n\nCopiez le dossier USRDIR de STEINS;GATE 0 (Steam) \
         dans :\n{}\n\n({error:#})",
        usrdir.display()
    )
}
