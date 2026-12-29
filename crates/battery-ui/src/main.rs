//! CPU panel. Only the parent host opens devices or persists settings.
#![forbid(unsafe_code)]

mod fluent;
mod geometry;
mod operations;
mod panel;
mod software;

use battery_ipc::{Client, Frame, Host, Snapshot, VERSION, WindowSize};
use software::SoftwareUi;
use std::{
    error::Error,
    num::NonZeroU32,
    rc::Rc,
    time::{Duration, Instant},
};
use std::{
    io::{self, IsTerminal},
    sync::mpsc::{self, SyncSender},
    thread,
};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, OwnedDisplayHandle},
    window::{Window, WindowId},
};

#[cfg(windows)]
use winit::{
    platform::windows::{IconExtWindows, WindowAttributesExtWindows},
    window::Icon,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[cfg(windows)]
const APP_ICON_RESOURCE_ID: u16 = 1; // assets/ui.rc

struct View {
    surface: softbuffer::Surface<OwnedDisplayHandle, Rc<Window>>,
    window: Rc<Window>,
    input: egui_winit::State,
    ui: SoftwareUi,
    repaint: Option<Instant>,
    geometry: geometry::Geometry,
}

impl View {
    fn new(events: &ActiveEventLoop, initial: Option<Snapshot>) -> Result<Self> {
        let screen = events
            .primary_monitor()
            .map(|m| geometry::logical(m.size(), m.scale_factor()));
        let size = geometry::initial(initial.as_ref().and_then(|s| s.window_size), screen);
        let attributes = Window::default_attributes()
            .with_title(if initial.is_some() {
                "BatterySentry"
            } else {
                "BatterySentry · CPU Preview"
            })
            .with_inner_size(LogicalSize::new(size.width, size.height))
            .with_min_inner_size(LogicalSize::new(
                WindowSize::MIN.width,
                WindowSize::MIN.height,
            ));
        #[cfg(windows)]
        let attributes = {
            let icon = Icon::from_resource(APP_ICON_RESOURCE_ID, None)?;
            attributes
                .with_window_icon(Some(icon.clone()))
                .with_taskbar_icon(Some(icon))
        };
        let window = Rc::new(events.create_window(attributes)?);
        let display = softbuffer::Context::new(events.owned_display_handle())?;
        let surface = softbuffer::Surface::new(&display, window.clone())?;
        let mut ui = SoftwareUi::new();
        ui.page.live = initial;
        let input = egui_winit::State::new(
            ui.context.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            None,
        );
        window.request_redraw();
        Ok(Self {
            surface,
            window,
            input,
            ui,
            repaint: None,
            geometry: geometry::Geometry::default(),
        })
    }

    fn observe_size(&mut self) {
        if self.ui.page.live.is_none()
            || self.window.is_maximized()
            || self.window.is_minimized() == Some(true)
            || self.window.fullscreen().is_some()
        {
            return;
        }
        let size = geometry::logical(self.window.inner_size(), self.window.scale_factor());
        self.geometry.observe(Some(size), Instant::now());
    }

    fn draw(&mut self) -> Result<bool> {
        self.repaint = None;
        let size = self.window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return Ok(false);
        };
        if self.window.is_minimized() == Some(true) {
            return Ok(false);
        }
        self.surface.resize(w, h)?;
        let mut pixels = self.surface.buffer_mut()?;
        let input = self.input.take_egui_input(&self.window);
        let output = self.ui.draw(
            input,
            &mut pixels,
            size.width as usize,
            size.height as usize,
        );
        self.input
            .handle_platform_output(&self.window, output.platform_output);
        pixels.present()?;
        self.repaint = Instant::now()
            .checked_add(output.viewport_output[&egui::ViewportId::ROOT].repaint_delay);
        Ok(true)
    }
}

struct App {
    view: Option<View>,
    initial: Option<Snapshot>,
    tx: Option<SyncSender<Client>>,
    ready: bool,
    closing: bool,
    failure: Option<Box<dyn Error>>,
    started: Instant,
    smoke: bool,
    stop_at: Option<Instant>,
    frames: u64,
}

impl App {
    fn request_close(&mut self, events: &ActiveEventLoop) {
        if self.tx.is_none() || !self.ready {
            events.exit();
            return;
        }
        if self.closing {
            return;
        }
        self.closing = true;
        if let Some(size) = self.view.as_mut().and_then(|view| view.geometry.flush()) {
            self.send(events, Client::SetWindowSize(size));
        }
        // Closing is queued behind the final geometry. Wait for Host::Close,
        // but never keep the window alive indefinitely for a failed parent.
        self.send(events, Client::Closing);
        self.stop_at = Some(Instant::now() + Duration::from_millis(250));
    }

    fn send(&self, events: &ActiveEventLoop, msg: Client) {
        if let Some(tx) = &self.tx
            && tx.try_send(msg).is_err()
        {
            events.exit();
        }
    }
}

impl ApplicationHandler<Host> for App {
    fn user_event(&mut self, events: &ActiveEventLoop, msg: Host) {
        if self.closing {
            if matches!(msg, Host::Close) {
                events.exit();
            }
            return;
        }
        let Some(view) = self.view.as_mut() else {
            events.exit();
            return;
        };
        match msg {
            Host::OpenSettings => {
                view.ui.page.open_settings();
                view.window.request_redraw();
            }
            Host::Desktop { startup, tray } => {
                view.ui.page.set_desktop(startup, tray);
                view.window.request_redraw();
            }
            Host::Update(snapshot) => {
                view.ui.page.live = Some(snapshot);
                view.window.request_redraw();
                self.send(events, Client::Applied);
            }
            Host::Operation { id, reply } => {
                view.ui.page.requests.reply(id, reply, Instant::now());
                view.window.request_redraw();
            }
            Host::Toggle if view.window.is_minimized() != Some(true) => self.request_close(events),
            Host::Show | Host::Toggle => {
                view.window.set_minimized(false);
                view.window.focus_window();
                view.window.request_redraw();
                self.send(events, Client::Shown);
            }
            Host::Close | Host::Start { .. } => events.exit(),
        }
    }

    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.view.is_some() {
            return;
        }
        match View::new(events, self.initial.take()) {
            Ok(view) => self.view = Some(view),
            Err(e) => {
                self.failure = Some(e);
                events.exit();
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(view) = &mut self.view else { return };
        if self.closing || id != view.window.id() {
            return;
        }
        match event {
            WindowEvent::CloseRequested => self.request_close(events),
            WindowEvent::RedrawRequested => {
                match view.draw() {
                    Ok(false) => return,
                    Ok(true) => {}
                    Err(e) => {
                        self.failure = Some(e);
                        events.exit();
                        return;
                    }
                }
                view.observe_size();
                let scale = view.window.scale_factor();
                let close = view.ui.close;
                let action = view.ui.page.action.take();
                if !self.ready {
                    self.ready = true;
                    self.send(events, Client::Ready(VERSION));
                }
                if close {
                    self.request_close(events);
                    return;
                }
                if let Some(msg) = action {
                    self.send(events, msg);
                }
                if self.smoke {
                    self.frames += 1;
                    if self.frames == 1 {
                        println!(
                            "First present: {:?}, scale: {}",
                            self.started.elapsed(),
                            scale
                        );
                        self.stop_at = Some(Instant::now() + Duration::from_secs(2));
                    }
                }
            }
            _ => {
                match event {
                    WindowEvent::ScaleFactorChanged { .. } => view.geometry.reset_scale(),
                    WindowEvent::Resized(_) if self.ready => view.observe_size(),
                    _ => {}
                }
                if view.input.on_window_event(&view.window, &event).repaint {
                    view.window.request_redraw();
                }
            }
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let now = Instant::now();
        if self.stop_at.is_some_and(|t| now >= t) {
            events.exit();
            return;
        }
        let Some(view) = &mut self.view else { return };
        if view.repaint.is_some_and(|t| now >= t) {
            view.repaint = None;
            view.window.request_redraw();
        }
        let save = if view.geometry.deadline().is_some_and(|t| now >= t) {
            view.geometry.flush()
        } else {
            None
        };
        if view.ui.page.requests.expire(now) {
            view.window.request_redraw();
        }
        let wake = view
            .repaint
            .into_iter()
            .chain(self.stop_at)
            .chain(view.geometry.deadline())
            .chain(view.ui.page.requests.deadline())
            .min();
        if let Some(size) = save {
            self.send(events, Client::SetWindowSize(size));
        }
        events.set_control_flow(wake.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}

fn connect(events: &EventLoop<Host>) -> Result<(Snapshot, SyncSender<Client>)> {
    if io::stdin().is_terminal() || io::stdout().is_terminal() {
        return Err("Start the live panel from BatterySentry.exe".into());
    }
    let Host::Start {
        version: VERSION,
        state,
    } = Host::receive(io::stdin().lock())?
    else {
        return Err("Missing or incompatible host handshake".into());
    };
    let proxy = events.create_proxy();
    thread::Builder::new()
        .name("host-receive".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            while let Ok(msg) = Host::receive(&mut input) {
                if proxy.send_event(msg).is_err() {
                    return;
                }
            }
            let _ = proxy.send_event(Host::Close);
        })?;
    let proxy = events.create_proxy();
    let (tx, rx) = mpsc::sync_channel::<Client>(8);
    thread::Builder::new()
        .name("host-send".into())
        .spawn(move || {
            let mut output = io::stdout().lock();
            for cmd in rx {
                if cmd.send(&mut output).is_err() {
                    let _ = proxy.send_event(Host::Close);
                    break;
                }
            }
        })?;
    Ok((state, tx))
}

fn main() -> Result<()> {
    let (smoke, live) = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [arg] if arg == "--preview" => (false, false),
        [arg] if arg == "--smoke-test" => (true, false),
        [arg] if arg == "--live" => (false, true),
        [arg] if arg == "--benchmark" => return software::benchmark(),
        _ => {
            return Err(
                "Open via BatterySentry.exe or use --preview, --smoke-test or --benchmark.".into(),
            );
        }
    };
    let started = Instant::now();
    let events = EventLoop::<Host>::with_user_event().build()?;
    let (initial, tx) = if live {
        let (state, sender) = connect(&events)?;
        (Some(state), Some(sender))
    } else {
        (None, None)
    };
    let mut app = App {
        initial,
        tx,
        ready: false,
        closing: false,
        view: None,
        failure: None,
        started,
        smoke,
        frames: 0,
        stop_at: smoke.then_some(started + Duration::from_secs(10)),
    };
    events.run_app(&mut app)?;
    if let Some(e) = app.failure {
        return Err(e);
    }
    if smoke {
        if app.frames == 0 {
            return Err("No frame presented".into());
        }
        println!("Frames presented during smoke test: {}", app.frames);
    }
    Ok(())
}
