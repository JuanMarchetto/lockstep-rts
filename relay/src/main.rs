mod rooms;

use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tungstenite::handshake::server::{Request, Response};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Error, Message, WebSocket};

use rooms::{Handle, JoinOutcome, OUTBOX_CAP, Out, Rooms};

const POLL: Duration = Duration::from_millis(10);
/// A lockstep frame is at most MAX_PAYLOAD plus a small header. This caps
/// what a single message can make the relay allocate.
const MAX_MESSAGE: usize = 32 * 1024;
/// Sockets one relay process serves at a time.
const MAX_CONNECTIONS: u64 = 64;

fn main() {
    // Address precedence: explicit CLI arg, then $PORT on 0.0.0.0 (the contract
    // most free PaaS hosts inject), then the local dev default.
    let addr = std::env::args().nth(1).unwrap_or_else(|| {
        std::env::var("PORT")
            .map(|p| format!("0.0.0.0:{p}"))
            .unwrap_or_else(|_| "127.0.0.1:9345".to_string())
    });
    let listener = TcpListener::bind(&addr).expect("bind relay address");
    println!("relay listening on ws://{addr}/<room>");
    let rooms = Arc::new(Mutex::new(Rooms::default()));
    let ids = Arc::new(AtomicU64::new(1));
    let live = Arc::new(AtomicU64::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        if live.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
            drop(stream);
            continue;
        }
        live.fetch_add(1, Ordering::Relaxed);
        let rooms = rooms.clone();
        let live = live.clone();
        let id = ids.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            let _ = serve(stream, rooms, id);
            live.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

fn is_websocket_upgrade(stream: &TcpStream) -> bool {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut buf = [0u8; 1024];
    let n = stream.peek(&mut buf).unwrap_or(0);
    // Header names/tokens are case-insensitive; the Upgrade token is "websocket".
    buf[..n]
        .windows(9)
        .any(|w| w.eq_ignore_ascii_case(b"websocket"))
}

fn respond_health(mut stream: TcpStream) -> Result<(), Box<Error>> {
    use std::io::Write;
    let body = "relay alive\n";
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    );
    let _ = stream.write_all(resp.as_bytes());
    Ok(())
}

fn serve(stream: TcpStream, rooms: Arc<Mutex<Rooms>>, id: u64) -> Result<(), Box<Error>> {
    // A plain (non-WebSocket) request is a health check or a keep-alive ping
    // (Render's port probe, an uptime monitor). Peek without consuming; if it is
    // not a WebSocket upgrade, answer a tiny 200 and close instead of failing
    // the handshake, so the host sees the relay as live.
    if !is_websocket_upgrade(&stream) {
        return respond_health(stream);
    }

    let mut room_name = String::new();
    let config = WebSocketConfig {
        max_message_size: Some(MAX_MESSAGE),
        max_frame_size: Some(MAX_MESSAGE),
        ..WebSocketConfig::default()
    };
    // tungstenite's Callback trait fixes the closure signature; its
    // ErrorResponse-sized Err cannot be boxed away.
    #[allow(clippy::result_large_err)]
    let accept = tungstenite::accept_hdr_with_config(
        stream,
        |req: &Request, resp: Response| {
            room_name = req.uri().path().trim_matches('/').to_string();
            Ok(resp)
        },
        Some(config),
    );
    let Ok(mut ws) = accept else {
        return Ok(());
    };
    // Polling timeout only after the (blocking) handshake completed.
    ws.get_ref().set_read_timeout(Some(POLL)).ok();
    if room_name.is_empty() {
        return Ok(ws.close(None)?);
    }

    let (tx, rx) = sync_channel::<Out>(OUTBOX_CAP);
    let me = Handle::new(tx, Arc::new(AtomicBool::new(false)));
    let seated = {
        let mut r = rooms.lock().unwrap();
        match r.join(&room_name, id, me.clone()) {
            JoinOutcome::Seated { player, filled } => {
                let members = r.members(&room_name);
                members[usize::from(player)].send(Out::Hello(player));
                if filled {
                    for m in &members {
                        m.send(Out::Paired);
                    }
                }
                true
            }
            JoinOutcome::Refused => false,
        }
    };
    if !seated {
        return Ok(ws.close(None)?);
    }

    let result = pump(&mut ws, &rx, &rooms, &room_name, id, &me);
    if let Some(other) = rooms.lock().unwrap().leave(&room_name, id)
        && !other.send(Out::Gone)
    {
        // A wedged counterpart cannot be told; evict it instead.
        other.kill();
    }
    result
}

fn pump(
    ws: &mut WebSocket<TcpStream>,
    rx: &Receiver<Out>,
    rooms: &Arc<Mutex<Rooms>>,
    room: &str,
    id: u64,
    me: &Handle,
) -> Result<(), Box<Error>> {
    loop {
        if me.is_killed() {
            return Ok(ws.close(None)?);
        }
        while let Ok(out) = rx.try_recv() {
            ws.send(Message::Binary(out.encode()))?;
            if out == Out::Gone {
                return Ok(ws.close(None)?);
            }
        }
        match ws.read() {
            Ok(Message::Binary(data)) => {
                let target = rooms.lock().unwrap().other(room, id);
                if let Some(other) = target
                    && !other.send(Out::Data(data.to_vec()))
                {
                    // Backlogged or gone: evicting beats buffering forever.
                    other.kill();
                    return Ok(ws.close(None)?);
                }
            }
            Ok(Message::Close(_)) => return Ok(()),
            Ok(_) => {}
            Err(Error::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(Error::ConnectionClosed | Error::AlreadyClosed) => return Ok(()),
            Err(e) => return Err(Box::new(e)),
        }
    }
}
