//! miniquad JS plugin bridge (client/net_shim.js registers the functions).
#![allow(unsafe_code)]

use crate::transport::{RelaySocket, SocketPoll, WsTransport};
use sapp_jsutils::JsObject;

unsafe extern "C" {
    fn net_ws_connect(url: JsObject) -> i32;
    fn net_ws_state(handle: i32) -> i32;
    fn net_ws_send(handle: i32, data: JsObject);
    fn net_ws_recv(handle: i32) -> JsObject;
    fn net_location_search() -> JsObject;
}

pub struct ShimSocket {
    handle: i32,
}

pub fn connect(url: &str) -> WsTransport<ShimSocket> {
    let handle = unsafe { net_ws_connect(JsObject::string(url)) };
    WsTransport::new(ShimSocket { handle })
}

/// The page's `location.search`, so the client can read `?room=`.
pub fn location_search() -> String {
    let mut out = String::new();
    unsafe { net_location_search() }.to_string(&mut out);
    out
}

impl RelaySocket for ShimSocket {
    fn poll_frame(&mut self) -> SocketPoll {
        let obj = unsafe { net_ws_recv(self.handle) };
        if !obj.is_nil() {
            let mut buf = Vec::new();
            obj.to_byte_buffer(&mut buf);
            return SocketPoll::Frame(buf);
        }
        if unsafe { net_ws_state(self.handle) } == 2 {
            SocketPoll::Closed
        } else {
            SocketPoll::Empty
        }
    }

    fn send_frame(&mut self, bytes: &[u8]) {
        unsafe { net_ws_send(self.handle, JsObject::buffer(bytes)) };
    }

    fn is_open(&self) -> bool {
        unsafe { net_ws_state(self.handle) == 1 }
    }
}
