'use strict';

const { Loadline, OverloadedError } = require('./core');

/** One instance per process. Its methods are bound and can be destructured. */
const loadline = new Loadline();

module.exports = loadline;
module.exports.default = loadline;
module.exports.Loadline = Loadline;
module.exports.OverloadedError = OverloadedError;
