// miniquad plugin bridging browser WebSockets to the `net` crate's wasm
// shim (net/src/shim.rs). Load after mq_js_bundle.js, before load().
"use strict";

const net_sockets = [];

function net_ws_connect(url_obj) {
    const url = consume_js_object(url_obj);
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

function net_ws_send(h, data_obj) {
    const bytes = consume_js_object(data_obj);
    const s = net_sockets[h];
    if (s && s.open && !s.closed) s.ws.send(bytes);
}

function net_ws_recv(h) {
    const s = net_sockets[h];
    if (!s || s.queue.length === 0) return -1;
    return js_object(s.queue.shift());
}

function net_location_search() {
    return js_object(window.location.search);
}

function register_plugin(importObject) {
    importObject.env.net_ws_connect = net_ws_connect;
    importObject.env.net_ws_state = net_ws_state;
    importObject.env.net_ws_send = net_ws_send;
    importObject.env.net_ws_recv = net_ws_recv;
    importObject.env.net_location_search = net_location_search;
}

miniquad_add_plugin({ register_plugin, version: 1, name: "net_shim" });
