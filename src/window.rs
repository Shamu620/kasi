//! The window itself: passes input to the interface and shows what `raster` draws.
use crate::app::App;
use crate::raster::Raster;
use egui::{ViewportCommand, ViewportEvent, ViewportId, ViewportInfo};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy, OwnedDisplayHandle};
use winit::window::{Window, WindowId};

/// "Please draw again at this time", sent from any thread.
pub struct Wake(Instant);

struct Live {
    window: Rc<Window>,
    // Declared before the context it came from, so it is dropped first.
    surface: softbuffer::Surface<OwnedDisplayHandle, Rc<Window>>,
    state: egui_winit::State,
    info: ViewportInfo,
    app: App,
}
struct Shell {
    ctx: egui::Context,
    files: Vec<PathBuf>,
    display: OwnedDisplayHandle,
    proxy: EventLoopProxy<Wake>,
    live: Option<Live>,
    raster: Raster,
    /// When to draw next.
    due: Option<Instant>,
    last: Instant,
    /// Shortest time between two frames: no faster than the screen can show.
    gap: Duration,
    full: bool,
    shown: bool,
    /// We asked for the coming redraw; otherwise Windows did, and wants all of it.
    asked: bool,
    error: Option<String>,
    /// Open as large as it was left.
    maximize: bool,
}

pub fn run(files: Vec<PathBuf>) -> Result<(), String> {
    let el = EventLoop::<Wake>::with_user_event().build().map_err(|e| e.to_string())?;
    let mut s = Shell {
        ctx: egui::Context::default(),
        files,
        display: el.owned_display_handle(),
        proxy: el.create_proxy(),
        live: None,
        raster: Raster::default(),
        due: None,
        last: Instant::now(),
        gap: Duration::from_millis(16),
        full: true,
        shown: false,
        asked: false,
        error: None,
        maximize: false,
    };
    el.run_app(&mut s).map_err(|e| e.to_string())?;
    s.error.map_or(Ok(()), Err)
}

impl Shell {
    fn create(&mut self, el: &ActiveEventLoop) -> Result<Live, String> {
        let icon = egui::IconData { rgba: include_bytes!("../assets/icon64.rgba").to_vec(), width: 64, height: 64 };
        let set = crate::store::Settings::load(&crate::store::config_dir());
        self.maximize = set.maximized;
        let b = egui::ViewportBuilder::default()
            .with_title("Kasi")
            .with_inner_size(set.size)
            .with_min_inner_size([520.0, 320.0])
            .with_icon(icon)
            .with_drag_and_drop(true)
            // Shown once there is something to see, so it never flashes white.
            .with_visible(false);
        let window = Rc::new(egui_winit::create_window(&self.ctx, el, &b).map_err(|e| e.to_string())?);
        #[cfg(windows)]
        {
            use winit::platform::windows::WindowExtWindows;
            let rgba = include_bytes!("../assets/icon64.rgba").to_vec();
            window.set_taskbar_icon(winit::window::Icon::from_rgba(rgba, 64, 64).ok());
        }
        if let Some(r) = window.current_monitor().and_then(|m| m.refresh_rate_millihertz()).filter(|r| *r > 0) {
            self.gap = Duration::from_secs_f64(1000.0 / f64::from(r).clamp(30_000.0, 240_000.0));
        }
        let context = softbuffer::Context::new(self.display.clone()).map_err(|e| e.to_string())?;
        let surface = softbuffer::Surface::new(&context, window.clone()).map_err(|e| e.to_string())?;
        // 2048 keeps the letter cache small; it grows as needed.
        let state = egui_winit::State::new(self.ctx.clone(), ViewportId::ROOT, el, Some(window.scale_factor() as f32), None, Some(2048));
        let proxy = self.proxy.clone();
        self.ctx.set_request_repaint_callback(move |r| {
            if let Some(t) = Instant::now().checked_add(r.delay) {
                let _ = proxy.send_event(Wake(t));
            }
        });
        let mut info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, &self.ctx, &window, true);
        let app = App::new(&self.ctx, std::mem::take(&mut self.files));
        Ok(Live { window, surface, state, info, app })
    }
    fn soon(&mut self, at: Instant) {
        self.due = Some(self.due.map_or(at, |d| d.min(at)));
    }
    fn frame(&mut self, el: &ActiveEventLoop) {
        let Some(l) = &mut self.live else { return };
        self.due = None;
        self.last = Instant::now();
        egui_winit::update_viewport_info(&mut l.info, &self.ctx, &l.window, false);
        let mut raw = l.state.take_egui_input(&l.window);
        raw.viewports = std::iter::once((ViewportId::ROOT, l.info.clone())).collect();
        let closing = l.info.close_requested();
        l.info.events.clear();
        let mut out = self.ctx.run_ui(raw, |ui| l.app.frame(ui));
        l.state.handle_platform_output(&l.window, out.platform_output);
        self.raster.textures(std::mem::take(&mut out.textures_delta.set).into_iter().flat_map(|(id, d)| d.into_iter().map(move |d| (id, d))).collect());

        let freed = std::mem::take(&mut out.textures_delta.free);
        let size = l.window.inner_size();
        if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) {
            let back = l.app.theme.panel;
            let prims = self.ctx.tessellate(out.shapes, out.pixels_per_point);
            let drawn = l.surface.resize(w, h).and_then(|_| l.surface.buffer_mut()).and_then(|mut buf| {
                let fresh = buf.age() != 1;
                let rows = self.raster.paint(&mut buf, w.get() as usize, h.get() as usize, out.pixels_per_point, &prims, back, self.full || fresh);
                if self.full || fresh || !self.asked {
                    return buf.present();
                }
                let damage: Vec<_> = rows
                    .iter()
                    .filter_map(|(a, b)| Some(softbuffer::Rect { x: 0, y: *a as u32, width: w, height: NonZeroU32::new((b - a) as u32)? }))
                    .collect();
                if damage.is_empty() { Ok(()) } else { buf.present_with_damage(&damage) }
            });
            // A failed frame (such as during a display change) is simply drawn again.
            self.full = drawn.is_err();
            if self.full {
                self.due = Some(Instant::now() + Duration::from_millis(100));
            }
            if !self.shown {
                self.shown = true;
                self.full = true;
                l.window.set_visible(true);
                if self.maximize {
                    l.window.set_maximized(true);
                }
                l.window.focus_window();
                l.window.request_redraw();
            }
        }
        if self.shown && l.window.is_minimized() != Some(true) && size.width > 0 {
            l.app.settings.maximized = l.window.is_maximized();
            if !l.app.settings.maximized && l.window.fullscreen().is_none() {
                let k = l.window.scale_factor();
                l.app.settings.size = [(size.width as f64 / k) as f32, (size.height as f64 / k) as f32];
            }
        }
        if std::mem::take(&mut l.app.paste) {
            if let Some(t) = l.state.clipboard_text() {
                l.state.egui_input_mut().events.push(egui::Event::Paste(t));
                self.due = Some(Instant::now());
            }
        }
        self.asked = false;
        self.raster.free(&freed);

        let mut keep = false;
        let mut quit = false;
        let mut rest = vec![];
        for v in out.viewport_output.into_values() {
            for c in v.commands {
                match c {
                    ViewportCommand::CancelClose => keep = true,
                    ViewportCommand::Close => quit = true,
                    c => rest.push(c),
                }
            }
        }
        egui_winit::process_viewport_commands(&self.ctx, &mut l.info, rest, &l.window, &mut vec![]);
        if quit || (closing && !keep) {
            el.exit();
        }
    }
}
impl ApplicationHandler<Wake> for Shell {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.live.is_some() {
            return;
        }
        match self.create(el) {
            Ok(l) => {
                self.live = Some(l);
                // Hidden windows get no redraw events, so draw the first frame directly.
                self.frame(el);
            }
            Err(e) => {
                self.error = Some(e);
                el.exit();
            }
        }
    }
    fn new_events(&mut self, _: &ActiveEventLoop, _: StartCause) {}
    fn user_event(&mut self, _: &ActiveEventLoop, w: Wake) {
        self.soon(w.0);
    }
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        let Some(l) = &mut self.live else { return };
        match &e {
            WindowEvent::RedrawRequested => {
                if !self.asked {
                    self.full = true;
                }
                return self.frame(el);
            }
            WindowEvent::CloseRequested => {
                l.info.events.push(ViewportEvent::Close);
                return self.soon(Instant::now());
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Occluded(false) => self.full = true,
            _ => {}
        }
        let r = l.state.on_window_event(&l.window, &e);
        if matches!(e, WindowEvent::Resized(_)) {
            // Follow the mouse while the window is being resized.
            self.asked = true;
            return self.frame(el);
        }
        if r.repaint {
            self.soon(Instant::now());
        }
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let Some(due) = self.due else { return el.set_control_flow(ControlFlow::Wait) };
        let at = due.max(self.last + self.gap);
        if Instant::now() < at {
            return el.set_control_flow(ControlFlow::WaitUntil(at));
        }
        el.set_control_flow(ControlFlow::Wait);
        let Some(l) = &self.live else { return };
        let size = l.window.inner_size();
        if l.window.is_minimized() == Some(true) || size.width == 0 || size.height == 0 {
            // Nothing to show, but background work still needs its turn.
            self.frame(el);
        } else {
            self.due = None;
            self.asked = true;
            l.window.request_redraw();
        }
    }
    fn exiting(&mut self, _: &ActiveEventLoop) {
        if let Some(l) = &mut self.live {
            l.app.exit();
        }
    }
}
