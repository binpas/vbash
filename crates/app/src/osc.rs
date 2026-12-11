// SPDX-License-Identifier: GPL-3.0-only

//! OSC messages from a UDP port, read on their own thread.

use std::{
    io::ErrorKind,
    net::UdpSocket,
    sync::{atomic::{AtomicBool, Ordering}, Arc},
    thread::JoinHandle,
    time::Duration,
};

use vbash_engine::OscMessage;

/// Listens while it lives; dropping it stops the thread and frees the port.
pub struct OscListener {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl OscListener {
    /// Binds every interface on `port` and sends each message to `tx`.
    pub fn start(port: u16, tx: async_channel::Sender<OscMessage>) -> Result<Self, String> {
        let socket = UdpSocket::bind(("0.0.0.0", port)).map_err(|e| format!("OSC port {port}: {e}"))?;
        // A short timeout lets the thread notice `stop` without a message arriving.
        socket.set_read_timeout(Some(Duration::from_millis(200))).map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::Builder::new().name("vbash-osc".into()).spawn(move || {
            let mut buf = vec![0u8; 65536];
            while !stopped.load(Ordering::Relaxed) {
                let n = match socket.recv(&mut buf) {
                    Ok(n) => n,
                    // The read timeout expiring.
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
                    Err(e) => {
                        eprintln!("OSC port {port}: listening stopped: {e}");
                        return;
                    }
                };
                for message in OscMessage::decode(&buf[..n]) {
                    if tx.try_send(message).is_err() { return; }
                }
            }
        }).map_err(|e| e.to_string())?;
        Ok(Self { stop, thread: Some(thread) })
    }
}

impl Drop for OscListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
    }
}
