// A stand-in for the service the async sample calls. It answers every request
// with an order of 600 lines, about 40 kB of JSON, after roughly as long as
// the request asks for (`?delay=20`, in ms).
//
// It runs as a process of its own, as the real thing would on a machine of
// its own. Its work is then not the consumer's, and it keeps accepting
// connections however busy the consumer is.

import http from 'node:http';
import type { AddressInfo } from 'node:net';

export interface Line {
  sku: string;
  name: string;
  quantity: number;
  price: number;
}

export interface Order {
  id: number;
  lines: Line[];
}

const LINES = JSON.stringify(
  Array.from({ length: 600 }, (_, i): Line => ({ sku: `sku-${i}`, name: `Item number ${i}`, quantity: 1 + (i % 7), price: 100 + i })),
);

const server = http.createServer((req, res) => {
  const asked = Number(new URL(req.url ?? '/', 'http://upstream').searchParams.get('delay'));
  let body = '';
  req.setEncoding('utf8');
  req.on('data', (chunk: string) => {
    body += chunk;
  });
  req.on('end', () => {
    const { id } = JSON.parse(body) as { id: number };
    // Half to one and a half times what was asked for: no real service takes
    // exactly as long every time, and one that did would have its callers
    // fall into step and send their requests in waves.
    const delay = (Number.isFinite(asked) ? asked : 0) * (0.5 + Math.random());
    setTimeout(() => {
      res.setHeader('content-type', 'application/json');
      res.end(`{"id":${id},"lines":${LINES}}`);
    }, delay);
  });
});

server.listen(0, '127.0.0.1', () => {
  process.send?.({ port: (server.address() as AddressInfo).port });
});
// Started by the consumer, and gone when it is.
process.on('disconnect', () => process.exit(0));
