use crate::{app, hid, scan};

/// Returns true when a console command consumed the invocation.
pub(crate) fn handle(args: &[String]) -> bool {
    if args.iter().any(|a| a == "--licenses") {
        app::console();
        println!(
            "{}\n\n{}\n\n{}\n\n{}",
            include_str!("../LICENSE"),
            include_str!("../THIRD_PARTY_NOTICES.md"),
            include_str!("../licenses/BrimDeck-Apache-2.0.txt"),
            include_str!("../licenses/Receiver-protocol-notices.txt")
        );
        return true;
    }
    if args.iter().any(|a| a == "--help") {
        app::console();
        println!(
            "BatterySentry\n  --background   Start on taskbar\n  --once         Read batteries and exit\n  --list         List HID interfaces\n  --quit         Stop running instance\n  --licenses     Show receiver protocol licenses\n  --help         Show help"
        );
        return true;
    }
    if args.iter().any(|a| a == "--list") {
        app::console();
        match hid::enumerate() {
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
        let readings = match scan::scan() {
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
