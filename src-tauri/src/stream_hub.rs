use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::Message;

const MAX_GROUP_BYTES: usize = 32 * 1024 * 1024;
const MAX_BACKLOG_FRAMES: usize = 90;

#[derive(Default)]
struct HubState {
    config: Option<Bytes>,
    group: Vec<Bytes>,
    group_bytes: usize,
    group_id: u64,
    raw: Option<Bytes>,
    raw_id: u64,
    presented: bool,
    keyframe_pending: bool,
}

impl HubState {
    fn drop_group(&mut self) {
        self.group.clear();
        self.group_bytes = 0;
        self.group_id += 1;
    }
}

#[derive(Default)]
pub(crate) struct Cursor {
    group_id: u64,
    sent: usize,
    raw_id: u64,
}

pub(crate) struct StreamHub {
    state: Mutex<HubState>,
    revision: watch::Sender<u64>,
    keyframe_requests: watch::Sender<u64>,
    geometry: watch::Sender<(u32, u32)>,
    frames: AtomicU32,
}

impl StreamHub {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(HubState { presented: true, ..HubState::default() }),
            revision: watch::channel(0).0,
            keyframe_requests: watch::channel(0).0,
            geometry: watch::channel((0, 0)).0,
            frames: AtomicU32::new(0),
        })
    }

    pub(crate) fn set_geometry(&self, size: (u32, u32)) {
        self.geometry.send_if_modified(|current| {
            let changed = *current != size;
            *current = size;
            changed
        });
    }

    pub(crate) fn geometry(&self) -> watch::Receiver<(u32, u32)> {
        self.geometry.subscribe()
    }

    pub(crate) fn take_frame_count(&self) -> u32 {
        self.frames.swap(0, Ordering::Relaxed)
    }

    pub(crate) fn is_presented(&self) -> bool {
        self.lock().presented
    }

    fn lock(&self) -> MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn announce(&self) {
        self.revision.send_modify(|value| *value += 1);
    }

    fn want_keyframe(&self, state: &mut HubState) {
        if !state.keyframe_pending {
            state.keyframe_pending = true;
            self.keyframe_requests.send_modify(|value| *value += 1);
        }
    }

    pub(crate) fn keyframe_requests(&self) -> watch::Receiver<u64> {
        self.keyframe_requests.subscribe()
    }

    pub(crate) fn request_keyframe(&self) {
        let mut state = self.lock();
        state.drop_group();
        self.want_keyframe(&mut state);
    }

    pub(crate) fn begin_link(&self) {
        let mut state = self.lock();
        state.config = None;
        state.raw = None;
        state.keyframe_pending = false;
        state.drop_group();
    }

    pub(crate) fn publish_config(&self, packet: Bytes) {
        let mut state = self.lock();
        state.drop_group();
        state.config = Some(packet);
    }

    pub(crate) fn publish_frame(&self, is_keyframe: bool, packet: Bytes) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        {
            let mut state = self.lock();
            if is_keyframe {
                state.drop_group();
                state.keyframe_pending = false;
            } else if state.group.is_empty() {
                self.want_keyframe(&mut state);
                return;
            }
            state.group_bytes += packet.len();
            state.group.push(packet);
            if state.group_bytes > MAX_GROUP_BYTES {
                state.drop_group();
                self.want_keyframe(&mut state);
                return;
            }
        }
        self.announce();
    }

    pub(crate) fn publish_raw(&self, packet: Bytes) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        {
            let mut state = self.lock();
            state.raw = Some(packet);
            state.raw_id += 1;
        }
        self.announce();
    }

    pub(crate) fn set_presented(&self, presented: bool) {
        {
            let mut state = self.lock();
            if state.presented == presented {
                return;
            }
            state.presented = presented;
            if presented && state.config.is_some() {
                state.drop_group();
                self.want_keyframe(&mut state);
            }
        }
        self.announce();
    }

    pub(crate) fn take(&self, cursor: &mut Cursor) -> Vec<Bytes> {
        let mut state = self.lock();
        let mut out = Vec::new();
        if !state.presented {
            return out;
        }
        if cursor.raw_id != state.raw_id {
            cursor.raw_id = state.raw_id;
            out.extend(state.raw.clone());
        }
        if state.group.is_empty() {
            return out;
        }
        let joining = cursor.group_id != state.group_id;
        let sent = if joining { 0 } else { cursor.sent };
        if state.group.len() - sent > MAX_BACKLOG_FRAMES {
            state.drop_group();
            self.want_keyframe(&mut state);
            return out;
        }
        if joining {
            out.extend(state.config.clone());
        }
        out.extend_from_slice(&state.group[sent..]);
        cursor.group_id = state.group_id;
        cursor.sent = state.group.len();
        out
    }
}

pub(crate) fn access_token() -> Result<String, String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut raw = [0u8; 16];
    SystemRandom::new()
        .fill(&mut raw)
        .map_err(|_| "o sistema nao gerou o token do espelho".to_owned())?;
    Ok(raw.iter().map(|byte| format!("{byte:02x}")).collect())
}

async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|value| *value).await;
}

pub(crate) fn serve(
    hub: Arc<StreamHub>,
    listener: TcpListener,
    token: String,
    on_text: Arc<dyn Fn(&str) + Send + Sync>,
    mut stop: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                _ = stopped(&mut stop) => return,
                accepted = listener.accept() => accepted,
            };
            let Ok((stream, _)) = accepted else { continue };
            tokio::spawn(serve_client(
                Arc::clone(&hub),
                stream,
                format!("/{token}"),
                Arc::clone(&on_text),
                stop.clone(),
            ));
        }
    });
}

async fn serve_client(
    hub: Arc<StreamHub>,
    stream: TcpStream,
    path: String,
    on_text: Arc<dyn Fn(&str) + Send + Sync>,
    mut stop: watch::Receiver<bool>,
) {
    let _ = stream.set_nodelay(true);
    let authorize = |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        if request.uri().path() == path {
            return Ok(response);
        }
        let mut refusal = ErrorResponse::new(None);
        *refusal.status_mut() = StatusCode::FORBIDDEN;
        Err(refusal)
    };
    let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, authorize).await else {
        return;
    };
    let (mut sink, mut source) = socket.split();
    let mut revision = hub.revision.subscribe();

    let deliver = async {
        let mut cursor = Cursor::default();
        loop {
            for packet in hub.take(&mut cursor) {
                if sink.send(Message::Binary(packet)).await.is_err() {
                    return;
                }
            }
            if revision.changed().await.is_err() {
                return;
            }
        }
    };
    let listen = async {
        while let Some(Ok(message)) = source.next().await {
            match message {
                Message::Text(text) => on_text(&text),
                Message::Close(_) => return,
                _ => {}
            }
        }
    };
    tokio::select! {
        _ = stopped(&mut stop) => {}
        _ = deliver => {}
        _ = listen => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(value: &str) -> Bytes {
        Bytes::from(value.to_owned())
    }

    fn drain(hub: &StreamHub, cursor: &mut Cursor) -> Vec<String> {
        hub.take(cursor)
            .into_iter()
            .map(|bytes| String::from_utf8(bytes.to_vec()).unwrap())
            .collect()
    }

    #[test]
    fn a_client_receives_every_frame_of_a_group_in_order() {
        let hub = StreamHub::new();
        let mut cursor = Cursor::default();
        hub.publish_config(packet("cfg"));
        hub.publish_frame(true, packet("k1"));
        hub.publish_frame(false, packet("d1"));
        assert_eq!(drain(&hub, &mut cursor), ["cfg", "k1", "d1"]);
        hub.publish_frame(false, packet("d2"));
        hub.publish_frame(false, packet("d3"));
        assert_eq!(drain(&hub, &mut cursor), ["d2", "d3"]);
        assert!(drain(&hub, &mut cursor).is_empty());
    }

    #[test]
    fn a_slow_client_jumps_to_the_newest_group_instead_of_losing_frames_inside_one() {
        let hub = StreamHub::new();
        let mut cursor = Cursor::default();
        hub.publish_config(packet("cfg"));
        hub.publish_frame(true, packet("k1"));
        assert_eq!(drain(&hub, &mut cursor), ["cfg", "k1"]);
        hub.publish_frame(false, packet("d1"));
        hub.publish_frame(true, packet("k2"));
        hub.publish_frame(false, packet("d2"));
        assert_eq!(drain(&hub, &mut cursor), ["cfg", "k2", "d2"]);
    }

    #[test]
    fn a_backlog_asks_the_encoder_for_one_keyframe_and_resumes_there() {
        let hub = StreamHub::new();
        let mut requests = hub.keyframe_requests();
        requests.borrow_and_update();
        let mut cursor = Cursor::default();
        hub.publish_config(packet("cfg"));
        hub.publish_frame(true, packet("k1"));
        for _ in 0..=MAX_BACKLOG_FRAMES {
            hub.publish_frame(false, packet("d"));
        }
        assert!(drain(&hub, &mut cursor).is_empty());
        assert!(requests.has_changed().unwrap());
        requests.borrow_and_update();

        hub.publish_frame(false, packet("orphan"));
        assert!(drain(&hub, &mut cursor).is_empty());
        assert!(!requests.has_changed().unwrap(), "one request is enough");

        hub.publish_frame(true, packet("k2"));
        assert_eq!(drain(&hub, &mut cursor), ["cfg", "k2"]);
    }

    #[test]
    fn a_new_link_never_continues_the_previous_group() {
        let hub = StreamHub::new();
        let mut cursor = Cursor::default();
        hub.publish_config(packet("old"));
        hub.publish_frame(true, packet("k1"));
        drain(&hub, &mut cursor);

        hub.begin_link();
        hub.publish_frame(false, packet("orphan"));
        assert!(drain(&hub, &mut cursor).is_empty());
        hub.publish_config(packet("new"));
        hub.publish_frame(true, packet("k2"));
        assert_eq!(drain(&hub, &mut cursor), ["new", "k2"]);
    }

    #[test]
    fn a_hidden_window_gets_nothing_and_comes_back_on_a_keyframe() {
        let hub = StreamHub::new();
        let mut requests = hub.keyframe_requests();
        let mut cursor = Cursor::default();
        hub.publish_config(packet("cfg"));
        hub.publish_frame(true, packet("k1"));
        drain(&hub, &mut cursor);
        requests.borrow_and_update();

        hub.set_presented(false);
        hub.publish_frame(false, packet("d1"));
        assert!(drain(&hub, &mut cursor).is_empty());

        hub.set_presented(true);
        assert!(requests.has_changed().unwrap());
        assert!(drain(&hub, &mut cursor).is_empty());
        hub.publish_frame(true, packet("k2"));
        assert_eq!(drain(&hub, &mut cursor), ["cfg", "k2"]);
    }

    #[test]
    fn raw_frames_keep_only_the_newest() {
        let hub = StreamHub::new();
        let mut cursor = Cursor::default();
        hub.publish_raw(packet("f1"));
        hub.publish_raw(packet("f2"));
        assert_eq!(drain(&hub, &mut cursor), ["f2"]);
        assert!(drain(&hub, &mut cursor).is_empty());
    }

    #[tokio::test]
    async fn the_socket_refuses_a_client_without_the_token() {
        let hub = StreamHub::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (stop_tx, stop_rx) = watch::channel(false);
        serve(Arc::clone(&hub), listener, "secret".to_owned(), Arc::new(|_| {}), stop_rx);
        hub.publish_raw(packet("frame"));

        let refused = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/")).await;
        assert!(refused.is_err());

        let (mut socket, _) =
            tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/secret")).await.unwrap();
        let first = socket.next().await.unwrap().unwrap();
        assert_eq!(first.into_data().as_ref(), b"frame");

        stop_tx.send(true).unwrap();
        assert!(!matches!(socket.next().await, Some(Ok(Message::Binary(_)))));
    }
}
