use super::{
    Collection, Format, LastSample, ListenerEvent, Report, format, path_number, reading, title,
};
use crate::hid::{
    Interface,
    passive::{Control, PassiveRead, Wake},
};
use std::{io, sync::mpsc::Receiver, time::Instant};

struct Listener {
    info: Interface,
    generation: u64,
    read: PassiveRead,
    kind: Format,
    last: LastSample,
    name: String,
    slot: String,
}

impl Listener {
    fn open(info: Interface, generation: u64) -> io::Result<Self> {
        let kind = format(&info).ok_or_else(|| io::Error::other("Unknown passive protocol"))?;
        let read = PassiveRead::open(&info)?;
        let slot = if matches!(kind, Format::Steam) {
            format!("slot:{}", path_number(&info.path, "&mi_").unwrap_or(0))
        } else {
            "device".into()
        };
        Ok(Self {
            info,
            generation,
            read,
            kind,
            last: LastSample::default(),
            name: title(kind, &[]).into(),
            slot,
        })
    }

    fn receive(&mut self, deliver: &impl Fn(ListenerEvent)) -> io::Result<()> {
        let bytes = self.read.complete()?;
        let at = Instant::now();
        if let Some(sample) = self.last.update(self.kind, bytes, at) {
            if matches!(self.kind, Format::Beken) {
                let name = title(self.kind, bytes);
                if self.name != name {
                    self.name = name.to_owned();
                }
            }
            let mut row = reading(&self.info, &self.slot, &self.name, sample);
            row.observed_at = self.last.observed_at;
            deliver(ListenerEvent::Packet(Report {
                path: self.info.path.clone(),
                generation: self.generation,
                at,
                row,
            }));
        }
        self.read.submit()
    }
}

pub(super) fn run(
    control: Control,
    updates: Receiver<Option<Vec<Collection>>>,
    deliver: impl Fn(ListenerEvent),
) -> io::Result<()> {
    let mut active = Vec::<Listener>::new();
    'listen: loop {
        match control.wait(active.iter().map(|listener| &listener.read))? {
            Wake::Shutdown => break,
            Wake::Changed => {
                for update in updates.try_iter() {
                    let Some(infos) = update else { break 'listen };
                    let retained = |listener: &Listener| {
                        infos.iter().any(|(_, id)| *id == listener.generation)
                    };
                    for listener in active.iter().filter(|listener| !retained(listener)) {
                        listener.read.cancel();
                    }
                    active.retain(retained);
                    for (info, generation) in infos {
                        if active
                            .iter()
                            .any(|listener| listener.generation == generation)
                        {
                            continue;
                        }
                        let path = info.path.clone();
                        match Listener::open(info, generation) {
                            Ok(listener) => active.push(listener),
                            Err(_) => deliver(ListenerEvent::Lost { path, generation }),
                        }
                    }
                }
            }
            Wake::Rotate(n) => active.rotate_left(n),
            Wake::Read(index) => {
                // WaitForMultipleObjects favors the lowest index. Move a handled
                // collection to the back so a busy device cannot starve others.
                let mut listener = active.remove(index);
                if listener.receive(&deliver).is_ok() {
                    active.push(listener);
                } else {
                    deliver(ListenerEvent::Lost {
                        path: listener.info.path,
                        generation: listener.generation,
                    });
                }
            }
        }
    }
    // Request every cancellation before waiting for the first driver to drain.
    for listener in &active {
        listener.read.cancel();
    }
    Ok(())
}
