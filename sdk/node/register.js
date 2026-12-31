'use strict';

// Zero-configuration entry point:
//
//   node --require @loadline/node/register server.js
//
// `loadline run` adds this to NODE_OPTIONS by itself when the package is
// installed in the service.

const { isMainThread } = require('node:worker_threads');

const off = (value) => /^(0|false|no|off)$/i.test(value || '');

if (isMainThread && !/^(1|true|yes)$/i.test(process.env.LOADLINE_DISABLED || '')) {
  const loadline = require('./lib/index.js');
  loadline.start();
  if (!off(process.env.LOADLINE_HTTP)) loadline.instrumentHttp();
  if (!off(process.env.LOADLINE_CONSUMERS)) loadline.instrumentConsumers();
}
