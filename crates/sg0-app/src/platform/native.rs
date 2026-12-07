//! The winit event loop shared by PC and Android: one window, a wgpu surface, and a loading
//! thread whose results arrive as winit user events.
//!
//! Deviation from impacto, which redraws every frame: this redraws only when something
//! changed (input, a loaded file, a resize). Nothing animates yet, and an idle phone then
//! spends no GPU time or battery.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

use crate::app::App;
use crate::assets::Loaded;
use crate::assets::file::FileSource;
use crate::assets::thread::ThreadLoader;
use crate::render;

/// Runs the app on the game files of `usrdir` until its window closes. `hint` is shown if
/// they are missing.
///
/// # Errors
/// The event loop fails, or the GPU cannot be set up.
pub fn run(event_loop: EventLoop<Loaded>, usrdir: PathBuf, hint: String) -> Result<()> {
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let loader = ThreadLoader::spawn(FileSource::new(usrdir), move |loaded| {
        // Fails only once the event loop is gone, when results no longer matter.
        let _ = proxy.send_event(loaded);
    })?;
    let mut shell = Shell {
        instance: wgpu::Instance::new(
            wgpu::InstanceDescriptor::new_without_display_handle_from_env(),
        ),
        pending: Some((loader, hint)),
        window: None,
        format: None,
        surface: None,
        app: None,
        error: None,
    };
    event_loop.run_app(&mut shell)?;
    shell.error.map_or(Ok(()), Err)
}

struct Shell {
    instance: wgpu::Instance,
    /// Handed to the app when the first window gives us a GPU.
    pending: Option<(ThreadLoader, String)>,
    /// Shared with the surface, which must keep the window alive as long as it exists.
    window: Option<Arc<Window>>,
    /// The format the app's pipeline renders to, chosen with the first surface.
    format: Option<wgpu::TextureFormat>,
    /// Gone while the app is in the background on Android.
    surface: Option<(wgpu::Surface<'static>, wgpu::SurfaceConfiguration)>,
    app: Option<App<ThreadLoader>>,
    error: Option<anyhow::Error>,
}

impl Shell {
    /// Creates the window, the GPU device and the app the first time; a new surface each
    /// time (Android destroys it when the app goes to the background).
    fn start(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let window = match &self.window {
            Some(window) => Arc::clone(window),
            None => {
                let attributes = Window::default_attributes()
                    .with_title("STEINS;GATE 0")
                    .with_inner_size(winit::dpi::LogicalSize::new(1280, 720));
                let window = Arc::new(event_loop.create_window(attributes)?);
                self.window = Some(Arc::clone(&window));
                window
            }
        };
        let surface = self.instance.create_surface(Arc::clone(&window))?;
        let (app, format) = match (&self.app, self.format) {
            (Some(app), Some(format)) => (app, format),
            _ => {
                let (adapter, device, queue) =
                    pollster::block_on(render::request_device(&self.instance, Some(&surface)))?;
                let format =
                    render::pick_surface_format(&surface.get_capabilities(&adapter).formats)
                        .context("the GPU cannot draw to this window")?;
                let (loader, hint) = self.pending.take().context("the app was started twice")?;
                let app = App::new(device, queue, format, loader, hint);
                (&*self.app.insert(app), *self.format.insert(format))
            }
        };
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width,
            height: size.height,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: Vec::new(),
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        if size.width != 0 && size.height != 0 {
            surface.configure(app.device(), &config);
        }
        self.surface = Some((surface, config));
        window.request_redraw();
        Ok(())
    }

    fn resize(&mut self, width: u32, height: u32) {
        let (Some(app), Some((surface, config))) = (&self.app, &mut self.surface) else {
            return;
        };
        config.width = width;
        config.height = height;
        if width != 0 && height != 0 {
            surface.configure(app.device(), config);
        }
    }

    fn redraw(&mut self) {
        let (Some(app), Some((surface, config)), Some(window)) =
            (&mut self.app, &self.surface, &self.window)
        else {
            return;
        };
        if config.width == 0 || config.height == 0 {
            return;
        }
        let (frame, reconfigure) = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => (frame, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => (frame, true),
            // Shown again later with a redraw of its own.
            wgpu::CurrentSurfaceTexture::Occluded => return,
            // Redraws only happen on demand, so nothing else would try again and the frame
            // would be lost.
            wgpu::CurrentSurfaceTexture::Timeout => {
                tracing::warn!("timed out waiting for a frame; trying again");
                window.request_redraw();
                return;
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                surface.configure(app.device(), config);
                window.request_redraw();
                return;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                tracing::error!("the surface texture could not be acquired");
                return;
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        app.render(&view, config.width, config.height);
        window.pre_present_notify();
        app.queue().present(frame);
        if reconfigure {
            surface.configure(app.device(), config);
        }
    }

    fn next(&mut self) {
        if let Some(app) = &mut self.app {
            app.next();
        }
    }
}

impl ApplicationHandler<Loaded> for Shell {
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, loaded: Loaded) {
        if let (Some(app), Some(window)) = (&mut self.app, &self.window)
            && app.on_loaded(loaded)
        {
            window.request_redraw();
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if let Err(error) = self.start(event_loop) {
            self.error = Some(error);
            event_loop.exit();
        }
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        self.surface = None;
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                self.resize(size.width, size.height);
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => self.next(),
            WindowEvent::Touch(touch) if touch.phase == TouchPhase::Started => self.next(),
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && !event.repeat =>
            {
                match event.logical_key {
                    Key::Named(NamedKey::Escape) => event_loop.exit(),
                    Key::Named(NamedKey::Space | NamedKey::Enter | NamedKey::ArrowRight) => {
                        self.next();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
