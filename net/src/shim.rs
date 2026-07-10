//! miniquad JS plugin bridge (client/net_shim.js registers the functions).
//!
//! Deliberately primitive FFI: byte pointers into wasm memory and a
//! peek-length/take protocol per frame — no JS-object marshalling layer to
//! version-skew against the vendored bundle.
#![allow(unsafe_code)]

use crate::transport::{RelaySocket, SocketPoll, WsTransport};

unsafe extern "C" {
    fn net_ws_connect(url_ptr: *const u8, url_len: u32) -> i32;
    fn net_ws_state(handle: i32) -> i32;
    fn net_ws_send(handle: i32, ptr: *const u8, len: u32);
    /// Byte length of the next queued frame, or -1 when empty.
    fn net_ws_recv_len(handle: i32) -> i32;
    /// Copies the next frame into `ptr` (recv_len bytes) and pops it.
    fn net_ws_recv_take(handle: i32, ptr: *mut u8);
    fn net_location_search_len() -> u32;
    fn net_location_search_take(ptr: *mut u8);
}

pub struct ShimSocket {
    handle: i32,
}

pub fn connect(url: &str) -> WsTransport<ShimSocket> {
    let handle = unsafe { net_ws_connect(url.as_ptr(), url.len() as u32) };
    WsTransport::new(ShimSocket { handle })
}

/// The page's `location.search`, so the client can read `?room=`.
pub fn location_search() -> String {
    let len = unsafe { net_location_search_len() } as usize;
    let mut buf = vec![0u8; len];
    if len > 0 {
        unsafe { net_location_search_take(buf.as_mut_ptr()) };
    }
    String::from_utf8_lossy(&buf).into_owned()
}

impl RelaySocket for ShimSocket {
    fn poll_frame(&mut self) -> SocketPoll {
        let n = unsafe { net_ws_recv_len(self.handle) };
        if n >= 0 {
            // Unconditional take, including n == 0: peeking without popping
            // would hand the same frame back forever (RelaySocket contract).
            let mut buf = vec![0u8; n as usize];
            unsafe { net_ws_recv_take(self.handle, buf.as_mut_ptr()) };
            return SocketPoll::Frame(buf);
        }
        if unsafe { net_ws_state(self.handle) } == 2 {
            SocketPoll::Closed
        } else {
            SocketPoll::Empty
        }
    }

    fn send_frame(&mut self, bytes: &[u8]) {
        unsafe { net_ws_send(self.handle, bytes.as_ptr(), bytes.len() as u32) };
    }

    fn is_open(&self) -> bool {
        unsafe { net_ws_state(self.handle) == 1 }
    }
}
