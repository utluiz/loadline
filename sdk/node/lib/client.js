'use strict';

// The connection to the agent: newline-delimited JSON over a Unix socket.
// Nothing here may take the service down or keep it alive: errors are
// swallowed, timers and the socket are unref'd, and the connection is retried
// for as long as the process runs.

const net = require('node:net');

const FIRST_RETRY_MS = 100;
const MAX_RETRY_MS = 5000;
/** Reports are dropped rather than buffered when the agent is not reading. */
const MAX_BUFFERED = 1 << 20;

class Client {
  constructor(path, handlers) {
    this.path = path;
    this.handlers = handlers;
    this.socket = null;
    this.connected = false;
    this.closed = false;
    this._retryMs = FIRST_RETRY_MS;
    this._timer = null;
  }

  connect() {
    if (this.closed) return;
    const socket = net.createConnection(this.path);
    this.socket = socket;
    socket.unref();
    socket.setEncoding('utf8');
    let buffer = '';
    socket.on('connect', () => {
      this.connected = true;
      this._retryMs = FIRST_RETRY_MS;
      this.handlers.connect();
    });
    socket.on('data', (chunk) => {
      buffer += chunk;
      let end;
      while ((end = buffer.indexOf('\n')) >= 0) {
        const line = buffer.slice(0, end);
        buffer = buffer.slice(end + 1);
        if (line.trim() === '') continue;
        let message;
        try {
          message = JSON.parse(line);
        } catch {
          continue;
        }
        try {
          this.handlers.message(message);
        } catch {
          // A handler bug must not surface in the service.
        }
      }
      if (buffer.length > MAX_BUFFERED) buffer = '';
    });
    // 'close' always follows 'error'.
    socket.on('error', () => {});
    socket.on('close', () => {
      const was = this.connected;
      this.connected = false;
      if (this.socket === socket) this.socket = null;
      if (was) this.handlers.disconnect();
      this._retry();
    });
  }

  _retry() {
    if (this.closed) return;
    this._timer = setTimeout(() => this.connect(), this._retryMs);
    this._timer.unref();
    this._retryMs = Math.min(this._retryMs * 2, MAX_RETRY_MS);
  }

  /** Sends one message. Returns whether it was handed to the socket. */
  send(message) {
    const socket = this.socket;
    if (!socket || !this.connected || socket.writableLength > MAX_BUFFERED) return false;
    socket.write(JSON.stringify(message) + '\n');
    return true;
  }

  close() {
    this.closed = true;
    clearTimeout(this._timer);
    if (this.socket) this.socket.destroy();
    this.socket = null;
    this.connected = false;
  }
}

module.exports = { Client };
