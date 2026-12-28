use crate::app;

/// Returns true when a console command consumed the invocation.
pub(crate) fn handle(args: &[String]) -> bool {
    if args.iter().any(|a| a == "--licenses") {
        app::console();
        println!(
            "{}\n\n{}\n\n{}\n\n{}",
            include_str!("../LICENSE"),
            include_str!("../THIRD_PARTY_NOTICES.md"),
            include_str!("../licenses/Apache-2.0.txt"),
            include_str!("../licenses/Receiver-protocol-notices.txt")
        );
        return true;
    }
    if args.iter().any(|a| a == "--help") {
        app::console();
        println!(
            "BatterySentry\n  --background   Start on taskbar\n  --once         Read batteries and exit\n  --list         List HID interfaces\n  --check-devices [DIR]  Validate packs without opening HID devices\n  --reload-devices  Validate and request a live reload\n  --quit         Stop running instance and wait for confirmed exit\n  --licenses     Show receiver protocol licenses\n  --help         Show help"
        );
        return true;
    }
    if let Some(pos) = args.iter().position(|a| a == "--check-devices") {
        app::console();
        let root = args
            .get(pos + 1)
            .map(std::path::PathBuf::from)
            .map_or_else(crate::catalog::Catalog::directory, Ok)
            .unwrap_or_else(|e| fail(e));
        if args.get(pos + 1).is_some() && !root.is_dir() {
            fail(std::io::Error::other(format!(
                "Not a directory: {}",
                root.display()
            )));
        }
        match crate::catalog::Catalog::load(&root) {
            Ok(catalog) => println!("{}: {}", root.display(), catalog.summary()),
            Err(e) => fail(e),
        }
        return true;
    }
    if args.iter().any(|a| a == "--reload-devices") {
        app::console();
        let root = crate::catalog::Catalog::directory().unwrap_or_else(|e| fail(e));
        let catalog = crate::catalog::Catalog::load(&root).unwrap_or_else(|e| fail(e));
        app::request_pack_reload().unwrap_or_else(|e| fail(e));
        println!(
            "Reload queued. Check the device panel settings for the result. {}",
            catalog.summary()
        );
        return true;
    }
    if args.iter().any(|a| a == "--quit") {
        app::console();
        app::request_quit().unwrap_or_else(|e| fail(e));
        return true;
    }
    if args.iter().any(|a| a == "--list") {
        app::console();
        match battery_hid::enumerate() {
            Ok(devices) => {
                for d in devices {
                    println!(
                        "{:04X}:{:04X} page={:04X} usage={:04X} in={} out={} feature={} {}\n  {}",
                        d.vid,
                        d.pid,
                        d.page,
                        d.usage,
                        d.input_len,
                        d.output_len,
                        d.feature_len,
                        d.product,
                        d.path
                    );
                }
            }
            Err(e) => fail(e),
        }
        return true;
    }
    if args.iter().any(|a| a == "--once") {
        app::console();
        let readings = match battery_hid::scan() {
            Ok(readings) => readings,
            Err(e) => fail(e),
        };
        for r in readings {
            println!(
                "{}: {} [{}] {}",
                r.name,
                r.value_text(),
                r.identity,
                r.detail.text()
            );
        }
        return true;
    }
    false
}

fn fail(error: std::io::Error) -> ! {
    eprintln!("{error}");
    std::process::exit(1)
}
