mod rooms;

use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tungstenite::handshake::server::{Request, Response};
use tungstenite::{Error, Message, WebSocket};

use rooms::{JoinOutcome, Rooms, gone_frame, hello_frame, paired_frame};

const POLL: Duration = Duration::from_millis(10);

fn main() {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:9345".to_string());
    let listener = TcpListener::bind(&addr).expect("bind relay address");
    println!("relay listening on ws://{addr}/<room>");
    let rooms = Arc::new(Mutex::new(Rooms::default()));
    let ids = Arc::new(AtomicU64::new(1));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let rooms = rooms.clone();
        let id = ids.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            let _ = serve(stream, rooms, id);
        });
    }
}

fn serve(stream: TcpStream, rooms: Arc<Mutex<Rooms>>, id: u64) -> Result<(), Box<Error>> {
    let mut room_name = String::new();
    // tungstenite's Callback trait fixes the closure signature; its
    // ErrorResponse-sized Err cannot be boxed away.
    #[allow(clippy::result_large_err)]
    let accept = tungstenite::accept_hdr(stream, |req: &Request, resp: Response| {
        room_name = req.uri().path().trim_matches('/').to_string();
        Ok(resp)
    });
    let Ok(mut ws) = accept else {
        return Ok(());
    };
    // Polling timeout only after the (blocking) handshake completed.
    ws.get_ref().set_read_timeout(Some(POLL)).ok();
    if room_name.is_empty() {
        return Ok(ws.close(None)?);
    }

    let (tx, rx) = channel::<Vec<u8>>();
    let seated = {
        let mut r = rooms.lock().unwrap();
        match r.join(&room_name, id, tx) {
            JoinOutcome::Seated { player, filled } => {
                let members = r.members(&room_name);
                members[usize::from(player)].send(hello_frame(player)).ok();
                if filled {
                    for m in &members {
                        m.send(paired_frame()).ok();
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

    let result = pump(&mut ws, &rx, &rooms, &room_name, id);
    if let Some(other) = rooms.lock().unwrap().leave(&room_name, id) {
        other.send(gone_frame()).ok();
    }
    result
}

fn pump(
    ws: &mut WebSocket<TcpStream>,
    rx: &std::sync::mpsc::Receiver<Vec<u8>>,
    rooms: &Arc<Mutex<Rooms>>,
    room: &str,
    id: u64,
) -> Result<(), Box<Error>> {
    loop {
        while let Ok(frame) = rx.try_recv() {
            let gone = frame == gone_frame();
            ws.send(Message::Binary(frame))?;
            if gone {
                return Ok(ws.close(None)?);
            }
        }
        match ws.read() {
            Ok(Message::Binary(data)) => {
                let target = rooms.lock().unwrap().other(room, id);
                if let Some(out) = target {
                    out.send(data.to_vec()).ok();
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
