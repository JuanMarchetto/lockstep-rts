// miniquad plugin bridging browser WebSockets to the `net` crate's wasm
// shim (net/src/shim.rs). Load after mq_js_bundle.js, before load().
// Protocol: raw byte pointers into wasm memory; frames are received with
// net_ws_recv_len (peek) + net_ws_recv_take (copy and pop).
"use strict";

const net_sockets = [];
const net_search_bytes = new TextEncoder().encode(window.location.search);

function net_read_bytes(ptr, len) {
    return new Uint8Array(wasm_memory.buffer, ptr, len);
}

function net_ws_connect(url_ptr, url_len) {
    const url = new TextDecoder().decode(net_read_bytes(url_ptr, url_len));
    const s = { ws: null, open: false, closed: false, queue: [] };
    try {
        const ws = new WebSocket(url);
        ws.binaryType = "arraybuffer";
        ws.onopen = () => { s.open = true; };
        ws.onclose = () => { s.closed = true; };
        ws.onerror = () => { s.closed = true; };
        ws.onmessage = (ev) => { s.queue.push(new Uint8Array(ev.data)); };
        s.ws = ws;
    } catch (_e) {
        s.closed = true;
    }
    net_sockets.push(s);
    return net_sockets.length - 1;
}

// 0 connecting, 1 open, 2 closed/failed.
function net_ws_state(h) {
    const s = net_sockets[h];
    if (!s || s.closed) return 2;
    return s.open ? 1 : 0;
}

function net_ws_send(h, ptr, len) {
    const s = net_sockets[h];
    // .slice(): the socket must not hold a view into wasm memory, which
    // detaches whenever the wasm heap grows.
    if (s && s.open && !s.closed) s.ws.send(net_read_bytes(ptr, len).slice());
}

function net_ws_recv_len(h) {
    const s = net_sockets[h];
    if (!s || s.queue.length === 0) return -1;
    return s.queue[0].length;
}

function net_ws_recv_take(h, ptr) {
    const s = net_sockets[h];
    const frame = s.queue.shift();
    net_read_bytes(ptr, frame.length).set(frame);
}

function net_location_search_len() {
    return net_search_bytes.length;
}

function net_location_search_take(ptr) {
    net_read_bytes(ptr, net_search_bytes.length).set(net_search_bytes);
}

function register_plugin(importObject) {
    importObject.env.net_ws_connect = net_ws_connect;
    importObject.env.net_ws_state = net_ws_state;
    importObject.env.net_ws_send = net_ws_send;
    importObject.env.net_ws_recv_len = net_ws_recv_len;
    importObject.env.net_ws_recv_take = net_ws_recv_take;
    importObject.env.net_location_search_len = net_location_search_len;
    importObject.env.net_location_search_take = net_location_search_take;
}

miniquad_add_plugin({ register_plugin, version: 1, name: "net_shim" });
