'use strict';

// A small service for the end-to-end tests: answers after DELAY_MS.

const http = require('node:http');

const delay = Number(process.env.DELAY_MS || 20);

http
  .createServer((req, res) => {
    setTimeout(() => {
      res.setHeader('content-type', 'application/json');
      res.end(JSON.stringify({ pid: process.pid, worker: process.env.LOADLINE_WORKER, url: req.url }));
    }, delay);
  })
  .listen(Number(process.env.PORT), '127.0.0.1');
