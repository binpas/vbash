// SPDX-License-Identifier: GPL-3.0-only

//! OSC: incoming messages as control values, and control values sent out.

use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};

use rosc::{OscPacket, OscType};

use super::{ControlModule, FrameTime};

/// One OSC message, reduced to its address and first numeric argument.
#[derive(Clone, Debug, PartialEq)]
pub struct OscMessage {
    pub address: String,
    /// 0..1: floats as sent (clamped), integers / 127, booleans 0 or 1. `None` without a numeric argument.
    pub value: Option<f32>,
}

impl OscMessage {
    /// Every message in a UDP packet, bundles flattened. Malformed packets give none.
    pub fn decode(bytes: &[u8]) -> Vec<OscMessage> {
        let mut messages = Vec::new();
        if let Ok((_, packet)) = rosc::decoder::decode_udp(bytes) { flatten(packet, &mut messages); }
        messages
    }
}

fn flatten(packet: OscPacket, into: &mut Vec<OscMessage>) {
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
        OscPacket::Bundle(b) => for p in b.content { flatten(p, into) },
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

/// Settings: target (host:port) and address prefix. Inputs a, b, c, d go out as `<prefix>/a` … when they change.
pub struct OscOut {
    socket: Option<(UdpSocket, SocketAddr)>,
    address: String,
    sent: [f32; 4],
}

/// The smallest change worth sending.
const CHANGE: f32 = 1.0 / 1000.0;

impl OscOut {
    pub fn new(target: &str, address: &str) -> (Self, Result<(), String>) {
        let bad = || format!("OSC target '{target}' is not host:port");
        let socket = target.to_socket_addrs().ok().and_then(|mut addrs| addrs.next()).ok_or_else(bad).and_then(|to| {
            let socket = UdpSocket::bind(if to.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).map_err(|e| e.to_string())?;
            socket.set_nonblocking(true).map_err(|e| e.to_string())?;
            Ok((socket, to))
        });
        let address = address.trim_end_matches('/').to_owned();
        match socket {
            Ok(socket) => (Self { socket: Some(socket), address, sent: [f32::NAN; 4] }, Ok(())),
            Err(error) => (Self { socket: None, address, sent: [f32::NAN; 4] }, Err(error)),
        }
    }
}

impl ControlModule for OscOut {
    fn process(&mut self, _: &FrameTime, _: &[f32], inputs: &[Option<f32>], _: &mut [f32]) {
        let Some((socket, to)) = &self.socket else { return };
        for (k, name) in ["a", "b", "c", "d"].into_iter().enumerate() {
            let Some(value) = inputs.get(k).copied().flatten() else { continue };
            if (value - self.sent[k]).abs() <= CHANGE { continue; }
            self.sent[k] = value;
            let message = OscPacket::Message(rosc::OscMessage { addr: format!("{}/{name}", self.address), args: vec![OscType::Float(value)] });
            if let Ok(bytes) = rosc::encoder::encode(&message) { let _ = socket.send_to(&bytes, to); }
        }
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

    #[test]
    fn messages_decode_and_drive_the_osc_module() {
        assert_eq!(OscMessage::decode(&packet("/1/fader1", vec![OscType::Float(0.25)])),
            [OscMessage { address: "/1/fader1".into(), value: Some(0.25) }]);
        assert_eq!(OscMessage::decode(&packet("/x", vec![OscType::Int(127)]))[0].value, Some(1.0));
        assert_eq!(OscMessage::decode(&packet("/x", vec![OscType::String("hi".into())]))[0].value, None);
        assert!(OscMessage::decode(b"garbage").is_empty());
        let mut module = OscModule::new("/1/*");
        let mut out = [0.0; 3];
        module.process(&frame(vec![OscMessage { address: "/1/push".into(), value: Some(0.8) }]), &[], &[], &mut out);
        assert_eq!(out, [0.8, 1.0, 1.0]);
        module.process(&frame(vec![OscMessage { address: "/2/push".into(), value: Some(0.1) }]), &[], &[], &mut out);
        assert_eq!(out, [0.8, 1.0, 0.0]);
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
        assert_eq!(OscMessage::decode(&buf[..n]), [OscMessage { address: "/vbash/a".into(), value: Some(0.5) }]);
        listener.set_nonblocking(true).unwrap();
        assert!(listener.recv(&mut buf).is_err(), "an unchanged value is not sent again");
        assert_eq!(OscOut::new("nowhere", "/x").1.unwrap_err(), "OSC target 'nowhere' is not host:port");
    }
}
