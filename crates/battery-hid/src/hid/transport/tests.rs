use super::*;
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};
use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS};

// Windows pipes exercise the real OVERLAPPED completion path without sending
// synthetic requests to a physical HID collection. Only the test build uses them.
fn loopback(shutdown: Option<Shutdown>) -> io::Result<Transport> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let name = format!(
        r"\\.\pipe\BatterySentry-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    // SAFETY: one local, non-inheritable instance; the returned handle is owned.
    let rx = unsafe {
        Handle::new(CreateNamedPipeW(
            wide(&name).as_ptr(),
            PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            0,
            ptr::null(),
        ))?
    };
    let tx = open(&name, GENERIC_WRITE, FILE_FLAG_OVERLAPPED)?;
    Transport::from_handles(rx, tx, 64, shutdown)
}

#[test]
fn cancellation_preserves_racing_success_and_real_failures() {
    for cancelled in [false, true] {
        assert_eq!(
            Transport::completion(WAIT_TIMEOUT, cancelled, Ok(17)).unwrap(),
            Some(17)
        );
        let lost = io::Error::from_raw_os_error(ERROR_DEVICE_NOT_CONNECTED as i32);
        assert_eq!(
            Transport::completion(WAIT_TIMEOUT, cancelled, Err(lost))
                .unwrap_err()
                .raw_os_error(),
            Some(ERROR_DEVICE_NOT_CONNECTED as i32)
        );
    }
    let aborted = || Err(io::Error::from_raw_os_error(ERROR_OPERATION_ABORTED as i32));
    assert!(Transport::completion(WAIT_TIMEOUT, false, aborted()).is_err());
    assert_eq!(
        Transport::completion(WAIT_TIMEOUT, true, aborted()).unwrap(),
        None
    );
}

#[test]
fn timed_out_reads_drain_before_reusing_the_event() -> io::Result<()> {
    let channel = loopback(None)?;
    for n in 1..=10 {
        assert_eq!(channel.read(Duration::from_millis(2))?, None);
        channel.write_interrupt(&[n])?;
        assert_eq!(channel.read(Duration::from_secs(1))?, Some(vec![n]));
    }
    Ok(())
}

#[test]
fn blocked_write_times_out_without_stopping_a_sibling_transport() -> io::Result<()> {
    let stop = Shutdown::new()?;
    let blocked = loopback(Some(stop.clone()))?;
    let sibling = loopback(Some(stop))?;
    thread::scope(|scope| -> io::Result<()> {
        let writer = scope.spawn(move || blocked.write_interrupt(&vec![1; 256 * 1024]));
        sibling.write_interrupt(&[24])?;
        assert_eq!(sibling.read(Duration::from_secs(1))?, Some(vec![24]));
        assert_eq!(
            writer.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        Ok(())
    })
}

#[test]
fn shutdown_wakes_waiters_without_interrupting_another_scanner() -> io::Result<()> {
    let stop = Shutdown::new()?;
    let a = loopback(Some(stop.clone()))?;
    let b = loopback(Some(stop.clone()))?;
    let healthy = loopback(Some(Shutdown::new()?))?;
    let started = Instant::now();
    thread::scope(|scope| -> io::Result<()> {
        let readers = [a, b].map(|pipe| scope.spawn(move || pipe.read(Duration::from_secs(10))));
        thread::sleep(Duration::from_millis(30));
        stop.request()?;
        stop.request()?;
        for reader in readers {
            assert_eq!(
                reader.join().unwrap().unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
        }
        Ok(())
    })?;
    assert!(started.elapsed() < Duration::from_secs(3));
    let stopped = loopback(Some(stop))?;
    assert_eq!(
        stopped.write_interrupt(&[1]).unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(
        stopped.get_feature(0, 8).unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    healthy.write_interrupt(&[42])?;
    assert_eq!(healthy.read(Duration::from_secs(1))?, Some(vec![42]));
    Ok(())
}
