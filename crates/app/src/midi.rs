// SPDX-License-Identifier: GPL-3.0-only

//! MIDI control changes from every input port.

use midir::{MidiInput, MidiInputConnection};

/// (channel, cc, value)
pub type Cc = (u8, u8, u8);

pub struct Midi {
    connections: Vec<(String, MidiInputConnection<()>)>,
    tx: async_channel::Sender<Cc>,
}

impl Midi {
    /// Connects to every input port; the receiver gets their control changes.
    pub fn start() -> (Midi, async_channel::Receiver<Cc>) {
        let (tx, rx) = async_channel::unbounded();
        let mut midi = Midi { connections: Vec::new(), tx };
        midi.rescan();
        (midi, rx)
    }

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
                if let [status @ 0xB0..=0xBF, cc, value, ..] = *message { let _ = tx.try_send((status & 0x0F, cc, value)); }
            }, ());
            if let Ok(connection) = connected { self.connections.push((name, connection)); }
        }
    }
}
