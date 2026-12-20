// 鸿雁 Rust 宿主的 QWebChannel 垫片（ADR-0008）：界面照旧 new QWebChannel(qt.webChannelTransport, ...)，
// bridge.call 走 wry IPC，宿主用 __hyReply / __hyEvent 送回回复与事件。契约与原 Qt 宿主相同。
(function () {
  'use strict';
  const listeners = { reply: [], event: [] };
  const signal = (name) => ({ connect: (fn) => { listeners[name].push(fn); } });
  const bridge = {
    reply: signal('reply'),
    event: signal('event'),
    call: (id, method, args) => window.ipc.postMessage(JSON.stringify({ id: String(id), method: String(method), args: String(args || '{}') })),
  };
  Object.defineProperty(window, '__hyReply', { value: (id, ok, payload) => listeners.reply.forEach((fn) => fn(id, ok, payload)) });
  Object.defineProperty(window, '__hyEvent', { value: (name, payload) => listeners.event.forEach((fn) => fn(name, payload)) });
  window.qt = { webChannelTransport: {} };
  window.QWebChannel = function (transport, ready) { setTimeout(() => ready({ objects: { bridge } }), 0); };
})();
