// SPDX-License-Identifier: GPL-3.0-only

//! MIDI notes, control changes and pitch bend from every input port.

use midir::{MidiInput, MidiInputConnection};
use vbash_engine::MidiEvent;

pub struct Midi {
    connections: Vec<(String, MidiInputConnection<()>)>,
    tx: async_channel::Sender<MidiEvent>,
}

impl Midi {
    /// Connects to every input port; the receiver gets their messages.
    pub fn start() -> (Midi, async_channel::Receiver<MidiEvent>) {
        let (tx, rx) = async_channel::unbounded();
        let mut midi = Midi { connections: Vec::new(), tx };
        midi.rescan();
        (midi, rx)
    }

    /// The names of the connected input ports.
    pub fn ports(&self) -> impl Iterator<Item = &str> { self.connections.iter().map(|(name, _)| name.as_str()) }

    /// Connects ports whose names are new and forgets ports that went away.
    pub fn rescan(&mut self) {
        let Ok(probe) = MidiInput::new("vbash") else { return };
        let names: Vec<String> = probe.ports().iter().filter_map(|p| probe.port_name(p).ok()).collect();
        self.connections.retain(|(name, _)| names.contains(name));
        for name in names {
            if self.connections.iter().any(|(known, _)| *known == name) { continue; }
            let Ok(input) = MidiInput::new("vbash") else { return };
            let Some(port) = input.ports().into_iter().find(|p| input.port_name(p).ok().as_ref() == Some(&name)) else { continue };
            let tx = self.tx.clone();
            let connected = input.connect(&port, "vbash-in", move |_, message, _| {
                if let Some(event) = MidiEvent::parse(message) { let _ = tx.try_send(event); }
            }, ());
            if let Ok(connection) = connected { self.connections.push((name, connection)); }
        }
    }
}
