use super::*;
pub fn run(args: &[String]) -> io::Result<()> {
    // SAFETY: the App Box is kept alive until all windows are destroyed and the
    // reader thread has stopped. Native classes and handles belong to this thread.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance_name = desktop_instance_name()?;
        let mutex = Handle::new(CreateMutexW(ptr::null(), 0, wide(&instance_name).as_ptr()))?;
        let existing = GetLastError() == ERROR_ALREADY_EXISTS;
        let quit = args.iter().any(|a| a == "--quit");
        if existing || quit {
            let mut host = FindWindowW(wide(CLASS).as_ptr(), wide(&instance_name).as_ptr());
            if existing && host.is_null() {
                for _ in 0..40 {
                    thread::sleep(Duration::from_millis(50));
                    host = FindWindowW(wide(CLASS).as_ptr(), wide(&instance_name).as_ptr());
                    if !host.is_null() {
                        break;
                    }
                }
            }
            if !host.is_null() && (quit || !args.iter().any(|a| a == "--background")) {
                if !quit {
                    let mut process_id = 0;
                    GetWindowThreadProcessId(host, &mut process_id);
                    AllowSetForegroundWindow(process_id);
                }
                if PostMessageW(host, if quit { WM_EXIT } else { WM_OPEN }, 0, 0) == 0 {
                    return Err(error("Notify running BatterySentry instance"));
                }
            } else if existing && !quit && !args.iter().any(|a| a == "--background") {
                return Err(io::Error::other(
                    "The running BatterySentry window is not available on this desktop",
                ));
            }
            return Ok(());
        }
        if let Err(error) = startup::migrate() {
            eprintln!("Could not migrate sign-in shortcut: {error}");
        }
        let hinst = GetModuleHandleW(ptr::null());
        for class in [CLASS, PANEL_CLASS, taskbar::WIDGET_CLASS] {
            let class_name = wide(class);
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(procedure),
                hInstance: hinst,
                hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                hIcon: LoadIconW(hinst, ptr::without_provenance::<u16>(1)),
                hIconSm: LoadIconW(hinst, ptr::without_provenance::<u16>(1)),
                lpszClassName: class_name.as_ptr(),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err(error("Register window class"));
            }
        }
        let app = Box::new(RefCell::new(App::new()));
        app.borrow_mut().context = &*app;
        app.borrow_mut().taskbar = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        let host = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            wide(CLASS).as_ptr(),
            wide(&instance_name).as_ptr(),
            0,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            (&*app as *const RefCell<App>).cast(),
        );
        if host.is_null() {
            return Err(error("Create tray host"));
        }
        let mut state = app.borrow_mut();
        state.host = host;
        match Worker::new(host) {
            Ok(worker) => state.worker = Some(worker),
            Err(e) => {
                DestroyWindow(host);
                return Err(e);
            }
        }
        state.widget.tracker = Some(taskbar::Tracker::new(host)?);
        state.request_layout();
        if SetTimer(host, 1, state.cfg.interval * 1000, None) == 0 {
            state.destroy_widget();
            DestroyWindow(host);
            return Err(error("Start refresh timer"));
        }
        state.tray = Some(tray::TrayIcon::new(host));
        state.sync_tray();
        state.refresh();
        if !args.iter().any(|a| a == "--background") {
            state.open_panel();
        }
        drop(state);
        let mut msg = MSG::default();
        let result = loop {
            match GetMessageW(&mut msg, ptr::null_mut(), 0, 0) {
                -1 => break Err(error("Windows message loop")),
                0 => break Ok(()),
                _ => {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        };
        let mut state = app.borrow_mut();
        state.tray.take();
        state.destroy_widget();
        state.renderer.release_target();
        if IsWindow(state.panel) != 0 {
            DestroyWindow(state.panel);
        }
        if IsWindow(host) != 0 {
            DestroyWindow(host);
        }
        if let Some(tracker) = state.widget.tracker.take() {
            tracker.shutdown();
        }
        // Stop worker before releasing App storage or the singleton mutex.
        if let Some(worker) = state.worker.take() {
            worker.shutdown();
        }
        drop(state);
        drop(app);
        drop(mutex);
        result
    }
}
