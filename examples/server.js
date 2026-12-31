'use strict';

// A stand-in for a real service, with the two properties that matter under
// overload: each request needs CPU on a single thread, and each request
// holds memory from the moment it arrives until it is answered.
//
//   CPU_MS   CPU work per request (default 5, so one process handles ~200/s)
//   WAIT_MS  time spent waiting on a "dependency" per request (default 20)
//   HOLD_KB  memory a request holds while it is in flight (default 0)
//
// It knows nothing about loadline.

const http = require('node:http');

const CPU_MS = Number(process.env.CPU_MS || 5);
const WAIT_MS = Number(process.env.WAIT_MS || 20);
const HOLD_KB = Number(process.env.HOLD_KB || 0);

function work(ms) {
  const end = performance.now() + ms;
  let x = 0;
  while (performance.now() < end) x += Math.sqrt(x + 1);
  return x;
}

http
  .createServer((req, res) => {
    // Session, parsed body, ORM objects: whatever a request drags along.
    // (An array of doubles, so that it lives on the JavaScript heap.)
    const held = HOLD_KB > 0 ? new Array(HOLD_KB * 128).fill(1.5) : null;
    setTimeout(() => {
      work(CPU_MS);
      res.setHeader('content-type', 'text/plain');
      res.end(`ok ${held ? held.length : 0}\n`);
    }, WAIT_MS);
  })
  .listen(Number(process.env.PORT || 3000), '127.0.0.1');
