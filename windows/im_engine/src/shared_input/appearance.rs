//! One subscription per TSF process. Only resolved drawing parameters and
//! premultiplied pixels cross this pipe. No skin archive or file requests.
use crate::skin_runtime::{self, Snapshot};
use core_engine::skin::{
    images::{self, Image, Mode, Style},
    parameters::{self, Parameters},
};
use model_ipc::session_pipe::Channel;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::PathBuf,
    sync::{Arc, Weak},
    thread,
    time::{Duration, Instant},
};
use text_render::skin_images::{Cache, Cached, Pixels};

const CHUNK: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);
const HEARTBEAT: &[u8] = b"0";

#[derive(Serialize, Deserialize)]
struct Header {
    parameters: Parameters,
    legacy: bool,
    layers: BTreeMap<String, Layer>,
}

#[derive(Serialize, Deserialize)]
struct Layer {
    style: Style,
    width: u32,
    height: u32,
    index: usize,
}

fn send(channel: &Channel, skin: &Snapshot) -> io::Result<()> {
    let mut assets: Vec<&Arc<Pixels>> = Vec::new();
    let mut layers = BTreeMap::new();
    for (role, cached) in skin.images.iter() {
        let pixels = &cached.pixels;
        let index = assets
            .iter()
            .position(|old| Arc::ptr_eq(old, pixels))
            .unwrap_or_else(|| {
                assets.push(pixels);
                assets.len() - 1
            });
        let mut style = cached.image.style.clone();
        style.resource.clear();
        layers.insert(
            role.clone(),
            Layer {
                style,
                width: pixels.width,
                height: pixels.height,
                index,
            },
        );
    }
    let header = Header {
        parameters: (*skin.parameters).clone(),
        legacy: skin.legacy,
        layers,
    };
    let deadline = Instant::now() + TIMEOUT;
    channel.send(&serde_json::to_vec(&header)?, deadline)?;
    for pixels in assets {
        for chunk in pixels.bgra.chunks(CHUNK) {
            channel.send(chunk, deadline)?;
        }
    }
    Ok(())
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl Layer {
    fn validate(&self, role: &str) -> io::Result<()> {
        let style = &self.style;
        let [l, t, r, b] = style.slice;
        if !images::supports_role("windows", role)
            || !(1..=images::MAX_DIMENSION).contains(&self.width)
            || !(1..=images::MAX_DIMENSION).contains(&self.height)
            || !style.resource.is_empty()
            || !(0.0..=1.0).contains(&style.opacity)
            || style
                .content
                .iter()
                .any(|v| *v > images::max_content_inset("windows", role))
            || l.saturating_add(r) >= self.width
            || t.saturating_add(b) >= self.height
            || (style.mode != Mode::NineSlice && style.slice != [0; 4])
            || (style.mode == Mode::Tile && (self.width < 8 || self.height < 8))
            || (role == "portrait" && (style.content != [0; 4] || style.mode != Mode::Stretch))
        {
            return Err(invalid());
        }
        Ok(())
    }
}

fn receive(channel: &Channel) -> io::Result<Option<Snapshot>> {
    let bytes = channel.wait_for_request()?;
    if bytes == HEARTBEAT {
        return Ok(None);
    }
    if bytes.len() > 16 * 1024 {
        return Err(invalid());
    }
    let Header {
        parameters,
        legacy,
        layers,
    } = serde_json::from_slice(&bytes)?;
    parameters::validate_patch(&parameters.0).map_err(|_| invalid())?;
    let complete = parameters::builtin("plain", false).map_err(|_| invalid())?;
    if !parameters.0.keys().eq(complete.0.keys()) || (legacy && !layers.is_empty()) {
        return Err(invalid());
    }
    let mut cache = Cache::new();
    let mut assets = Vec::new();
    let mut remaining = images::MAX_DECODED as usize;
    let deadline = Instant::now() + TIMEOUT;
    for (role, layer) in layers {
        layer.validate(&role)?;
        let Layer {
            style,
            width,
            height,
            index,
        } = layer;
        if index == assets.len() {
            let length = (width * height * 4) as usize;
            remaining = remaining.checked_sub(length).ok_or_else(invalid)?;
            let mut bgra = Vec::with_capacity(length);
            while bgra.len() < length {
                let chunk = channel.receive(deadline)?;
                if chunk.len() != CHUNK.min(length - bgra.len()) {
                    return Err(invalid());
                }
                bgra.extend_from_slice(&chunk);
            }
            assets.push(Arc::new(Pixels {
                width,
                height,
                bgra,
            }));
        }
        let pixels = assets
            .get(index)
            .filter(|p| p.width == width && p.height == height)
            .ok_or_else(invalid)?;
        let image = Image {
            style,
            width,
            height,
            path: String::new(),
        };
        cache.insert(
            role,
            Cached {
                image,
                pixels: pixels.clone(),
            },
        );
    }
    Ok(Some(Snapshot {
        parameters: Arc::new(parameters),
        legacy,
        images: Arc::new(cache),
    }))
}

pub(super) fn serve(channel: Channel) -> io::Result<()> {
    let mut previous = Weak::new();
    loop {
        if let Some(next) = skin_runtime::wait_for_change(&previous) {
            send(&channel, &next)?;
            previous = Arc::downgrade(&next);
        } else {
            // Detect a closed frontend even if the user never changes skin.
            channel.send(HEARTBEAT, Instant::now() + TIMEOUT)?;
        }
    }
}

// The DLL is pinned. Stop retrying when the last adapter is released, and
// never let a previous subscription publish into its replacement.
pub(super) fn subscribe(helper: PathBuf) -> Arc<()> {
    static ACTIVE: parking_lot::Mutex<Weak<()>> = parking_lot::Mutex::new(Weak::new());
    let mut active = ACTIVE.lock();
    if let Some(lease) = active.upgrade() {
        return lease;
    }
    let lease = Arc::new(());
    let owner = Arc::downgrade(&lease);
    let worker = thread::Builder::new()
        .name("MyWubi frontend appearance".into())
        .spawn(move || {
            while owner.strong_count() != 0 {
                let connection = super::client::endpoint(&helper)
                    .and_then(|(endpoint, _)| endpoint.appearance().connect());
                if let Ok(channel) = connection {
                    while let Ok(update) = receive(&channel) {
                        let _lease = match owner.upgrade() {
                            Some(lease) => lease,
                            None => return,
                        };
                        if let Some(snapshot) = update {
                            skin_runtime::publish(snapshot);
                        }
                    }
                }
                thread::sleep(Duration::from_millis(500));
            }
        });
    if let Err(error) = worker {
        log::warn!("[skin] subscription failed: {error}");
    } else {
        *active = Arc::downgrade(&lease);
    }
    lease
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_engine::skin::images::{Image, Mode, Style};
    use model_ipc::session_pipe::Endpoint;
    use text_render::skin_images::{Cache, Cached, Pixels};

    fn pipe() -> (std::sync::MutexGuard<'static, ()>, Channel, Channel) {
        static PIPE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = PIPE.lock().unwrap_or_else(|e| e.into_inner());
        let endpoint = Endpoint::new(&std::env::current_exe().unwrap())
            .unwrap()
            .appearance();
        let listener = endpoint.listen(true).unwrap();
        let client = endpoint.connect().unwrap();
        assert!(listener.ready().unwrap());
        let server = listener.accept(&endpoint).unwrap();
        (guard, client, server)
    }

    #[test]
    fn shared_skin_rejects_missing_parameters_invalid_layers_and_truncated_pixels() {
        let mut header = Header {
            legacy: false,
            parameters: parameters::builtin("plain", false).unwrap(),
            layers: BTreeMap::new(),
        };
        let (_guard, client, server) = pipe();
        let deadline = Instant::now() + TIMEOUT;
        header.parameters.0.remove("layout");
        server
            .send(&serde_json::to_vec(&header).unwrap(), deadline)
            .unwrap();
        assert!(receive(&client).is_err());
        header.parameters = parameters::builtin("plain", false).unwrap();
        header.layers.insert(
            "background".into(),
            Layer {
                width: 2049,
                height: 4,
                index: 0,
                style: Style {
                    resource: String::new(),
                    mode: Mode::Stretch,
                    slice: [0; 4],
                    content: [0; 4],
                    opacity: 1.0,
                },
            },
        );
        server
            .send(&serde_json::to_vec(&header).unwrap(), deadline)
            .unwrap();
        assert!(matches!(receive(&client),Err(e) if e.kind() == io::ErrorKind::InvalidData));
        header.layers.get_mut("background").unwrap().width = 4;
        server
            .send(&serde_json::to_vec(&header).unwrap(), deadline)
            .unwrap();
        server.send(&[0; 16], deadline).unwrap();
        assert!(receive(&client).is_err());
        server
            .send(&serde_json::to_vec(&header).unwrap(), deadline)
            .unwrap();
        drop(server);
        assert!(matches!(receive(&client), Err(e) if e.kind() != io::ErrorKind::TimedOut));
    }

    #[test]
    fn shared_skin_transfers_large_pixels_once_and_resets_to_legacy() {
        let (_guard, client, server) = pipe();
        let mut parameters = parameters::builtin("jade", false).unwrap();
        parameters.0.insert("layout".into(), "vertical".into());
        let pixels = Arc::new(Pixels {
            width: 1025,
            height: 1024,
            bgra: vec![43; 1025 * 1024 * 4],
        });
        let mut cache = Cache::new();
        for role in ["background", "selected"] {
            cache.insert(
                role.into(),
                Cached {
                    image: Image {
                        path: "private.png".into(),
                        width: pixels.width,
                        height: pixels.height,
                        style: Style {
                            resource: "shared:private".into(),
                            mode: Mode::Stretch,
                            content: [3; 4],
                            slice: [0; 4],
                            opacity: 0.5,
                        },
                    },
                    pixels: pixels.clone(),
                },
            );
        }
        let skin = Snapshot {
            parameters: Arc::new(parameters),
            legacy: false,
            images: Arc::new(cache),
        };
        let worker = std::thread::spawn(move || {
            send(&server, &skin).unwrap();
            let plain = Snapshot {
                legacy: true,
                images: Default::default(),
                ..skin
            };
            send(&server, &plain).unwrap();
        });
        let result = receive(&client).unwrap().unwrap();
        assert_eq!(result.parameters.text("layout"), "vertical");
        let image = &result.images["background"];
        assert!(image.image.path.is_empty() && image.image.style.resource.is_empty());
        assert_eq!(image.image.style.content, [3; 4]);
        assert_eq!(image.pixels.bgra, pixels.bgra);
        assert!(Arc::ptr_eq(
            &image.pixels,
            &result.images["selected"].pixels
        ));
        let plain = receive(&client).unwrap().unwrap();
        assert!(plain.legacy && plain.images.is_empty());
        worker.join().unwrap();
    }
}
