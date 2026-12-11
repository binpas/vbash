// SPDX-License-Identifier: GPL-3.0-only

//! OSC: incoming messages as control values, and control values sent out.

use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::mpsc;

use rosc::{OscPacket, OscType};

use super::{ControlModule, FrameTime};

/// One OSC message, reduced to its address and first numeric argument.
#[derive(Clone, Debug, PartialEq)]
pub struct OscMessage {
    pub address: String,
    /// 0..1: floats as sent (clamped), integers / 127, booleans 0 or 1. `None` without a numeric argument.
    pub value: Option<f32>,
}

/// The deepest bundle nesting a packet may have. Real senders nest one or two levels; the decoder recurses once per level.
const MAX_BUNDLE_DEPTH: usize = 8;

impl OscMessage {
    /// Every message in a UDP packet, bundles flattened. Malformed packets, and packets whose bundles nest deeper than
    /// [`MAX_BUNDLE_DEPTH`], give none.
    pub fn decode(bytes: &[u8]) -> Vec<OscMessage> {
        let mut messages = Vec::new();
        if bundles_nest_within_limit(bytes) && let Ok((_, packet)) = rosc::decoder::decode_udp(bytes) { flatten(packet, &mut messages); }
        messages
    }
}

/// Walks the bundle framing of a packet (`#bundle`, a time tag, then size-prefixed elements) without recursion,
/// to tell whether it nests within [`MAX_BUNDLE_DEPTH`].
fn bundles_nest_within_limit(bytes: &[u8]) -> bool {
    let mut pending = vec![(bytes, 1)];
    while let Some((packet, depth)) = pending.pop() {
        let Some(mut elements) = packet.strip_prefix(b"#bundle\0").and_then(|rest| rest.get(8..)) else { continue };
        if depth > MAX_BUNDLE_DEPTH { return false; }
        while let Some((size, rest)) = elements.split_first_chunk() {
            let Some((element, rest)) = rest.split_at_checked(u32::from_be_bytes(*size) as usize) else { break };
            pending.push((element, depth + 1));
            elements = rest;
        }
    }
    true
}

fn flatten(packet: OscPacket, into: &mut Vec<OscMessage>) {
    let mut pending = vec![packet];
    while let Some(packet) = pending.pop() {
        match packet {
            OscPacket::Message(m) => {
                let value = m.args.iter().find_map(|arg| match *arg {
                    OscType::Float(v) => Some(v),
                    OscType::Double(v) => Some(v as f32),
                    OscType::Int(v) => Some(v as f32 / 127.0),
                    OscType::Long(v) => Some(v as f32 / 127.0),
                    OscType::Bool(v) => Some(if v { 1.0 } else { 0.0 }),
                    _ => None,
                }).map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 });
                into.push(OscMessage { address: m.addr, value });
            }
            // Reversed, so the elements come off the stack in order.
            OscPacket::Bundle(b) => pending.extend(b.content.into_iter().rev()),
        }
    }
}

/// Whether `address` matches a setting: exactly, or by prefix when the setting ends in `*`.
pub fn address_matches(pattern: &str, address: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => address.starts_with(prefix),
        None => address == pattern,
    }
}

/// Setting: address. Outputs: value, gate, trigger.
pub struct OscModule {
    address: String,
    value: f32,
}

impl OscModule {
    pub fn new(address: &str) -> Self { Self { address: address.to_owned(), value: 0.0 } }
}

impl ControlModule for OscModule {
    fn process(&mut self, t: &FrameTime, _: &[f32], _: &[Option<f32>], outputs: &mut [f32]) {
        let mut triggered = false;
        for m in t.osc.iter().filter(|m| address_matches(&self.address, &m.address)) {
            if let Some(value) = m.value { self.value = value; }
            triggered = true;
        }
        outputs.copy_from_slice(&[self.value, if self.value >= 0.5 { 1.0 } else { 0.0 }, if triggered { 1.0 } else { 0.0 }]);
    }
}

/// Where the target of an [`OscOut`] stands: its host name is being looked up, it is open, or it is unusable.
enum Target {
    Resolving(mpsc::Receiver<Result<SocketAddr, String>>),
    Ready(UdpSocket, SocketAddr),
    Failed(String),
}

impl Target {
    fn open(to: SocketAddr) -> Self {
        let socket = UdpSocket::bind(if to.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).and_then(|socket| socket.set_nonblocking(true).map(|()| socket));
        match socket {
            Ok(socket) => Self::Ready(socket, to),
            Err(error) => Self::Failed(error.to_string()),
        }
    }

    /// An address opens at once. A host name is looked up on its own thread with `resolve`, which can take seconds,
    /// and nothing is sent until the address is known.
    fn new(target: &str, resolve: impl FnOnce(&str, u16) -> Option<SocketAddr> + Send + 'static) -> Self {
        if let Ok(to) = target.parse::<SocketAddr>() { return Self::open(to); }
        let Some((host, port)) = target.rsplit_once(':').and_then(|(host, port)| Some((host, port.parse::<u16>().ok()?))).filter(|(host, _)| !host.is_empty())
        else { return Self::Failed(format!("OSC target '{target}' is not host:port")) };
        let (sender, resolved) = mpsc::channel();
        let host = host.to_owned();
        let spawned = std::thread::Builder::new().name("vbash-osc-resolve".into()).spawn(move || {
            let found = resolve(&host, port).ok_or_else(|| format!("OSC host '{host}' not found"));
            let _ = sender.send(found);
        });
        match spawned {
            Ok(_) => Self::Resolving(resolved),
            Err(error) => Self::Failed(error.to_string()),
        }
    }

    /// Takes the address once the lookup has finished.
    fn poll(&mut self) {
        let Self::Resolving(resolved) = self else { return };
        *self = match resolved.try_recv() {
            Ok(Ok(to)) => Self::open(to),
            Ok(Err(error)) => Self::Failed(error),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Self::Failed("The OSC host lookup stopped".into()),
        };
    }
}

fn resolve(host: &str, port: u16) -> Option<SocketAddr> { (host, port).to_socket_addrs().ok()?.next() }

/// Settings: target (host:port) and address prefix. Inputs a, b, c, d go out as `<prefix>/a` … when they change.
pub struct OscOut {
    target: Target,
    address: String,
    sent: [f32; 4],
}

/// The smallest change worth sending.
const CHANGE: f32 = 1.0 / 1000.0;

impl OscOut {
    /// The module, and the error to show when the target is not `host:port`. A host name is looked up in the
    /// background; if that fails, [`ControlModule::error`] says so.
    pub fn new(target: &str, address: &str) -> (Self, Result<(), String>) {
        Self::with_resolver(target, address, resolve)
    }

    fn with_resolver(target: &str, address: &str, resolve: impl FnOnce(&str, u16) -> Option<SocketAddr> + Send + 'static) -> (Self, Result<(), String>) {
        let target = Target::new(target, resolve);
        let result = match &target { Target::Failed(error) => Err(error.clone()), _ => Ok(()) };
        (Self { target, address: address.trim_end_matches('/').to_owned(), sent: [f32::NAN; 4] }, result)
    }
}

impl ControlModule for OscOut {
    fn process(&mut self, _: &FrameTime, _: &[f32], inputs: &[Option<f32>], _: &mut [f32]) {
        self.target.poll();
        let Target::Ready(socket, to) = &self.target else { return };
        for (k, name) in ["a", "b", "c", "d"].into_iter().enumerate() {
            let Some(value) = inputs.get(k).copied().flatten() else { continue };
            if (value - self.sent[k]).abs() <= CHANGE { continue; }
            self.sent[k] = value;
            let message = OscPacket::Message(rosc::OscMessage { addr: format!("{}/{name}", self.address), args: vec![OscType::Float(value)] });
            if let Ok(bytes) = rosc::encoder::encode(&message) { let _ = socket.send_to(&bytes, to); }
        }
    }

    fn error(&self) -> Option<String> {
        match &self.target { Target::Failed(error) => Some(error.clone()), _ => None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(osc: Vec<OscMessage>) -> FrameTime {
        FrameTime { dt: 1.0 / 60.0, time: 0.0, audio: None, midi: Vec::new(), osc, beats: 0.0, bpm: 120.0 }
    }

    fn packet(addr: &str, args: Vec<OscType>) -> Vec<u8> {
        rosc::encoder::encode(&OscPacket::Message(rosc::OscMessage { addr: addr.into(), args })).unwrap()
    }

    fn message(address: &str, value: Option<f32>) -> OscMessage { OscMessage { address: address.into(), value } }

    /// `depth` bundles around one message, framed by hand: building it with `rosc` would recurse as the decoder does.
    fn nested(depth: usize) -> Vec<u8> {
        let mut bytes = packet("/deep", vec![OscType::Float(0.5)]);
        for _ in 0..depth {
            let mut bundle = b"#bundle\0".to_vec();
            bundle.extend([0, 0, 0, 0, 0, 0, 0, 1]);
            bundle.extend((bytes.len() as u32).to_be_bytes());
            bundle.extend_from_slice(&bytes);
            bytes = bundle;
        }
        bytes
    }

    #[test]
    fn messages_decode_and_drive_the_osc_module() {
        let value = |arg| OscMessage::decode(&packet("/x", vec![arg]))[0].value;
        assert_eq!(OscMessage::decode(&packet("/1/fader1", vec![OscType::Float(0.25)])), [message("/1/fader1", Some(0.25))]);
        // Integers scale by 1/127; 64 is mid-range, not a clamped 1.
        assert_eq!(value(OscType::Int(64)), Some(64.0 / 127.0));
        assert_eq!(value(OscType::Int(127)), Some(1.0));
        assert_eq!(value(OscType::Int(1000)), Some(1.0));
        assert_eq!(value(OscType::Long(32)), Some(32.0 / 127.0));
        assert_eq!(value(OscType::Double(0.5)), Some(0.5));
        assert_eq!(value(OscType::Bool(true)), Some(1.0));
        assert_eq!(value(OscType::Bool(false)), Some(0.0));
        // Out-of-range and non-finite values land inside 0..1.
        assert_eq!(value(OscType::Float(1.5)), Some(1.0));
        assert_eq!(value(OscType::Float(-0.5)), Some(0.0));
        assert_eq!(value(OscType::Int(-5)), Some(0.0));
        assert_eq!(value(OscType::Float(f32::NAN)), Some(0.0));
        assert_eq!(value(OscType::Float(f32::INFINITY)), Some(0.0));
        assert_eq!(value(OscType::String("hi".into())), None);
        // The first numeric argument counts.
        assert_eq!(OscMessage::decode(&packet("/x", vec![OscType::String("hi".into()), OscType::Float(0.75), OscType::Float(0.1)]))[0].value, Some(0.75));
        assert!(OscMessage::decode(b"garbage").is_empty());
        let mut module = OscModule::new("/1/*");
        let mut out = [0.0; 3];
        module.process(&frame(vec![message("/1/push", Some(0.8))]), &[], &[], &mut out);
        assert_eq!(out, [0.8, 1.0, 1.0]);
        module.process(&frame(vec![message("/2/push", Some(0.1))]), &[], &[], &mut out);
        assert_eq!(out, [0.8, 1.0, 0.0]);
    }

    #[test]
    fn bundles_are_flattened_in_order() {
        let msg = |addr: &str, v: f32| OscPacket::Message(rosc::OscMessage { addr: addr.into(), args: vec![OscType::Float(v)] });
        let bundle = |content| OscPacket::Bundle(rosc::OscBundle { timetag: (0, 1).into(), content });
        let bytes = rosc::encoder::encode(&bundle(vec![msg("/a", 0.1), bundle(vec![msg("/b", 0.2), msg("/c", 0.3)]), msg("/d", 0.4)])).unwrap();
        assert_eq!(OscMessage::decode(&bytes),
            [message("/a", Some(0.1)), message("/b", Some(0.2)), message("/c", Some(0.3)), message("/d", Some(0.4))]);
    }

    #[test]
    fn a_bundle_nested_deeper_than_the_limit_is_dropped_without_recursing() {
        assert_eq!(OscMessage::decode(&nested(3)), [message("/deep", Some(0.5))]);
        assert_eq!(OscMessage::decode(&nested(MAX_BUNDLE_DEPTH)), [message("/deep", Some(0.5))]);
        assert!(OscMessage::decode(&nested(MAX_BUNDLE_DEPTH + 1)).is_empty());
        // A hostile datagram that nests thousands deep must not overflow a small stack.
        let bytes = nested(3000);
        let messages = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || OscMessage::decode(&bytes)).unwrap().join().unwrap();
        assert!(messages.is_empty());
    }

    #[test]
    fn osc_out_sends_changed_inputs() {
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
        let (mut out, result) = OscOut::new(&listener.local_addr().unwrap().to_string(), "/vbash/");
        result.unwrap();
        out.process(&frame(Vec::new()), &[], &[Some(0.5), None, None, None], &mut []);
        out.process(&frame(Vec::new()), &[], &[Some(0.5), None, None, None], &mut []);
        let mut buf = [0u8; 256];
        let n = listener.recv(&mut buf).unwrap();
        assert_eq!(OscMessage::decode(&buf[..n]), [message("/vbash/a", Some(0.5))]);
        listener.set_nonblocking(true).unwrap();
        assert!(listener.recv(&mut buf).is_err(), "an unchanged value is not sent again");
        let (out, result) = OscOut::new("nowhere", "/x");
        assert_eq!(result.unwrap_err(), "OSC target 'nowhere' is not host:port");
        assert_eq!(out.error().unwrap(), "OSC target 'nowhere' is not host:port");
    }

    #[test]
    fn a_host_name_is_looked_up_in_the_background() {
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
        let to = listener.local_addr().unwrap();
        let (release, held) = mpsc::channel::<()>();
        // The lookup waits for `release`, so `new` returning at all shows it does not block on it.
        let (mut out, result) = OscOut::with_resolver("synth.local:9000", "/v", move |host, port| {
            assert_eq!((host, port), ("synth.local", 9000));
            held.recv().ok()?;
            Some(to)
        });
        result.unwrap();
        let inputs = [Some(0.5), None, None, None];
        out.process(&frame(Vec::new()), &[], &inputs, &mut []);
        assert!(out.error().is_none());
        listener.set_nonblocking(true).unwrap();
        let mut buf = [0u8; 256];
        assert!(listener.recv(&mut buf).is_err(), "sent before the address was known");
        listener.set_nonblocking(false).unwrap();
        release.send(()).unwrap();
        while matches!(out.target, Target::Resolving(_)) {
            out.process(&frame(Vec::new()), &[], &inputs, &mut []);
            std::thread::yield_now();
        }
        // The value of the frame that found the address goes out; the earlier one was not recorded as sent.
        let n = listener.recv(&mut buf).unwrap();
        assert_eq!(OscMessage::decode(&buf[..n]), [message("/v/a", Some(0.5))]);
    }

    #[test]
    fn a_host_that_does_not_resolve_is_the_modules_error() {
        let (mut out, result) = OscOut::with_resolver("nowhere.invalid:9000", "/v", |_, _| None);
        result.unwrap();
        while out.error().is_none() {
            out.process(&frame(Vec::new()), &[], &[Some(0.5), None, None, None], &mut []);
            std::thread::yield_now();
        }
        assert_eq!(out.error().unwrap(), "OSC host 'nowhere.invalid' not found");
    }
}
